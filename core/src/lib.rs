//! Athen: agents that tag each other on a message bus.
//!
//! `Athen` is the whole system behind a few actions (`add_agent`, `post`, `set_paused`...).
//! An interface (GUI, web, command line) only calls these.
pub mod harness;
mod mcp;
mod store;

use harness::Event;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
pub use store::{Sqlite, Store};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The only bus for now.
pub const BUS: i64 = 1;
/// The human's name on the bus.
pub const USER: &str = "user";
/// Agents stop waking each other after this many times, until the user writes again.
pub const MAX_WAKEUPS: i64 = 30;

#[derive(Clone, Default, Debug)]
pub struct Agent {
    pub slug: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub prompt: String,
    pub session_id: Option<String>,
    pub working: bool,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub id: i64,
    pub sender: String,
    pub text: String,
    pub created_at: String,
}

/// One thing that happened in an agent's private session.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: i64,
    pub kind: String,
    pub text: String,
}

impl Entry {
    /// For a tool call: the tool's name, and the values it was given.
    pub fn tool(&self) -> (&str, String) {
        let (name, json) = self.text.split_once(' ').unwrap_or((&self.text, ""));
        let args = match serde_json::from_str(json) {
            Ok(serde_json::Value::Object(args)) => args.values()
                .map(|v| v.as_str().map_or_else(|| v.to_string(), String::from))
                .collect::<Vec<_>>().join("\n"),
            _ => json.into(),
        };
        (name, args)
    }
}

pub struct Athen {
    store: Box<dyn Store>,
    /// The project folder, where every agent works.
    folder: PathBuf,
    url: String,
    tokens: Mutex<HashMap<String, String>>, // token -> slug
    paused: AtomicBool,
    closed: AtomicBool,
    running: Mutex<HashMap<String, Child>>,
    wake: Sender<()>,
    on_change: Box<dyn Fn() + Send + Sync>,
    _lock: File,
}

impl Athen {
    /// Open the project in `folder`, and start its MCP server and dispatcher. `on_change` is
    /// called, from any thread, each time there is something new to show.
    pub fn open(folder: &Path, on_change: impl Fn() + Send + Sync + 'static) -> Result<Arc<Self>> {
        let folder = std::path::absolute(folder)?;
        let dir = folder.join(".athen");
        std::fs::create_dir_all(&dir)?;
        let lock = File::create(dir.join("lock"))?;
        lock.try_lock().map_err(|_| "this project is already open in another window")?;

        let store = Box::new(Sqlite::open(&dir.join("athen.db"))?);
        let server = tiny_http::Server::http("127.0.0.1:0")?;
        let (wake, woken) = channel();
        let athen = Arc::new(Self {
            // Nothing starts by itself: work left from last time waits for the user.
            paused: AtomicBool::new(store.recover()? > 0),
            closed: AtomicBool::new(false),
            store, folder, wake,
            url: format!("http://{}/mcp", server.server_addr()),
            tokens: Mutex::default(),
            running: Mutex::default(),
            on_change: Box::new(on_change),
            _lock: lock,
        });
        let a = athen.clone();
        std::thread::spawn(move || mcp::serve(server, a));
        let a = athen.clone();
        std::thread::spawn(move || woken.iter().for_each(|()| a.dispatch()));
        Ok(athen)
    }

    pub fn add_agent(&self, agent: &Agent) -> Result<()> {
        let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
        if !agent.slug.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !agent.slug.ends_with(|c: char| c.is_ascii_alphanumeric())
            || !agent.slug.chars().all(valid) {
            return Err("a slug is made of a-z, 0-9, - and _".into());
        }
        if agent.slug == USER || self.agents()?.iter().any(|a| a.slug == agent.slug) {
            return Err(format!("@{} is already taken", agent.slug).into());
        }
        harness::find(&agent.harness).ok_or("unknown harness")?;
        self.store.add_agent(agent)?;
        (self.on_change)();
        Ok(())
    }

    pub fn agents(&self) -> Result<Vec<Agent>> {
        self.store.agents()
    }

    pub fn messages(&self, bus: i64) -> Result<Vec<Message>> {
        self.store.messages(bus)
    }

    /// An agent's private session.
    pub fn session(&self, slug: &str) -> Result<Vec<Entry>> {
        self.store.entries(slug)
    }

