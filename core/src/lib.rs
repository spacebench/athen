//! Athen: agents that tag each other on a message bus.
//!
//! This is the server. `Athen` is the whole system; its clients, such as the window, use it through
//! the API in `athen_api`.
mod acp;
mod cron;
#[cfg(test)]
mod fake;
pub mod harness;
mod keys;
mod mcp;
mod processes;
mod server;
mod store;

pub use athen_api::*;
use cron::Cron;
use harness::{Event, Turn};
use keys::Keys;
use processes::{Output, Processes};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
pub use store::{Sqlite, Store};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const BAD_CHANNEL: &str = "a channel's name is made of letters, digits, - and _";
/// An agent in a channel: this is what a tag wakes up.
#[derive(Clone, Debug)]
pub struct Session {
    pub agent: Agent,
    pub channel: String,
    /// The harness's own id for it, once it has started.
    pub id: Option<String>,
    /// Why it must get its profile again: "compacted", or nothing.
    pub refresh: String,
}

pub struct Athen {
    store: Box<dyn Store>,
    /// The project folder, where every agent works.
    folder: PathBuf,
    /// The address of the server.
    address: String,
    keys: Keys,
    paused: AtomicBool,
    closed: AtomicBool,
    running: Mutex<HashMap<String, Running>>, // by the key of the turn
    /// How many turns there were.
    turns: AtomicU64,
    processes: Processes,
    wake: Sender<()>,
    programs: Mutex<Vec<Program>>,
    /// Changes each time something does, for the clients that wait for it.
    version: Mutex<u64>,
    changed: Condvar,
    /// Changes when what the clients have is no longer true.
    epoch: Mutex<String>,
    _lock: File,
}

impl Athen {
    /// Open the project in `folder`, and start its server, on a free port if `port` is 0, and its
    /// dispatcher.
    pub fn open(folder: &Path, port: u16) -> Result<Arc<Self>> {
        let folder = std::path::absolute(folder)?;
        let dir = folder.join(".athen");
        keys::make_private_folder(&dir)?;
        std::fs::write(dir.join(".gitignore"), "*\n")?; // the sessions and the key are not for Git
        let lock = File::create(dir.join("lock"))?;
        lock.try_lock().map_err(|_| "this project is already open in another window")?;

        for file in std::fs::read_dir(&dir)?.flatten() {
            if file.file_name().to_string_lossy().ends_with(".mcp.json") {
                std::fs::remove_file(file.path())?; // left by an interrupted turn
            }
        }

        let store = Box::new(Sqlite::open(&dir.join("athen.db"))?);
        let server =
            tiny_http::Server::http(("127.0.0.1", port)).map_err(|e| format!("cannot use the port {port}: {e}"))?;
        let (wake, woken) = mpsc::channel();
        let athen = Arc::new(Self {
            // Nothing starts by itself: work left from last time waits for the user.
            paused: AtomicBool::new(store.recover()? > 0),
            closed: AtomicBool::new(false),
            store,
            folder,
            wake,
            address: format!("http://{}", server.server_addr()),
            keys: Keys::open(&dir)?,
            running: Mutex::default(),
            turns: AtomicU64::new(0),
            processes: Processes::new(&new_epoch()),
            programs: Mutex::default(),
            version: Mutex::new(1),
            changed: Condvar::new(),
            epoch: Mutex::new(new_epoch()),
            _lock: lock,
        });
        let a = athen.clone();
        std::thread::spawn(move || server::serve(server, a));
        let a = athen.clone();
        std::thread::spawn(move || a.beat());
        let a = athen.clone();
        std::thread::spawn(move || woken.iter().for_each(|()| a.dispatch()));
        Ok(athen)
    }

    /// Where a client connects.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The key of the window that is in this program, for as long as it runs.
    pub fn window_key(&self) -> &str {
        self.keys.window()
    }

    pub fn has_api_key(&self) -> bool {
        self.keys.has_api_key()
    }

    /// Make a new API key for the project of a folder, whether its server is running or not. The old one
    /// no longer works, and this one cannot be read again.
    pub fn new_api_key(folder: &Path) -> Result<String> {
        let dir = folder.join(".athen");
        if !folder.is_dir() {
            return Err(format!("there is no folder {}", folder.display()).into());
        }
        keys::make_private_folder(&dir)?;
        keys::new_api_key(&dir)
    }

