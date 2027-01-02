//! The agent programs a session can run in. To add one, implement `Harness` and list it in
//! `HARNESSES`.
use crate::acp::{Acp, Safe};
use crate::keys::write_private;
use crate::mcp::TOOLS;
use crate::{Result, Session};
use athen_api::{AUTO, Tokens};
pub use athen_api::{Choice, Choices, Problem};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{ChildStdin, Command};

pub trait Harness: Send + Sync {
    fn name(&self) -> &'static str;
    /// What it offers on this computer; or if it cannot work, what the user must do. It can take
    /// a few seconds.
    fn check(&self) -> std::result::Result<Choices, Problem>;
    /// Something its agents must be told at the start of a session.
    fn note(&self) -> &'static str {
        ""
    }
    /// The program to start for one turn.
    fn command(&self, turn: &Turn) -> Result<Command>;
    /// Have the turn with that program: start the session, or resume it when `session.id` is set,
    /// give it the input, and `emit` what happens until the end. False if it stopped before.
    fn talk(
        &self,
        turn: &Turn,
        stdin: ChildStdin,
        stdout: &mut dyn Read,
        emit: &mut dyn FnMut(Event) -> Result<()>,
    ) -> Result<bool>;
}

pub struct Turn<'a> {
    pub session: &'a Session,
    pub input: &'a str,
    /// The project folder, where the agent works.
    pub folder: &'a Path,
    /// A file for the configuration of the program, if it needs one. It is removed after the turn.
    pub config: &'a Path,
    /// The MCP server, and the session's token for it.
    pub url: &'a str,
    pub token: &'a str,
}

pub enum Event {
    /// The session's id, to resume it next time. It comes once the session has its input.
    Session(String),
    Text(String),
    /// The tool's name, a space, and its arguments in JSON. Ours are in `mcp::TOOLS`.
    ToolCall(String),
    ToolResult(String),
    /// Something it asked to do and that Athen refused, as in `ToolCall`.
    Refused(String),
    /// The tokens of this turn; or if `whole`, of the session since it began.
    Used {
        tokens: Tokens,
        whole: bool,
    },
    /// The program summarized the session to make room; what it says about it.
    Compacted(String),
}