    /// Clear an agent's context: its next message starts a new session, with its name and its
    /// starting prompt again. The bus does not change.
    pub fn reset(&self, slug: &str) -> Result<()> {
        if !self.store.reset(slug)? {
            return Err(format!("@{slug} is working: wait for the end of its turn").into());
        }
        (self.on_change)();
        Ok(())
    }

    /// Put a message on a bus and wake up the agents it tags. Says what it did.
    pub fn post(&self, bus: i64, sender: &str, text: &str) -> Result<String> {
        if text.trim().is_empty() {
            return Err("the message is empty".into());
        }
        let agents = self.agents()?;
        let (known, unknown): (Vec<_>, Vec<_>) = tags(text).into_iter()
            .filter(|t| t != sender && t != USER)
            .partition(|t| agents.iter().any(|a| a.slug == *t));
        let id = self.store.post(bus, sender, text, &known)?;
        let _ = self.wake.send(());
        (self.on_change)();
        let mut said = format!("Message {id} posted.");
        for (what, slugs) in [("Tagged", known), ("No such agent", unknown)] {
            if !slugs.is_empty() {
                said += &format!(" {what}: @{}.", slugs.join(", @"));
            }
        }
        Ok(said)
    }

    /// While paused, no agent is woken up; those already working finish their turn.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, SeqCst);
        let _ = self.wake.send(());
        (self.on_change)();
    }

    pub fn paused(&self) -> bool {
        self.paused.load(SeqCst)
    }

    /// True when the agents woke each other up too many times since the user's last message.
    pub fn exhausted(&self) -> Result<bool> {
        Ok(self.store.wakeups_since_user()? >= MAX_WAKEUPS)
    }

    /// Stop the agents at work. Their messages are delivered again next time.
    pub fn close(&self) {
        self.paused.store(true, SeqCst);
        self.closed.store(true, SeqCst);
        for child in self.running.lock().unwrap().values_mut() {
            let _ = child.kill();
        }
    }

    fn agent_of(&self, token: &str) -> Option<String> {
        self.tokens.lock().unwrap().get(token).cloned()
    }

    /// Start a turn for each agent that has messages waiting and is free. Only the dispatcher
    /// thread calls it, each time something may have changed.
    fn dispatch(self: &Arc<Self>) {
        while !self.paused() && !self.exhausted().unwrap_or(true) {
            let Ok(Some((agent, messages))) = self.store.claim() else { break };
            (self.on_change)();
            let athen = self.clone();
            std::thread::spawn(move || {
                let result = athen.turn(&agent, &messages);
                if athen.closed.load(SeqCst) {
                    return; // interrupted: left as running, for `recover`
                }
                if let Err(e) = &result {
                    let _ = athen.store.add_entry(&agent.slug, "error", &e.to_string());
                }
                let _ = athen.store.finish(&agent.slug, result.is_ok());
                let _ = athen.wake.send(());
                (athen.on_change)();
            });
        }
    }

    /// One turn of an agent: give it its messages, record what it does, wait for the end.
    fn turn(&self, agent: &Agent, messages: &[Message]) -> Result<()> {
        let harness = harness::find(&agent.harness).ok_or("unknown harness")?;
        let input = input(agent, messages);
        self.store.add_entry(&agent.slug, "input", &input)?;

        let token = uuid::Uuid::new_v4().to_string();
        self.tokens.lock().unwrap().insert(token.clone(), agent.slug.clone());
        let mut command = harness.command(agent, &self.folder.join(".athen"), &self.url, &token)?;
        #[cfg(windows)] // no console window for each turn
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        let mut child = command
            .current_dir(&self.folder)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().map_err(|e| format!("cannot start {}: {e}", harness.name()))?;
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        self.running.lock().unwrap().insert(agent.slug.clone(), child);
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            text
        });
        let _ = stdin.write_all(input.as_bytes());
        drop(stdin);

        let mut error = None;
        for line in BufReader::new(stdout).lines() {
            for event in harness.parse(&line?) {
                let (kind, text) = match event {
                    Event::Session(id) => {
                        self.store.set_session(&agent.slug, &id)?;
                        continue;
                    }
                    Event::Error(e) => {
                        error = Some(e);
                        continue;
                    }
                    Event::Text(t) => ("text", t),
                    Event::ToolCall(t) => ("tool_call", t),
                    Event::ToolResult(t) => ("tool_result", t),
                };
                self.store.add_entry(&agent.slug, kind, &text)?;
                (self.on_change)();
            }
        }
        let child = self.running.lock().unwrap().remove(&agent.slug);
        let status = child.ok_or("the session was lost")?.wait()?;
        self.tokens.lock().unwrap().remove(&token);
        let errors = errors.join().unwrap_or_default();
        match error {
            Some(e) => Err(e.into()),
            None if !status.success() => Err(format!("{} stopped ({status}) {errors}", harness.name()).into()),
            None => Ok(()),
        }
    }
}