    fn change(&self) {
        *self.version.lock().unwrap() += 1;
        self.changed.notify_all();
    }

    /// See which agent programs work here. Each answers in its own time: Claude at once, the
    /// others after a few seconds.
    pub fn check_programs(self: &Arc<Self>) {
        for h in harness::HARNESSES {
            let athen = self.clone();
            std::thread::spawn(move || {
                let program = Program { name: h.name().into(), state: h.check() };
                let mut programs = athen.programs.lock().unwrap();
                programs.push(program);
                programs.sort_by_key(|p| harness::HARNESSES.iter().position(|h| h.name() == p.name));
                drop(programs);
                athen.change();
            });
        }
    }

    /// What a client shows, as soon as it is newer than what it has, or after `wait`.
    fn look(&self, look: &Look, wait: Duration) -> Result<View> {
        let same = |version: &mut u64| *version == look.version && *self.epoch.lock().unwrap() == look.epoch;
        let version = *self.changed.wait_timeout_while(self.version.lock().unwrap(), wait, same).unwrap().0;
        let epoch = self.epoch.lock().unwrap().clone();
        let whole = epoch != look.epoch;
        let (message, entry) = if whole { (0, 0) } else { (look.message, look.entry) };
        // One more than asked, to know if there are older ones.
        let limit = |n: i64| if whole && n > 0 { n + 1 } else { i64::MAX };
        let mut messages = self.store.messages(&look.channel, message, limit(look.messages))?;
        let mut entries = match &look.agent {
            Some(agent) => self.store.entries(agent, &look.channel, entry, limit(look.entries))?,
            None => vec![],
        };
        let older_messages = messages.len() as i64 == limit(look.messages);
        let older_entries = entries.len() as i64 == limit(look.entries);
        messages.drain(..usize::from(older_messages));
        entries.drain(..usize::from(older_entries));
        Ok(View {
            version,
            epoch,
            project: self.folder.file_name().unwrap_or(self.folder.as_os_str()).to_string_lossy().into(),
            programs: self.programs.lock().unwrap().clone(),
            agents: self.agents()?,
            channels: self.channels()?,
            heartbeats: self.store.heartbeats()?,
            usage: self.store.usage()?,
            working: self.working()?,
            paused: self.paused(),
            present: self.store.present(&look.channel)?,
            messages,
            entries,
            older_messages,
            older_entries,
            failures: self.store.failures(&look.channel)?,
        })
    }

    /// Do what the user asks.
    fn act(&self, action: Action) -> Result<String> {
        match action {
            Action::Post { channel, text } => return self.post(&channel, USER, &text),
            Action::AddChannel { name } => return self.add_channel(&name),
            Action::AddAgent(agent) => self.add_agent(&agent)?,
            Action::AddHeartbeat { channel, cron, text } => {
                return self.add_heartbeat(&channel, USER, &cron, &text);
            }
            Action::StopHeartbeat(id) => return self.stop_heartbeat(id),
            Action::Reset { agent, channel } => self.reset(&agent, &channel)?,
            Action::Stop { agent, channel } => self.stop(&agent, &channel)?,
            Action::Pause(paused) => self.set_paused(paused),
        }
        Ok(String::new())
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
        let harness = harness::find(&agent.harness).ok_or("unknown harness")?.name();
        // A program that has not answered yet is trusted: its choices are not known.
        let program = self.programs.lock().unwrap().iter().find(|p| p.name == harness).cloned();
        let tokens = match program.map(|p| p.state) {
            Some(Err(problem)) => return Err(problem.title.into()),
            Some(Ok(has)) => {
                for (what, value, list) in
                    [("model", &agent.model, &has.models), ("effort", &agent.effort, &has.efforts)]
                {
                    if !list.is_empty() && !list.iter().any(|c| c.value == *value) {
                        return Err(format!("{harness} has no {what} \"{value}\", only: {}", mcp::values(list)).into());
                    }
                }
                has.compaction
            }
            None => true,
        };
        if agent.compaction != AUTO {
            if !tokens {
                return Err(format!("the compaction of {harness} can only be \"{AUTO}\"").into());
            }
            if !agent.compaction.parse().is_ok_and(|n: u64| n >= MIN_COMPACTION) {
                return Err(format!("the compaction is \"{AUTO}\", or a number of tokens from {MIN_COMPACTION}").into());
            }
        }
        self.store.add_agent(agent)?;
        self.change();
        Ok(())
    }

