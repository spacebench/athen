//! What the server and its clients say to each other, in JSON over HTTP. A client has two calls:
//!
//! - `POST /api/look` with a `Look` gives a `View`, as soon as there is something new;
//! - `POST /api/act` with an `Action` gives an `Answer`.
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// The channel every project has.
pub const GENERAL: &str = "general";
/// The human's name on the bus.
pub const USER: &str = "user";
/// The compaction when its program decides, and the smallest one in tokens.
pub const AUTO: &str = "auto";
pub const MIN_COMPACTION: u64 = 100_000;

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct Agent {
    pub slug: String,
    pub harness: String,
    pub model: String,
    pub effort: String,
    /// After how many tokens a session is summarized, or "auto" to let its program decide.
    pub compaction: String,
    pub prompt: String,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub sender: String,
    pub text: String,
    /// In the local time of the server: `2027-01-31 07:00:00`.
    pub created_at: String,
    /// The channel its sender was working in, which can be another one.
    pub origin: String,
    /// The heartbeat that posted it, or 0.
    pub heartbeat: i64,
}

/// Tokens read for the first time, read again from the cache (mostly the session itself), and written.
#[derive(Clone, Copy, Default, PartialEq, Debug, Serialize, Deserialize)]
pub struct Tokens {
    pub read: i64,
    pub cached: i64,
    pub written: i64,
}

/// What an agent used, in all its sessions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Usage {
    pub agent: String,
    pub today: Tokens,
    /// Today and the six days before.
    pub week: Tokens,
    pub total: Tokens,
}

/// An agent that was woken up by a message and did not finish.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Failure {
    pub message: i64,
    pub agent: String,
    /// Stopped by the user.
    pub stopped: bool,
    pub why: String,
}

/// A message that is posted in a channel again and again.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Heartbeat {
    pub id: i64,
    pub channel: String,
    /// Who set it: its messages are theirs.
    pub sender: String,
    /// When, in the cron notation and the local time of the server.
    pub cron: String,
    pub text: String,
}

/// One thing that happened in a session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: i64,
    pub kind: String,
    pub text: String,
}

/// An agent program, and whether it works where the server is.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Program {
    pub name: String,
    pub state: Result<Choices, Problem>,
}

/// The models and the efforts an agent can have.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choices {
    pub models: Vec<Choice>,
    pub efforts: Vec<Choice>,
    /// Whether the compaction can be a number of tokens; if not, it is only "auto".
    pub compaction: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

/// Why an agent program cannot work, and the command that repairs it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Problem {
    pub title: Cow<'static, str>,
    pub why: Cow<'static, str>,
    pub place: Cow<'static, str>,
    pub command: Cow<'static, str>,
    pub then: Cow<'static, str>,
}

/// What a client looks at, and what it already has.
#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct Look {
    pub channel: String,
    /// The agent whose session is open.
    pub agent: Option<String>,
    /// From the last `View`: the answer waits for something newer. Empty and 0 to have all at once.
    pub epoch: String,
    pub version: u64,
    /// The last message and the last entry it has of this channel and this session, or 0.
    pub message: i64,
    pub entry: i64,
    /// When all is sent, how many messages and entries at most: the last ones. 0 is no limit.
    pub messages: i64,
    pub entries: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct View {
    /// When it is not the one of the `Look`, what the client has is worth nothing: this is all there is.
    pub epoch: String,
    pub version: u64,
    pub project: String,
    pub programs: Vec<Program>,
    pub agents: Vec<Agent>,
    pub channels: Vec<String>,
    pub heartbeats: Vec<Heartbeat>,
    /// Only the agents whose program said something about it.
    pub usage: Vec<Usage>,
    /// The sessions at work: agent and channel.
    pub working: Vec<(String, String)>,
    pub paused: bool,
    /// The agents that have a session in this channel.
    pub present: Vec<String>,
    /// Those after `Look::message`, and after `Look::entry`.
    pub messages: Vec<Message>,
    pub entries: Vec<Entry>,
    /// When all is sent: if there are older ones, left out by the limits.
    pub older_messages: bool,
    pub older_entries: bool,
    /// All those of this channel.
    pub failures: Vec<Failure>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Action {
    Post {
        channel: String,
        text: String,
    },
    AddChannel {
        name: String,
    },
    AddAgent(Agent),
    AddHeartbeat {
        channel: String,
        cron: String,
        text: String,
    },
    StopHeartbeat(i64),
    Reset {
        agent: String,
        channel: String,
    },
    /// Stop the turn of a session, and the commands it started.
    Stop {
        agent: String,
        channel: String,
    },
    Pause(bool),
}

/// What was done, or what is wrong.
pub type Answer = Result<String, String>;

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
