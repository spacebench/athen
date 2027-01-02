//! Athen: agents that tag each other on a message bus.
//!
//! `Athen` is the whole system behind a few actions (`add_agent`, `post`, `set_paused`...).
//! An interface (GUI, web, command line) only calls these.
mod acp;
pub mod harness;
mod mcp;
mod store;

use harness::{Event, Turn};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
pub use store::{Sqlite, Store};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The channel every project has.
pub const GENERAL: &str = "general";
const BAD_CHANNEL: &str = "a channel's name is made of letters, digits, - and _";
/// The human's name on the bus.
pub const USER: &str = "user";
/// Agents stop waking each other in a channel after this many times, until the user writes there.
pub const MAX_WAKEUPS: i64 = 30;
/// The same for the whole project: agents can open channels, so the other limit is not enough.
pub const MAX_TOTAL: i64 = 100;

#[derive(Clone, Default, Debug)]
pub struct Agent {
    pub slug: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub prompt: String,
}

/// An agent in a channel: this is what a tag wakes up.
#[derive(Clone, Debug)]
pub struct Session {
    pub agent: Agent,
    pub channel: String,
    /// The harness's own id for it, once it has started.
    pub id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub id: i64,
    pub sender: String,
    pub text: String,
    pub created_at: String,
    /// The channel its sender was working in, which can be another one.
    pub origin: String,
}

/// One thing that happened in a session.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: i64,
    pub kind: String,
    pub text: String,
}

impl Entry {
    /// For a tool call: one of its arguments, if it is a text.
    pub fn arg(&self, name: &str) -> Option<String> {
        let args: serde_json::Value = serde_json::from_str(self.text.split_once(' ')?.1).ok()?;
        args[name].as_str().map(String::from)
    }