    pub fn agents(&self) -> Result<Vec<Agent>> {
        self.store.agents()
    }

    /// Create a channel; gives its name as it is kept.
    pub fn add_channel(&self, name: &str) -> Result<String> {
        let name = channel_name(name).ok_or(BAD_CHANNEL)?;
        self.store.add_channel(&name)?;
        self.change();
        Ok(name)
    }

    /// `general`, then the others.
    pub fn channels(&self) -> Result<Vec<String>> {
        self.store.channels()
    }

    pub fn messages(&self, channel: &str) -> Result<Vec<Message>> {
        self.store.messages(channel, 0, i64::MAX)
    }

    /// The sessions at work: agent and channel.
    pub fn working(&self) -> Result<Vec<(String, String)>> {
        self.store.working()
    }

    /// An agent's private session in a channel.
    pub fn session(&self, slug: &str, channel: &str) -> Result<Vec<Entry>> {
        self.store.entries(slug, channel, 0, i64::MAX)
    }

    /// Clear an agent's context in a channel: its next message there starts a new session, with
    /// its name and its starting prompt again. The messages do not change.
    pub fn reset(&self, slug: &str, channel: &str) -> Result<()> {
        if !self.store.reset(slug, channel)? {
            return Err(format!("@{slug} is working: wait for the end of its turn").into());
        }
        *self.epoch.lock().unwrap() = new_epoch();
        self.change();
        Ok(())
    }

    /// Put a message in a channel and wake up the agents it tags. Says what it did.
    pub fn post(&self, channel: &str, sender: &str, text: &str) -> Result<String> {
        self.send(channel, channel, sender, text, 0)
    }

    /// An agent's message, from the channel it works in to that one or another that exists.
    fn post_from(&self, origin: &str, channel: &str, sender: &str, text: &str) -> Result<String> {
        self.send(&self.existing(channel)?, origin, sender, text, 0)
    }

    fn existing(&self, channel: &str) -> Result<String> {
        let name = channel_name(channel).filter(|n| self.channels().is_ok_and(|all| all.contains(n)));
        Ok(name.ok_or_else(|| format!("there is no channel #{}", channel.trim().trim_start_matches('#')))?)
    }

    /// Post a message in a channel each time the cron expression says so, until it is stopped.
    pub fn add_heartbeat(&self, channel: &str, sender: &str, cron: &str, text: &str) -> Result<String> {
        let channel = self.existing(channel)?;
        Cron::parse(cron)?;
        if text.trim().is_empty() {
            return Err("the message is empty".into());
        }
        let (cron, text) = (cron.trim().into(), text.into());
        let h = Heartbeat { id: 0, channel, sender: sender.into(), cron, text };
        let id = self.store.add_heartbeat(&h)?;
        self.change();
        Ok(format!("Heartbeat {id} is set in #{}.", h.channel))
    }

    pub fn stop_heartbeat(&self, id: i64) -> Result<String> {
        if !self.store.stop_heartbeat(id)? {
            return Err(format!("there is no heartbeat {id}").into());
        }
        self.change();
        Ok(format!("Heartbeat {id} is stopped."))
    }

