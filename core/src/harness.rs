//! The agent programs a session can run in. To add one, implement `Harness` and list it in
//! `HARNESSES`.
use crate::{Result, Session};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

pub trait Harness: Send + Sync {
    fn name(&self) -> &'static str;
    fn models(&self) -> &'static [&'static str];
    fn efforts(&self) -> &'static [&'static str];
    /// Whether it can work on this computer; if not, what the user must do.
    fn check(&self) -> std::result::Result<(), Problem>;
    /// The command for one turn: it starts the session, or resumes it when `session.id` is set.
    /// The message is written to its standard input. `dir` is a place for config files; `url`
    /// and `token` lead to the MCP server.
    fn command(&self, session: &Session, dir: &Path, url: &str, token: &str) -> Result<Command>;
    /// What one line of its output says.
    fn parse(&self, line: &str) -> Vec<Event>;
}

/// Why a harness cannot work on this computer, and the command that repairs it.
#[derive(Clone, Debug)]
pub struct Problem {
    pub title: &'static str,
    pub why: &'static str,
    pub place: &'static str,
    pub command: &'static str,
    pub then: &'static str,
}

pub enum Event {
    /// The session's id, to resume it next time.
    Session(String),
    Text(String),
    /// The tool's name, a space, and its arguments in JSON. Our own tools are `post` and `query`.
    ToolCall(String),
    ToolResult(String),
    Error(String),
}

pub static HARNESSES: &[&dyn Harness] = &[&Claude];

pub fn find(name: &str) -> Option<&'static dyn Harness> {
    HARNESSES.iter().copied().find(|h| h.name() == name)
}

/// On Windows, run a program without opening a console window for it.
pub(crate) fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, 0x0800_0000);
    cmd
}

/// Claude Code, headless, in auto mode: it has all its tools, and its classifier checks the
/// actions. Nobody is there to approve, so what the classifier blocks is refused.
pub struct Claude;

impl Harness for Claude {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn models(&self) -> &'static [&'static str] {
        &["sonnet", "opus", "haiku", "fable"]
    }

    fn efforts(&self) -> &'static [&'static str] {
        &["low", "medium", "high", "xhigh", "max"]
    }

    fn check(&self) -> std::result::Result<(), Problem> {
        let Ok(out) = hidden(Command::new("claude").args(["auth", "status"])).output() else {
            return Err(Problem {
                title: "The \"claude\" command is missing",
                why: "Your agents run with the command line version of Claude Code. Claude Desktop is a \
                      separate program and does not install it.",
                place: if cfg!(windows) { "Paste this in PowerShell:" } else { "Paste this in a terminal:" },
                command: if cfg!(windows) {
                    "irm https://claude.ai/install.ps1 | iex"
                } else {
                    "curl -fsSL https://claude.ai/install.sh | bash"
                },
                then: "Open a new terminal, run \"claude\" once to log in, then restart Athen.",
            });
        };
        let status: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        match status["loggedIn"].as_bool() {
            Some(true) => Ok(()),
            Some(false) => Err(Problem {
                title: "Claude Code is not logged in",
                why: "The \"claude\" command is installed, but it has no account to work with. It has its own \
                      login, separate from Claude Desktop.",
                place: "Run this in a terminal, and log in:",
                command: "claude",
                then: "Then restart Athen.",
            }),
            None => Err(Problem {
                title: "Claude Code needs an update",
                why: "The \"claude\" command is installed, but it did not answer as expected. It is probably \
                      too old.",
                place: "Run this in a terminal:",
                command: "claude update",
                then: "Then restart Athen.",
            }),
        }
    }

    fn command(&self, session: &Session, dir: &Path, url: &str, token: &str) -> Result<Command> {
        let agent = &session.agent;
        let config = dir.join(format!("{}.{}.mcp.json", agent.slug, session.channel));
        std::fs::write(&config, json!({"mcpServers": {"athen": {
            "type": "http", "url": url, "alwaysLoad": true, "headers": {"Authorization": format!("Bearer {token}")}
        }}}).to_string())?;
        let mut cmd = Command::new("claude");
        cmd.args(["-p", "--output-format", "stream-json", "--verbose", "--permission-mode", "auto"])
            .args(["--allowedTools", "mcp__athen__query,mcp__athen__post", "--strict-mcp-config"])
            // Claude Code's own messaging reaches the user's other sessions, not the team.
            .args(["--disallowedTools", "SendMessage,ListAgents"])
            .args(["--model", &agent.model, "--effort", &agent.effort])
            .arg("--mcp-config").arg(config);
        if let Some(id) = &session.id {
            cmd.args(["--resume", id]);
        }
        Ok(cmd)
    }

    fn parse(&self, line: &str) -> Vec<Event> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return vec![] };
        let blocks = v["message"]["content"].as_array().map(Vec::as_slice).unwrap_or_default();
        match v["type"].as_str() {
            Some("system") if v["subtype"] == "init" => vec![Event::Session(plain(&v["session_id"]))],
            Some("assistant") => blocks.iter().filter_map(|b| match b["type"].as_str() {
                Some("text") => Some(Event::Text(plain(&b["text"]))),
                Some("tool_use") => Some(Event::ToolCall(format!("{} {}",
                    plain(&b["name"]).trim_start_matches("mcp__athen__"), b["input"]))),
                _ => None,
            }).collect(),
            Some("user") => blocks.iter().filter(|b| b["type"] == "tool_result")
                .map(|b| Event::ToolResult(plain(&b["content"]))).collect(),
            Some("result") if v["is_error"] == true => {
                let why = if v["result"].is_string() { &v["result"] } else { &v["subtype"] };
                vec![Event::Error(plain(why))]
            }
            _ => vec![],
        }
    }
}

/// The text of a JSON string, or of a list of text blocks.
fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(list) => list.iter().map(|b| b["text"].as_str().unwrap_or("[not text]"))
            .collect::<Vec<_>>().join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