    /// For a tool call: the tool's name, and the values it was given.
    pub fn tool(&self) -> (&str, String) {
        let (name, json) = self.text.split_once(' ').unwrap_or((&self.text, ""));
        let args = match serde_json::from_str(json) {
            Ok(serde_json::Value::Object(args)) => args
                .values()
                .map(|v| v.as_str().map_or_else(|| v.to_string(), String::from))
                .collect::<Vec<_>>()
                .join("\n"),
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
    tokens: Mutex<HashMap<String, (String, String)>>, // token -> agent, channel
    paused: AtomicBool,
    closed: AtomicBool,
    running: Mutex<HashMap<String, Child>>, // by token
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
        let (wake, woken) = mpsc::channel();
        let athen = Arc::new(Self {
            // Nothing starts by itself: work left from last time waits for the user.
            paused: AtomicBool::new(store.recover()? > 0),
            closed: AtomicBool::new(false),
            store,
            folder,
            wake,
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
            || !agent.slug.chars().all(valid)
        {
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

    /// Create a channel; gives its name as it is kept.
    pub fn add_channel(&self, name: &str) -> Result<String> {
        let name = channel_name(name).ok_or(BAD_CHANNEL)?;
        self.store.add_channel(&name)?;
        (self.on_change)();
        Ok(name)
    }

    /// `general`, then the others.
    pub fn channels(&self) -> Result<Vec<String>> {
        self.store.channels()
    }

    pub fn messages(&self, channel: &str) -> Result<Vec<Message>> {
        self.store.messages(channel)
    }

    /// The sessions at work: agent and channel.
    pub fn working(&self) -> Result<Vec<(String, String)>> {
        self.store.working()
    }

    /// An agent's private session in a channel.
    pub fn session(&self, slug: &str, channel: &str) -> Result<Vec<Entry>> {
        self.store.entries(slug, channel)
    }

    /// Clear an agent's context in a channel: its next message there starts a new session, with
    /// its name and its starting prompt again. The messages do not change.
    pub fn reset(&self, slug: &str, channel: &str) -> Result<()> {
        if !self.store.reset(slug, channel)? {
            return Err(format!("@{slug} is working: wait for the end of its turn").into());
        }
        (self.on_change)();
        Ok(())
    }

    /// Put a message in a channel and wake up the agents it tags. Says what it did.
    pub fn post(&self, channel: &str, sender: &str, text: &str) -> Result<String> {
        self.send(channel, channel, sender, text)
    }

    /// An agent's message, from the channel it works in to that one or another that exists.
    fn post_from(&self, origin: &str, channel: &str, sender: &str, text: &str) -> Result<String> {
        let name = channel_name(channel).unwrap_or_default();
        if !self.channels()?.contains(&name) {
            return Err(format!("there is no channel #{channel}: open it with open_channel").into());
        }
        self.send(&name, origin, sender, text)
    }

    /// Open a channel with its first message.
    fn open_channel(&self, origin: &str, name: &str, sender: &str, text: &str) -> Result<String> {
        let taken = channel_name(name).filter(|n| self.channels().is_ok_and(|all| all.contains(n)));
        if let Some(name) = taken {
            return Err(format!("#{name} already exists: write there with post, or choose another name").into());
        }
        self.send(name, origin, sender, text)
    }

    fn send(&self, channel: &str, origin: &str, sender: &str, text: &str) -> Result<String> {
        let channel = channel_name(channel).ok_or(BAD_CHANNEL)?;
        if text.trim().is_empty() {
            return Err("the message is empty".into());
        }
        let origin = channel_name(origin).unwrap_or_default();
        let agents = self.agents()?;
        // An agent cannot wake itself up, except in another channel, where it is another session.
        let myself = if origin == channel { sender } else { "" };
        let (known, unknown): (Vec<_>, Vec<_>) = tags(text)
            .into_iter()
            .filter(|t| t != myself && t != USER)
            .partition(|t| agents.iter().any(|a| a.slug == *t));
        let id = self.store.post(&channel, &origin, sender, text, &known)?;
        let _ = self.wake.send(());
        (self.on_change)();
        let mut said = format!("Message {id} posted in #{channel}.");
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

    /// True when the agents woke each other up too many times since the user's last message, in
    /// this channel or in the whole project.
    pub fn exhausted(&self, channel: &str) -> Result<bool> {
        Ok(self.store.wakeups_since_user(Some(channel))? >= MAX_WAKEUPS
            || self.store.wakeups_since_user(None)? >= MAX_TOTAL)
    }

    /// Stop the agents at work. Their messages are delivered again next time.
    pub fn close(&self) {
        self.paused.store(true, SeqCst);
        self.closed.store(true, SeqCst);
        for child in self.running.lock().unwrap().values_mut() {
            let _ = child.kill();
        }
    }

    fn session_of(&self, token: &str) -> Option<(String, String)> {
        self.tokens.lock().unwrap().get(token).cloned()
    }

    /// Start a turn for each session that has messages waiting and is free. Only the dispatcher
    /// thread calls it, each time something may have changed.
    fn dispatch(self: &Arc<Self>) {
        while !self.paused() {
            let Ok(Some((session, messages))) = self.store.claim(MAX_WAKEUPS, MAX_TOTAL) else { break };
            (self.on_change)();
            let athen = self.clone();
            std::thread::spawn(move || {
                let result = athen.turn(&session, &messages);
                if athen.closed.load(SeqCst) {
                    return; // interrupted: left as running, for `recover`
                }
                if let Err(e) = &result {
                    let _ = athen.store.add_entry(&session, "error", &e.to_string());
                }
                let _ = athen.store.finish(&session, result.is_ok());
                let _ = athen.wake.send(());
                (athen.on_change)();
            });
        }
    }

    /// One turn of a session: give it its messages, record what it does, wait for the end.
    fn turn(&self, session: &Session, messages: &[Message]) -> Result<()> {
        let harness = harness::find(&session.agent.harness).ok_or("unknown harness")?;
        let input = input(session, harness.note(), messages);
        self.store.add_entry(session, "input", &input)?;

        let token = uuid::Uuid::new_v4().to_string();
        self.tokens.lock().unwrap().insert(token.clone(), (session.agent.slug.clone(), session.channel.clone()));
        let turn = Turn {
            session,
            input: &input,
            folder: &self.folder,
            dir: &self.folder.join(".athen"),
            url: &self.url,
            token: &token,
        };
        let mut child = harness::hidden(&mut harness.command(&turn)?)
            .current_dir(&self.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", harness.name()))?;
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let mut stderr = child.stderr.take().unwrap();
        self.running.lock().unwrap().insert(token.clone(), child);
        let errors = std::thread::spawn(move || {
            let mut bytes = vec![];
            let _ = stderr.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        });

        let finished = harness.talk(&turn, stdin, stdout, &mut |event| {
            let (kind, text) = match event {
                Event::Session(id) => return self.store.set_session(session, &id),
                Event::Text(t) => ("text", t),
                Event::ToolCall(t) => ("tool_call", t),
                Event::ToolResult(t) => ("tool_result", t),
                Event::Refused(t) => ("refused", t),
            };
            self.store.add_entry(session, kind, &text)?;
            (self.on_change)();
            Ok(())
        });
        let status = self.end(&token);
        self.tokens.lock().unwrap().remove(&token);
        if finished? {
            return Ok(());
        }
        Err(format!("{} stopped ({status}) {}", harness.name(), errors.join().unwrap_or_default()).into())
    }

    /// Let a program end by itself, or stop it after a few seconds; says how it ended.
    fn end(&self, token: &str) -> String {
        let start = Instant::now();
        loop {
            let mut running = self.running.lock().unwrap();
            let Some(child) = running.get_mut(token) else { return "lost".into() };
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                let _ = child.wait();
            }
            if let Ok(Some(status)) = child.try_wait() {
                running.remove(token);
                return status.to_string();
            }
            drop(running);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// What an agent receives when it wakes up. The first time, its name and prompt come first,
/// and the harness's note if it has one.
fn input(session: &Session, note: &str, messages: &[Message]) -> String {
    let (agent, channel) = (&session.agent, &session.channel);
    let mut parts = vec![];
    if session.id.is_none() {
        parts.push(format!("You are {}.\n\n{}", agent.slug, agent.prompt));
        parts.extend((!note.is_empty()).then(|| note.into()));
    }
    for m in messages {
        let from = if m.origin == *channel { String::new() } else { format!(", who is in #{},", m.origin) };
        parts.push(format!(
            "[Message {} in #{channel} from @{}{from} to you, @{}]\n{}",
            m.id, m.sender, agent.slug, m.text
        ));
    }
    parts.join("\n\n")
}

/// A channel's name as it is kept: "#My invoices" is "my-invoices". None if it is not valid.
pub fn channel_name(text: &str) -> Option<String> {
    let name = text.trim().trim_start_matches('#').trim().to_lowercase().replace(' ', "-");
    let valid = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    (!name.is_empty() && name.chars().count() <= 60 && name.chars().all(valid)).then_some(name)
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

    fn store() -> Sqlite {
        let path = std::env::temp_dir().join(format!("athen-{}.db", uuid::Uuid::new_v4()));
        let store = Sqlite::open(&path).unwrap();
        for slug in ["louis", "marie"] {
            store.add_agent(&Agent { slug: slug.into(), ..Agent::default() }).unwrap();
        }
        store
    }

    fn louis() -> [String; 1] {
        ["louis".into()]
    }

    #[test]
    fn finds_tags() {
        assert_eq!(tags("@louis, ask @Marie-2. (@louis) a@b.fr @ @x_"), ["louis", "marie-2", "x"]);
    }

    #[test]
    fn names_channels() {
        assert_eq!(channel_name(" #My Invoices ").as_deref(), Some("my-invoices"));
        assert_eq!(channel_name("été_2").as_deref(), Some("été_2"));
        for bad in ["", "#", "a/b", "..", "a.b"] {
            assert_eq!(channel_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_busy_session_gets_its_waiting_messages_together() {
        let s = store();
        s.post(GENERAL, GENERAL, USER, "one", &louis()).unwrap();
        let (session, messages) = s.claim(9, 99).unwrap().unwrap();
        assert_eq!(messages.len(), 1);
        s.post(GENERAL, GENERAL, "marie", "two", &louis()).unwrap();
        s.post(GENERAL, GENERAL, "marie", "three", &louis()).unwrap();
        assert!(s.claim(9, 99).unwrap().is_none(), "louis is working");
        s.finish(&session, true).unwrap();
        assert_eq!(s.claim(9, 99).unwrap().unwrap().1.len(), 2);
        assert_eq!(s.recover().unwrap(), 2);
    }

    #[test]
    fn an_agent_has_a_separate_session_in_each_channel() {
        let s = store();
        s.post(GENERAL, GENERAL, USER, "one", &louis()).unwrap();
        s.post("invoices", "invoices", USER, "two", &louis()).unwrap();
        let (general, _) = s.claim(9, 99).unwrap().unwrap();
        let (invoices, messages) = s.claim(9, 99).unwrap().unwrap();
        assert_eq!((general.channel.as_str(), invoices.channel.as_str()), (GENERAL, "invoices"));
        assert_eq!(messages[0].text, "two");
        s.set_session(&general, "g").unwrap();
        s.add_entry(&invoices, "text", "hello").unwrap();
        assert!(s.entries("louis", GENERAL).unwrap().is_empty());

        s.finish(&general, true).unwrap();
        assert_eq!(s.working().unwrap(), [("louis".into(), "invoices".into())]);
        assert!(!s.reset("louis", "invoices").unwrap(), "louis is working there");
        s.finish(&invoices, true).unwrap();
        assert!(s.reset("louis", "invoices").unwrap());
        assert!(s.entries("louis", "invoices").unwrap().is_empty());
        assert_eq!(s.messages("invoices").unwrap().len(), 1);
        s.post(GENERAL, GENERAL, USER, "three", &louis()).unwrap();
        assert_eq!(s.claim(9, 99).unwrap().unwrap().0.id.as_deref(), Some("g"), "the other session goes on");
    }

    #[test]
    fn the_limit_of_wakeups_is_per_channel() {
        let s = store();
        for channel in [GENERAL, "invoices"] {
            s.post(channel, channel, USER, "go", &[]).unwrap();
        }
        s.post(GENERAL, GENERAL, "marie", "one", &louis()).unwrap();
        s.finish(&s.claim(1, 99).unwrap().unwrap().0, true).unwrap();
        s.post(GENERAL, GENERAL, "marie", "two", &louis()).unwrap();
        assert!(s.claim(1, 99).unwrap().is_none());
        s.post("invoices", "invoices", "marie", "one", &louis()).unwrap();
        assert_eq!(s.claim(1, 99).unwrap().unwrap().0.channel, "invoices");
        s.post(GENERAL, GENERAL, USER, "go on", &[]).unwrap();
        assert_eq!(s.claim(1, 99).unwrap().unwrap().0.channel, GENERAL);
    }

    #[test]
    fn there_is_a_limit_for_the_whole_project() {
        let s = store();
        s.post(GENERAL, GENERAL, USER, "go", &[]).unwrap();
        for channel in ["a", "b"] {
            s.post(channel, GENERAL, "marie", "go", &louis()).unwrap();
            s.finish(&s.claim(9, 2).unwrap().unwrap().0, true).unwrap();
        }
        s.post("c", GENERAL, "marie", "go", &louis()).unwrap();
        assert!(s.claim(9, 2).unwrap().is_none());
        s.post(GENERAL, GENERAL, USER, "go on", &[]).unwrap();
        assert_eq!(s.claim(9, 2).unwrap().unwrap().0.channel, "c");
    }

    #[test]
    fn agents_open_channels_and_write_in_the_others() {
        let folder = std::env::temp_dir().join(format!("athen-{}", uuid::Uuid::new_v4()));
        let a = Athen::open(&folder, || {}).unwrap();
        a.set_paused(true);
        a.store.add_agent(&Agent { slug: "louis".into(), ..Agent::default() }).unwrap();
        assert!(a.post_from(GENERAL, "invoices", "louis", "hi").is_err(), "it does not exist");
        assert!(a.post(GENERAL, "louis", "@louis hi").unwrap().ends_with("posted in #general."), "not himself");
        // In another channel, louis is another session.
        let said = a.open_channel(GENERAL, "#Invoices", "louis", "@louis check them").unwrap();
        assert_eq!(said, "Message 2 posted in #invoices. Tagged: @louis.");
        assert!(a.open_channel(GENERAL, "invoices", "louis", "again").is_err(), "it exists");
        a.post_from("invoices", "general", "louis", "@louis done").unwrap();
        assert_eq!(a.messages(GENERAL).unwrap()[1].origin, "invoices");
        assert_eq!(a.channels().unwrap(), [GENERAL, "invoices"]);
        assert_eq!(a.add_channel("# Empty one").unwrap(), "empty-one");
        assert!(a.post_from(GENERAL, "empty-one", "louis", "first here").is_ok());
    }

    #[test]
    fn agents_can_only_read() {
        let s = store();
        assert_eq!(s.query("SELECT slug FROM agents").unwrap(), "slug\nlouis\nmarie");
        for sql in ["DELETE FROM agents", "VACUUM INTO 'copy.db'", "nonsense"] {
            assert!(s.query(sql).is_err(), "{sql}");
        }
    }

    #[test]
    fn the_first_input_has_the_prompt_and_the_next_ones_do_not() {
        let agent = Agent { slug: "louis".into(), prompt: "Be brief.".into(), ..Agent::default() };
        let mut s = Session { agent, channel: GENERAL.into(), id: None };
        let mut m = [Message {
            id: 7,
            sender: USER.into(),
            text: "Hi".into(),
            created_at: String::new(),
            origin: GENERAL.into(),
        }];
        let message = "[Message 7 in #general from @user to you, @louis]\nHi";
        assert_eq!(input(&s, "", &m), format!("You are louis.\n\nBe brief.\n\n{message}"));
        assert_eq!(input(&s, "Note.", &m), format!("You are louis.\n\nBe brief.\n\nNote.\n\n{message}"));
        s.id = Some("x".into());
        assert_eq!(input(&s, "Note.", &m), message);
        m[0].origin = "invoices".into();
        assert!(
            input(&s, "", &m).starts_with("[Message 7 in #general from @user, who is in #invoices, to you, @louis]")
        );
    }
}