    /// The clock. At each new minute, post the heartbeats whose time it is. The minutes that passed while
    /// the program was closed, or the computer asleep, are lost.
    fn beat(&self) {
        let now = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() / 60;
        let mut last = now();
        while !self.closed.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(500));
            let minute = now();
            if minute != last {
                last = minute;
                let _ = self.store.local_time(minute).and_then(|time| self.post_heartbeats(time));
            }
        }
    }

    fn post_heartbeats(&self, time: [u32; 5]) -> Result<()> {
        for h in self.store.heartbeats()? {
            if Cron::parse(&h.cron).is_ok_and(|c| c.is_now(time)) {
                self.send(&h.channel, &h.channel, &h.sender, &h.text, h.id)?;
            }
        }
        Ok(())
    }

    /// Open a channel with its first message.
    fn open_channel(&self, origin: &str, name: &str, sender: &str, text: &str) -> Result<String> {
        let taken = channel_name(name).filter(|n| self.channels().is_ok_and(|all| all.contains(n)));
        if let Some(name) = taken {
            return Err(format!("there is already a channel #{name}").into());
        }
        self.send(name, origin, sender, text, 0)
    }

    fn send(&self, channel: &str, origin: &str, sender: &str, text: &str, heartbeat: i64) -> Result<String> {
        let channel = channel_name(channel).ok_or(BAD_CHANNEL)?;
        if text.trim().is_empty() {
            return Err("the message is empty".into());
        }
        let origin = channel_name(origin).unwrap_or_default();
        let agents = self.agents()?;
        // An agent cannot wake itself up, except with a heartbeat, or in another channel, where it is another session.
        let myself = if origin == channel && heartbeat == 0 { sender } else { "" };
        let (known, unknown): (Vec<_>, Vec<_>) = tags(text)
            .into_iter()
            .filter(|t| t != myself && t != USER)
            .partition(|t| agents.iter().any(|a| a.slug == *t));
        let (sender, text, created_at) = (sender.into(), text.into(), String::new());
        let id = self.store.post(&channel, &Message { id: 0, sender, text, created_at, origin, heartbeat }, &known)?;
        let _ = self.wake.send(());
        self.change();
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
        self.change();
    }

    pub fn paused(&self) -> bool {
        self.paused.load(SeqCst)
    }

    /// Stop the turn of a session, with the commands it started. What it did before stays.
    pub fn stop(&self, slug: &str, channel: &str) -> Result<()> {
        let mut running = self.running.lock().unwrap();
        let turn = running.values_mut().find(|r| r.agent == slug && r.channel == channel);
        let Some(turn) = turn else { return Err(format!("@{slug} is not working in #{channel}").into()) };
        turn.stopped = true;
        let _ = turn.child.kill();
        self.processes.stop(turn.id);
        Ok(())
    }

    /// Stop the agents at work, and every command they started. Their messages are delivered again next time.
    pub fn close(&self) {
        self.paused.store(true, SeqCst);
        self.closed.store(true, SeqCst);
        for turn in self.running.lock().unwrap().values_mut() {
            let _ = turn.child.kill();
        }
        self.processes.stop_all();
    }

    /// Start a turn for each session that has messages waiting and is free. Only the dispatcher
    /// thread calls it, each time something may have changed.
    fn dispatch(self: &Arc<Self>) {
        while !self.paused() {
            let Ok(Some((session, messages))) = self.store.claim() else { break };
            self.change();
            let athen = self.clone();
            std::thread::spawn(move || {
                let result = athen.turn(&session, &messages);
                if athen.closed.load(SeqCst) {
                    return; // interrupted: left as running, for `recover`
                }
                let (status, why) = match result {
                    Ok(Turned::Finished) => ("done", String::new()),
                    Ok(Turned::Stopped) => ("stopped", String::new()),
                    Err(e) => ("failed", e.to_string()),
                };
                if status != "done" {
                    let kind = if status == "failed" { "error" } else { status };
                    let _ = athen.store.add_entry(&session, kind, &why);
                }
                let _ = athen.store.finish(&session, status, &why);
                let _ = athen.wake.send(());
                athen.change();
            });
        }
    }

    /// One turn of a session: give it its messages, record what it does, wait for the end.
    fn turn(&self, session: &Session, messages: &[Message]) -> Result<Turned> {
        let harness = harness::find(&session.agent.harness).ok_or("unknown harness")?;
        let input = input(session, harness.note(), messages);
        self.store.add_entry(session, "input", &input)?;

        let (agent, channel) = (&session.agent.slug, &session.channel);
        let pass = Pass {
            keys: &self.keys,
            key: self.keys.start_turn(agent, channel)?,
            config: self.folder.join(".athen").join(format!("{agent}.{channel}.mcp.json")),
        };
        let turn = Turn {
            session,
            input: &input,
            folder: &self.folder,
            config: &pass.config,
            url: &format!("{}/mcp", self.address),
            token: &pass.key,
        };
        let mut command = harness.command(&turn)?;
        harness::hidden(&mut command)
            .current_dir(&self.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let id = self.turns.fetch_add(1, SeqCst);
        let mut child =
            self.processes.start(id, &mut command).map_err(|e| format!("cannot start {}: {e}", harness.name()))?;
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let mut stderr = child.stderr.take().unwrap();
        let (agent, channel) = (agent.clone(), channel.clone());
        self.running.lock().unwrap().insert(pass.key.clone(), Running { id, child, agent, channel, stopped: false });
        let errors = std::thread::spawn(move || {
            let mut bytes = vec![];
            let _ = stderr.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        });

        let (mut started, mut session_id) = (false, String::new());
        let over = || {
            let mut running = self.running.lock().unwrap();
            running.get_mut(&pass.key).is_none_or(|r| matches!(r.child.try_wait(), Ok(Some(_)) | Err(_)))
        };
        let mut stdout = Output::new(stdout, &over);
        let finished = harness.talk(&turn, stdin, &mut stdout, &mut |event| {
            let (kind, text) = match event {
                // Claude can say it again after a compaction: only the first one is the start.
                Event::Session(id) if !started => {
                    started = true;
                    self.store.set_session(session, &id)?;
                    session_id = id;
                    return Ok(());
                }
                Event::Session(_) => return Ok(()),
                Event::Used { tokens, whole } => {
                    return self.store.add_usage(session, &session_id, tokens, whole);
                }
                Event::Compacted(t) => {
                    self.store.refresh(session, "compacted")?;
                    ("compacted", t)
                }
                Event::Text(t) => ("text", t),
                Event::ToolCall(t) => ("tool_call", t),
                Event::ToolResult(t) => ("tool_result", t),
                Event::Refused(t) => ("refused", t),
            };
            self.store.add_entry(session, kind, &text)?;
            self.change();
            Ok(())
        });
        let (status, stopped) = self.end(&pass.key);
        drop(pass);
        if stopped {
            return Ok(Turned::Stopped);
        }
        if finished? {
            return Ok(Turned::Finished);
        }
        self.processes.stop(id); // what it left would keep its output open
        Err(format!("{} stopped ({status}) {}", harness.name(), errors.join().unwrap_or_default()).into())
    }

    /// Let a program end by itself, or stop it after a few seconds; says how it ended, and if the user stopped it.
    fn end(&self, token: &str) -> (String, bool) {
        let start = Instant::now();
        loop {
            let mut running = self.running.lock().unwrap();
            let Some(Running { child, stopped, .. }) = running.get_mut(token) else { return ("lost".into(), false) };
            let stopped = *stopped;
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                let _ = child.wait();
            }
            if let Ok(Some(status)) = child.try_wait() {
                running.remove(token);
                return (status.to_string(), stopped);
            }
            drop(running);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A turn at work.
struct Running {
    id: u64,
    child: Child,
    agent: String,
    channel: String,
    /// By the user.
    stopped: bool,
}

/// How a turn ended, when it did not fail.
enum Turned {
    Finished,
    Stopped,
}

/// The key of a turn. However the turn ends, the key and the file that has it end too.
struct Pass<'a> {
    keys: &'a Keys,
    key: String,
    config: PathBuf,
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        self.keys.end_turn(&self.key);
        let _ = std::fs::remove_file(&self.config);
    }
}