pub static HARNESSES: &[&dyn Harness] = &[
    #[cfg(test)]
    &crate::fake::Fake,
    &Claude,
    &Acp {
        name: "antigravity",
        program: &["agy", "acp"],
        safe: Safe::Mode("auto"),
        login: &[],
        compaction: Some(("AGY_CLI_AUTO_COMPACT_OVERRIDE", "TOKENS")),
        problem: Problem {
            title: Cow::Borrowed("Antigravity is not ready"),
            why: Cow::Borrowed("The \"agy\" command is missing, or it is not logged in."),
            place: Cow::Borrowed("Once it is installed, run this in a terminal and log in:"),
            command: Cow::Borrowed("agy"),
            then: Cow::Borrowed("Then restart Athen."),
        },
    },
    &Acp {
        name: "vibe",
        program: &["vibe-acp"],
        safe: Safe::Mode("smart-approve"),
        login: &[],
        compaction: None,
        problem: Problem {
            title: Cow::Borrowed("Mistral Vibe is not ready"),
            why: Cow::Borrowed("The \"vibe\" command is missing, or it is not logged in."),
            place: Cow::Borrowed("Once it is installed, run this in a terminal and log in:"),
            command: Cow::Borrowed("vibe"),
            then: Cow::Borrowed("Then restart Athen."),
        },
    },
    // Codex does not speak ACP itself: this is the adapter of the ACP project.
    &Acp {
        name: "codex",
        program: &["codex-acp"],
        safe: Safe::Mode("agent"), // "Auto review"
        login: &[],
        compaction: Some(("CODEX_CONFIG", r#"{"model_auto_compact_token_limit": TOKENS}"#)),
        problem: Problem {
            title: Cow::Borrowed("Codex is not ready"),
            why: Cow::Borrowed("The \"codex-acp\" command is missing, or Codex is not logged in (\"codex login\")."),
            place: Cow::Borrowed("It needs Node.js. To install it, run this in a terminal:"),
            command: Cow::Borrowed("npm install -g @openai/codex @agentclientprotocol/codex-acp"),
            then: Cow::Borrowed("Run \"codex login\", then restart Athen."),
        },
    },
    &Acp {
        name: "grok",
        program: &["grok", "--no-auto-update", "agent", "stdio"],
        safe: Safe::Meta(r#"{"autoMode": true, "yoloMode": false}"#),
        login: &["cached_token", "xai.api_key"],
        compaction: None, // only a percentage
        problem: Problem {
            title: Cow::Borrowed("Grok is not ready"),
            why: Cow::Borrowed("The \"grok\" command is missing, or it is not logged in."),
            place: Cow::Borrowed("Once it is installed, run this in a terminal:"),
            command: Cow::Borrowed("grok login"),
            then: Cow::Borrowed("Then restart Athen."),
        },
    },
];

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

    fn check(&self) -> std::result::Result<Choices, Problem> {
        let Ok(out) = hidden(Command::new("claude").args(["auth", "status"])).output() else {
            return Err(Problem {
                title: Cow::Borrowed("The \"claude\" command is missing"),
                why: Cow::Borrowed(
                    "Your agents run with the command line version of Claude Code. Claude Desktop is a \
                      separate program and does not install it.",
                ),
                place: Cow::Borrowed(if cfg!(windows) {
                    "Paste this in PowerShell:"
                } else {
                    "Paste this in a terminal:"
                }),
                command: Cow::Borrowed(if cfg!(windows) {
                    "irm https://claude.ai/install.ps1 | iex"
                } else {
                    "curl -fsSL https://claude.ai/install.sh | bash"
                }),
                then: Cow::Borrowed("Open a new terminal, run \"claude\" once to log in, then restart Athen."),
            });
        };
        let status: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
        match status["loggedIn"].as_bool() {
            Some(true) => {
                let list = |names: &[&str]| {
                    names.iter().map(|n| Choice { value: n.to_string(), label: n.to_string() }).collect()
                };
                Ok(Choices {
                    models: list(&["sonnet", "opus", "haiku", "fable"]),
                    efforts: list(&["low", "medium", "high", "xhigh", "max"]),
                    compaction: true,
                })
            }
            Some(false) => Err(Problem {
                title: Cow::Borrowed("Claude Code is not logged in"),
                why: Cow::Borrowed(
                    "The \"claude\" command is installed, but it has no account to work with. It has its own \
                      login, separate from Claude Desktop.",
                ),
                place: Cow::Borrowed("Run this in a terminal, and log in:"),
                command: Cow::Borrowed("claude"),
                then: Cow::Borrowed("Then restart Athen."),
            }),
            None => Err(Problem {
                title: Cow::Borrowed("Claude Code needs an update"),
                why: Cow::Borrowed(
                    "The \"claude\" command is installed, but it did not answer as expected. It is probably \
                      too old.",
                ),
                place: Cow::Borrowed("Run this in a terminal:"),
                command: Cow::Borrowed("claude update"),
                then: Cow::Borrowed("Then restart Athen."),
            }),
        }
    }

    fn command(&self, turn: &Turn) -> Result<Command> {
        let (session, agent) = (turn.session, &turn.session.agent);
        let headers = json!({"Authorization": format!("Bearer {}", turn.token)});
        let athen = json!({"type": "http", "url": turn.url, "alwaysLoad": true, "headers": headers});
        write_private(turn.config, &json!({"mcpServers": {"athen": athen}}).to_string())?;
        let mut cmd = Command::new("claude");
        cmd.args(["-p", "--output-format", "stream-json", "--verbose", "--permission-mode", "auto"])
            .args(["--allowedTools", &TOOLS.map(|t| format!("mcp__athen__{t}")).join(","), "--strict-mcp-config"])
            // Claude Code's own messaging reaches the user's other sessions, not the team.
            .args(["--disallowedTools", "SendMessage,ListAgents"])
            .args(["--model", &agent.model, "--effort", &agent.effort])
            .arg("--mcp-config")
            .arg(turn.config);
        if agent.compaction != AUTO {
            cmd.args(["--autocompact", &agent.compaction]);
        }
        if let Some(id) = &session.id {
            cmd.args(["--resume", id]);
        }
        Ok(cmd)
    }

    fn talk(
        &self,
        turn: &Turn,
        mut stdin: ChildStdin,
        stdout: &mut dyn Read,
        emit: &mut dyn FnMut(Event) -> Result<()>,
    ) -> Result<bool> {
        let _ = stdin.write_all(turn.input.as_bytes());
        drop(stdin);
        let mut result = None;
        for line in BufReader::new(stdout).lines() {
            let Ok(v) = serde_json::from_str::<Value>(&line?) else { continue };
            let blocks = v["message"]["content"].as_array().map(Vec::as_slice).unwrap_or_default();
            match v["type"].as_str() {
                Some("system") if v["subtype"] == "init" => emit(Event::Session(plain(&v["session_id"])))?,
                Some("system") if v["subtype"] == "compact_boundary" => {
                    let tokens = |name: &str| v["compact_metadata"][name].to_string();
                    emit(Event::Compacted(format!("{} → {} tokens", tokens("pre_tokens"), tokens("post_tokens"))))?;
                }
                Some("assistant" | "user") => {
                    for b in blocks {
                        match b["type"].as_str() {
                            Some("text") if v["type"] == "assistant" => emit(Event::Text(plain(&b["text"])))?,
                            Some("tool_use") => emit(Event::ToolCall(format!(
                                "{} {}",
                                plain(&b["name"]).trim_start_matches("mcp__athen__"),
                                b["input"]
                            )))?,
                            Some("tool_result") => emit(Event::ToolResult(plain(&b["content"])))?,
                            _ => {}
                        }
                    }
                }
                Some("result") => {
                    // `usage` forgets the subagents. This one has everything, for the whole session.
                    let mut tokens = Tokens::default();
                    for model in v["modelUsage"].as_object().into_iter().flat_map(|m| m.values()) {
                        let n = |name: &str| model[name].as_i64().unwrap_or_default();
                        tokens.read += n("inputTokens") + n("cacheCreationInputTokens");
                        tokens.cached += n("cacheReadInputTokens");
                        tokens.written += n("outputTokens");
                    }
                    if tokens != Tokens::default() {
                        emit(Event::Used { tokens, whole: true })?;
                    }
                    result = Some(v);
                }
                _ => {}
            }
        }
        match result {
            Some(v) if v["is_error"] == true => {
                Err(plain(if v["result"].is_string() { &v["result"] } else { &v["subtype"] }).into())
            }
            result => Ok(result.is_some()),
        }
    }
}

/// The text of a JSON string, or of a list of text blocks.
fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(list) => {
            list.iter().map(|b| b["text"].as_str().unwrap_or("[not text]")).collect::<Vec<_>>().join("\n")
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