/// What an agent receives when it wakes up. The first time, its name and prompt come first.
fn input(agent: &Agent, messages: &[Message]) -> String {
    let mut parts = vec![];
    if agent.session_id.is_none() {
        parts.push(format!("You are {}.\n\n{}", agent.slug, agent.prompt));
    }
    for m in messages {
        parts.push(format!("[Message {} from @{} to you, @{}]\n{}", m.id, m.sender, agent.slug, m.text));
    }
    parts.join("\n\n")
}

/// The slugs tagged in a text, once each. An e-mail address is not a tag.
fn tags(text: &str) -> Vec<String> {
    let mut found = vec![];
    for (i, _) in text.match_indices('@') {
        if text[..i].ends_with(|c: char| c.is_alphanumeric()) {
            continue;
        }
        let rest = &text[i + 1..];
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_').unwrap_or(rest.len());
        let slug = rest[..end].trim_end_matches(['-', '_']).to_lowercase();
        if !slug.is_empty() && !found.contains(&slug) {
            found.push(slug);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> Sqlite {
        let path = std::env::temp_dir().join(format!("athen-{name}-{}.db", uuid::Uuid::new_v4()));
        let store = Sqlite::open(&path).unwrap();
        for slug in ["louis", "marie"] {
            store.add_agent(&Agent { slug: slug.into(), ..Agent::default() }).unwrap();
        }
        store
    }

    #[test]
    fn finds_tags() {
        assert_eq!(tags("@louis, ask @Marie-2. (@louis) a@b.fr @ @x_"), ["louis", "marie-2", "x"]);
    }

    #[test]
    fn a_busy_agent_gets_its_waiting_messages_together() {
        let s = store("claim");
        s.post(BUS, USER, "one", &["louis".into()]).unwrap();
        assert_eq!(s.claim().unwrap().unwrap().1.len(), 1);
        s.post(BUS, "marie", "two", &["louis".into()]).unwrap();
        s.post(BUS, "marie", "three", &["louis".into()]).unwrap();
        assert!(s.claim().unwrap().is_none(), "louis is working");
        s.finish("louis", true).unwrap();
        assert_eq!(s.claim().unwrap().unwrap().1.len(), 2);
        assert_eq!(s.wakeups_since_user().unwrap(), 2);
        assert_eq!(s.recover().unwrap(), 2);
    }

    #[test]
    fn a_reset_forgets_the_session_but_not_the_messages() {
        let s = store("reset");
        s.post(BUS, USER, "one", &["louis".into()]).unwrap();
        s.claim().unwrap();
        s.set_session("louis", "x").unwrap();
        s.add_entry("louis", "text", "hello").unwrap();
        s.add_entry("marie", "text", "hello").unwrap();
        assert!(!s.reset("louis").unwrap(), "louis is working");
        s.finish("louis", true).unwrap();
        assert!(s.reset("louis").unwrap());
        assert!(s.agents().unwrap()[0].session_id.is_none());
        assert!(s.entries("louis").unwrap().is_empty());
        assert_eq!((s.entries("marie").unwrap().len(), s.messages(BUS).unwrap().len()), (1, 1));
    }

    #[test]
    fn agents_can_only_read() {
        let s = store("query");
        assert_eq!(s.query("SELECT slug FROM agents").unwrap(), "slug\nlouis\nmarie");
        for sql in ["DELETE FROM agents", "VACUUM INTO 'copy.db'", "nonsense"] {
            assert!(s.query(sql).is_err(), "{sql}");
        }
    }

    #[test]
    fn the_first_input_has_the_prompt_and_the_next_ones_do_not() {
        let mut a = Agent { slug: "louis".into(), prompt: "Be brief.".into(), ..Agent::default() };
        let m = [Message { id: 7, sender: USER.into(), text: "Hi".into(), created_at: String::new() }];
        assert_eq!(input(&a, &m), "You are louis.\n\nBe brief.\n\n[Message 7 from @user to you, @louis]\nHi");
        a.session_id = Some("x".into());
        assert_eq!(input(&a, &m), "[Message 7 from @user to you, @louis]\nHi");
    }
}