/// Never twice the same, even after a restart. It is no secret.
fn new_epoch() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{}.{}", now.as_nanos(), COUNT.fetch_add(1, SeqCst))
}

/// What an agent receives when it wakes up. Its profile comes first (its name, its prompt, and the
/// harness's note if it has one) at the start of the session, and after a compaction.
fn input(session: &Session, note: &str, messages: &[Message]) -> String {
    let (agent, channel) = (&session.agent, &session.channel);
    let mut parts = vec![];
    if session.id.is_none() || !session.refresh.is_empty() {
        if session.refresh == "compacted" {
            parts.push("Your context was compacted. Here is your profile again:".into());
        }
        parts.push(format!("You are {}.\n\n{}", agent.slug, agent.prompt));
        parts.extend((!note.is_empty()).then(|| note.into()));
    }
    for m in messages {
        let from = if m.origin == *channel { String::new() } else { format!(", who is in #{},", m.origin) };
        let by = if m.heartbeat == 0 { "" } else { "the heartbeat of " };
        parts.push(format!(
            "[Message {} in #{channel} from {by}@{}{from} to you, @{}]\n{}",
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
        let path = std::env::temp_dir().join(format!("athen-{}.db", new_epoch()));
        let store = Sqlite::open(&path).unwrap();
        for slug in ["louis", "marie"] {
            store.add_agent(&Agent { slug: slug.into(), ..Agent::default() }).unwrap();
        }
        store
    }

    fn message(origin: &str, sender: &str, text: &str) -> Message {
        Message { origin: origin.into(), sender: sender.into(), text: text.into(), ..Message::default() }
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
        s.post(GENERAL, &message(GENERAL, USER, "one"), &louis()).unwrap();
        let (session, messages) = s.claim().unwrap().unwrap();
        assert_eq!(messages.len(), 1);
        s.post(GENERAL, &message(GENERAL, "marie", "two"), &louis()).unwrap();
        s.post(GENERAL, &message(GENERAL, "marie", "three"), &louis()).unwrap();
        assert!(s.claim().unwrap().is_none(), "louis is working");
        s.finish(&session, "done", "").unwrap();
        assert_eq!(s.claim().unwrap().unwrap().1.len(), 2);
        assert_eq!(s.recover().unwrap(), 2);
    }

    #[test]
    fn an_agent_has_a_separate_session_in_each_channel() {
        let s = store();
        s.post(GENERAL, &message(GENERAL, USER, "one"), &louis()).unwrap();
        s.post("invoices", &message("invoices", USER, "two"), &louis()).unwrap();
        let (general, _) = s.claim().unwrap().unwrap();
        let (invoices, messages) = s.claim().unwrap().unwrap();
        assert_eq!((general.channel.as_str(), invoices.channel.as_str()), (GENERAL, "invoices"));
        assert_eq!(messages[0].text, "two");
        s.set_session(&general, "g").unwrap();
        s.add_entry(&invoices, "text", "hello").unwrap();
        assert!(s.entries("louis", GENERAL, 0, i64::MAX).unwrap().is_empty());

        s.finish(&general, "done", "").unwrap();
        assert_eq!(s.working().unwrap(), [("louis".into(), "invoices".into())]);
        assert!(!s.reset("louis", "invoices").unwrap(), "louis is working there");
        s.finish(&invoices, "done", "").unwrap();
        assert!(s.reset("louis", "invoices").unwrap());
        assert!(s.entries("louis", "invoices", 0, i64::MAX).unwrap().is_empty());
        assert_eq!(s.messages("invoices", 0, i64::MAX).unwrap().len(), 1);
        s.post(GENERAL, &message(GENERAL, USER, "three"), &louis()).unwrap();
        assert_eq!(s.claim().unwrap().unwrap().0.id.as_deref(), Some("g"), "the other session goes on");
    }

    #[test]
    fn agents_open_channels_and_write_in_the_others() {
        let folder = std::env::temp_dir().join(format!("athen-{}", new_epoch()));
        let a = Athen::open(&folder, 0).unwrap();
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
    fn a_heartbeat_posts_when_it_is_time_and_wakes_who_set_it() {
        let folder = std::env::temp_dir().join(format!("athen-{}", new_epoch()));
        let a = Athen::open(&folder, 0).unwrap();
        a.set_paused(true);
        a.store.add_agent(&Agent { slug: "louis".into(), ..Agent::default() }).unwrap();
        assert!(a.add_heartbeat("nowhere", USER, "* * * * *", "x").is_err());
        assert!(a.add_heartbeat(GENERAL, USER, "every day", "x").is_err());
        assert!(a.add_heartbeat(GENERAL, USER, "* * * * *", " ").is_err());
        assert_eq!(
            a.add_heartbeat("#general", "louis", "0 7 * * *", "@louis look").unwrap(),
            "Heartbeat 1 is set in #general."
        );
        a.post_heartbeats([1, 7, 5, 1, 2]).unwrap();
        assert!(a.messages(GENERAL).unwrap().is_empty(), "not yet");
        a.post_heartbeats([0, 7, 5, 1, 2]).unwrap();
        let (session, messages) = a.store.claim().unwrap().expect("louis wakes himself up");
        assert_eq!((session.agent.slug.as_str(), messages[0].heartbeat), ("louis", 1));
        let text = input(&session, "", &messages);
        assert!(text.ends_with("[Message 1 in #general from the heartbeat of @louis to you, @louis]\n@louis look"));
        a.stop_heartbeat(1).unwrap();
        assert!(a.stop_heartbeat(1).is_err());
        a.post_heartbeats([0, 7, 5, 1, 2]).unwrap();
        assert_eq!(a.messages(GENERAL).unwrap().len(), 1);
        // The id of a heartbeat that is stopped is never given again.
        assert!(a.add_heartbeat(GENERAL, USER, "0 7 * * *", "x").unwrap().starts_with("Heartbeat 2"));
        a.close();
    }

    #[test]
    fn a_compacted_session_gets_its_profile_once() {
        let s = store();
        let next = || {
            s.post(GENERAL, &message(GENERAL, USER, "go"), &louis()).unwrap();
            let session = s.claim().unwrap().unwrap().0;
            s.finish(&session, "done", "").unwrap();
            session
        };
        s.set_session(&next(), "x").unwrap();
        s.refresh(&next(), "compacted").unwrap();
        let session = next();
        assert_eq!((session.id.as_deref(), session.refresh.as_str()), (Some("x"), "compacted"));
        s.set_session(&session, "x").unwrap();
        assert_eq!(next().refresh, "");
    }

    #[test]
    fn agents_can_only_read() {
        let s = store();
        assert_eq!(s.query("SELECT slug FROM agents").unwrap(), "slug\nlouis\nmarie");
        for sql in ["DELETE FROM agents", "VACUUM INTO 'copy.db'", "ATTACH 'other.db' AS o", "nonsense"] {
            assert!(s.query(sql).is_err(), "{sql}");
        }
    }

    #[test]
    fn the_first_input_has_the_prompt_and_the_next_ones_do_not() {
        let agent = Agent { slug: "louis".into(), prompt: "Be brief.".into(), ..Agent::default() };
        let mut s = Session { agent, channel: GENERAL.into(), id: None, refresh: String::new() };
        let mut m = [Message {
            id: 7,
            sender: USER.into(),
            text: "Hi".into(),
            created_at: String::new(),
            origin: GENERAL.into(),
            heartbeat: 0,
        }];
        let message = "[Message 7 in #general from @user to you, @louis]\nHi";
        assert_eq!(input(&s, "", &m), format!("You are louis.\n\nBe brief.\n\n{message}"));
        assert_eq!(input(&s, "Note.", &m), format!("You are louis.\n\nBe brief.\n\nNote.\n\n{message}"));
        s.id = Some("x".into());
        assert_eq!(input(&s, "Note.", &m), message);
        s.refresh = "compacted".into();
        let again = "Your context was compacted. Here is your profile again:";
        assert_eq!(input(&s, "", &m), format!("{again}\n\nYou are louis.\n\nBe brief.\n\n{message}"));
        s.refresh.clear();
        m[0].origin = "invoices".into();
        assert!(
            input(&s, "", &m).starts_with("[Message 7 in #general from @user, who is in #invoices, to you, @louis]")
        );
    }

    #[test]
    fn the_server_refuses_what_it_should() {
        use std::io::{Read, Write};
        let folder = std::env::temp_dir().join(format!("athen-{}", new_epoch()));
        let a = Athen::open(&folder, 0).unwrap();
        let host = a.address.trim_start_matches("http://").to_string();
        let ask = |request: String| {
            let mut stream = std::net::TcpStream::connect(&host).unwrap();
            write!(stream, "{request}\r\nHost: {host}\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{{}}").unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            answer
        };
        let code = |request: String| ask(request)[9..12].to_string();
        let (user, json) =
            (format!("\r\nAuthorization: Bearer {}", a.window_key()), "\r\nContent-Type: application/json");
        let agent = format!("\r\nAuthorization: Bearer {}", a.keys.start_turn("louis", GENERAL).unwrap());
        let post = |path: &str, more: &str| code(format!("POST {path} HTTP/1.1{more}"));

        assert_eq!(post("/api/act", &format!("{user}{json}")), "400", "the right key goes through");
        assert_eq!(post("/mcp", &agent), "202", "so does the key of an agent");
        assert_eq!(post("/api/act", json), "401", "no key");
        assert_eq!(post("/api/act", &format!("{agent}{json}")), "401", "an agent is not the user");
        assert_eq!(post("/mcp", &user), "401", "nor the user an agent");
        assert_eq!(post("/api/act", &user), "415", "a plain form");
        assert_eq!(post("/api/act", &format!("{user}{json}\r\nOrigin: https://evil.example")), "403", "another site");
        assert_eq!(post("/api/act", &format!("{user}{json}\r\nOrigin: null")), "403", "a hidden one");
        assert_eq!(post("/api/act", &format!("{user}{json}\r\nOrigin: http://{host}")), "400", "its own address");
        assert_eq!(code(format!("GET /api/look HTTP/1.1{user}")), "405");
        for path in ["/", "/.athen/api-key", "/../.athen/api-key", "/%2e%2e/.athen/athen.db", "//etc/passwd"] {
            assert_eq!(code(format!("GET {path} HTTP/1.1{user}")), "404", "{path}");
        }
        // Many wrong keys at once: one of them waits, the others are sent away, and the right one never waits.
        let start = Instant::now();
        let codes: Vec<_> = std::thread::scope(|s| {
            let tries: Vec<_> = (0..12)
                .map(|i| {
                    let post = &post;
                    s.spawn(move || post("/api/act", &format!("\r\nAuthorization: Bearer {i}{json}")))
                })
                .collect();
            std::thread::sleep(Duration::from_millis(100));
            let right = Instant::now();
            post("/api/act", &format!("{user}{json}"));
            assert!(right.elapsed() < Duration::from_millis(500));
            tries.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(codes.iter().filter(|c| *c == "429").count() >= 10, "{codes:?}");
        assert!(start.elapsed() >= Duration::from_secs(1));
    }

    #[test]
    fn a_client_looks_and_acts_with_the_key_only() {
        let folder = std::env::temp_dir().join(format!("athen-{}", new_epoch()));
        let a = Athen::open(&folder, 0).unwrap();
        a.set_paused(true);
        a.store.add_agent(&Agent { slug: "louis".into(), ..Agent::default() }).unwrap();
        let (address, key) = (a.address.trim_start_matches("http://").to_string(), a.window_key().to_string());
        let ask = |path: &str, key: &str, body: String| {
            use std::io::{Read, Write};
            let mut stream = std::net::TcpStream::connect(&address).unwrap();
            write!(stream, "POST {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            let (head, body) = answer.split_once("\r\n\r\n").unwrap();
            (head[9..12].to_string(), body.to_string())
        };
        let look = |l: &Look| {
            serde_json::from_str::<View>(&ask("/api/look", &key, serde_json::to_string(l).unwrap()).1).unwrap()
        };
        let act = |x: Action| {
            serde_json::from_str::<Answer>(&ask("/api/act", &key, serde_json::to_string(&x).unwrap()).1).unwrap()
        };

        assert_eq!(ask("/api/act", "wrong", "{}".into()).0, "401");
        assert_eq!(ask("/api/act", &key, "{}".into()).0, "400");
        assert_eq!(ask("/.athen/api-key", "", String::new()).0, "404");

        act(Action::Post { channel: GENERAL.into(), text: "one".into() }).unwrap();
        assert!(act(Action::Post { channel: GENERAL.into(), text: " ".into() }).is_err());
        let first = look(&Look { channel: GENERAL.into(), ..Look::default() });
        assert_eq!((first.messages.len(), first.agents.len(), first.paused), (1, 1, true));

        // It waits for something new, and gives only that.
        let next =
            Look { channel: GENERAL.into(), epoch: first.epoch, version: first.version, message: 1, ..Look::default() };
        let b = a.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            b.post(GENERAL, USER, "two").unwrap();
        });
        let second = look(&next);
        assert_eq!(second.messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["two"]);

        // After a reset, what it has is worth nothing.
        act(Action::Reset { agent: "louis".into(), channel: GENERAL.into() }).unwrap();
        let third = look(&next);
        assert_ne!(third.epoch, next.epoch);
        assert_eq!(third.messages.len(), 2);
    }
}
