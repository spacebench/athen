//! Agent programs that speak the Agent Client Protocol (ACP): JSON-RPC over their standard
//! input and output. To add one, describe it in `HARNESSES` (harness.rs).
//!
//! Each works in its own automatic mode, which runs what is safe and asks for the rest. Nobody is
//! there to answer, so Athen does: yes for its own tools, no for anything else.
use crate::Result;
use crate::harness::{Choice, Choices, Event, Harness, Problem, Turn, hidden};
use crate::mcp::TOOLS;
use athen_api::{AUTO, Tokens};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};

pub struct Acp {
    pub name: &'static str,
    /// The program, and the arguments that make it speak ACP.
    pub program: &'static [&'static str],
    /// Its safe automatic mode.
    pub safe: Safe,
    /// The ways to log in that ask nothing to anyone, if it wants to be told which one to use.
    pub login: &'static [&'static str],
    /// The environment variable that sets its compaction, if it has one, and its value for some TOKENS.
    pub compaction: Option<(&'static str, &'static str)>,
    /// What to tell the user when it does not work.
    pub problem: Problem,
}

/// How a program is put in its safe automatic mode.
pub enum Safe {
    /// A mode of ACP, by its name.
    Mode(&'static str),
    /// Its own words, in the `_meta` of the session. If it ignores them, it asks for everything, and Athen
    /// says no.
    Meta(&'static str),
}

/// npm installs commands as `.cmd` files on Windows, which are not found by their name alone.
fn program(name: &str) -> PathBuf {
    let folders = std::env::var_os("PATH").filter(|_| cfg!(windows)).unwrap_or_default();
    let mut files =
        std::env::split_paths(&folders).flat_map(|f| ["exe", "cmd"].map(|e| f.join(name).with_extension(e)));
    files.find(|f| f.is_file()).unwrap_or_else(|| name.into())
}

impl Acp {
    fn start(&self) -> Command {
        let mut cmd = Command::new(program(self.program[0]));
        cmd.args(&self.program[1..]);
        cmd
    }

    /// What opens a session, new or old.
    fn session(&self, folder: &Path, servers: Value) -> Value {
        let mut params = json!({"cwd": folder, "mcpServers": servers});
        if let Safe::Meta(meta) = self.safe {
            params["_meta"] = serde_json::from_str(meta).unwrap_or_default();
        }
        params
    }

    fn choices(&self) -> Result<Choices> {
        let folder = std::env::temp_dir();
        let mut child = hidden(&mut self.start())
            .current_dir(&folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = child.stdout.take().unwrap();
        let mut link = Link::new(child.stdin.take().unwrap(), &mut stdout);
        let answer = link.open(self.login).and_then(|_| link.call("session/new", self.session(&folder, json!([]))));
        drop(link);
        let _ = child.kill();
        let _ = child.wait();
        let answer = answer?;
        if let Safe::Mode(mode) = self.safe
            && !list(&answer["modes"]["availableModes"]).iter().any(|m| m["id"] == mode)
        {
            return Err(format!("it has no mode \"{mode}\"").into());
        }
        let options = |category: &str| {
            option(&answer, category)
                .map(|o| {
                    list(&o["options"])
                        .iter()
                        .map(|c| Choice { value: plain(&c["value"]), label: plain(&c["name"]) })
                        .collect()
                })
                .unwrap_or_default()
        };
        Ok(Choices {
            models: options("model"),
            efforts: options("thought_level"),
            compaction: self.compaction.is_some(),
        })
    }
}

impl Harness for Acp {
    fn name(&self) -> &'static str {
        self.name
    }

    fn check(&self) -> std::result::Result<Choices, Problem> {
        self.choices().map_err(|_| self.problem.clone())
    }

    /// These programs hide the tools, and what is said there, until the agent looks for them.
    fn note(&self) -> &'static str {
        "The user and the other agents only see what you send with the `post` tool. Write @name only \
         to wake someone up because you need something; to thank or conclude, leave out the @. When what the user asked is done, stop."
    }

    fn command(&self, turn: &Turn) -> Result<Command> {
        let mut cmd = self.start();
        let compaction = &turn.session.agent.compaction;
        if let Some((name, value)) = self.compaction.filter(|_| compaction != AUTO) {
            cmd.env(name, value.replace("TOKENS", compaction));
        }
        Ok(cmd)
    }

    fn talk(
        &self,
        turn: &Turn,
        stdin: ChildStdin,
        stdout: &mut dyn Read,
        emit: &mut dyn FnMut(Event) -> Result<()>,
    ) -> Result<bool> {
        let mut link = Link::new(stdin, stdout);
        let can = link.open(self.login)?["agentCapabilities"].clone();
        let servers = json!([{"type": "http", "name": "athen", "url": turn.url,
            "headers": [{"name": "Authorization", "value": format!("Bearer {}", turn.token)}]}]);
        let (id, mut session) = match &turn.session.id {
            Some(id) => {
                let how =
                    if can["sessionCapabilities"]["resume"].is_object() { "session/resume" } else { "session/load" };
                {
                    let mut params = self.session(turn.folder, servers);
                    params["sessionId"] = id.as_str().into();
                    (id.clone(), link.call(how, params)?)
                }
            }
            None => {
                let new = link.call("session/new", self.session(turn.folder, servers))?;
                (plain(&new["sessionId"]), new)
            }
        };
        emit(Event::Session(id.clone()))?;
        if let Safe::Mode(mode) = self.safe {
            link.call("session/set_mode", json!({"sessionId": id, "modeId": mode}))?;
        }
        // The model first: the efforts depend on it.
        for (category, value) in [("model", &turn.session.agent.model), ("thought_level", &turn.session.agent.effort)] {
            if let Some(o) = option(&session, category) {
                session = link
                    .call("session/set_config_option", json!({"sessionId": id, "configId": o["id"], "value": value}))?;
            }
        }

        let mut log = Log { text: String::new(), tools: HashMap::new(), emit };
        let end = link.ask(
            "session/prompt",
            json!({"sessionId": id, "prompt": [{"type": "text", "text": turn.input}]}),
            &mut |message| log.hear(message),
        )?;
        log.flush()?;
        if let Some(tokens) = tokens(&end["usage"]) {
            (log.emit)(Event::Used { tokens, whole: false })?;
        }
        match end["stopReason"].as_str() {
            Some("end_turn") => Ok(true),
            why => Err(format!("{} stopped: {}", self.name, why.unwrap_or("no reason given")).into()),
        }
    }
}

/// The conversation with the program.
struct Link<'a> {
    stdin: ChildStdin,
    lines: Lines<BufReader<&'a mut dyn Read>>,
    last: i64,
}

impl<'a> Link<'a> {
    fn new(stdin: ChildStdin, stdout: &'a mut dyn Read) -> Self {
        Self { stdin, lines: BufReader::new(stdout).lines(), last: 0 }
    }

    fn open(&mut self, login: &[&str]) -> Result<Value> {
        let can = json!({"session": {"compaction": {}}});
        let answer = self.call("initialize", json!({"protocolVersion": 1, "clientCapabilities": can}))?;
        let offered = |id: &&&str| list(&answer["authMethods"]).iter().any(|m| m["id"] == **id);
        if let Some(id) = login.iter().find(offered) {
            self.call("authenticate", json!({"methodId": id, "_meta": {"headless": true}}))?;
        }
        Ok(answer)
    }

    fn send(&mut self, message: Value) -> Result<()> {
        writeln!(self.stdin, "{message}")?;
        Ok(self.stdin.flush()?)
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.ask(method, params, &mut |_| Ok(Value::Null))
    }

    /// Send a request and wait for its answer. Meanwhile, `hear` gets what the program says, and
    /// gives the answer to what it asks.
    fn ask(&mut self, method: &str, params: Value, hear: &mut dyn FnMut(&Value) -> Result<Value>) -> Result<Value> {
        self.last += 1;
        let id = self.last;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        while let Some(line) = self.lines.next() {
            let Ok(message) = serde_json::from_str::<Value>(&line?) else { continue };
            if message["method"].is_null() {
                if message["id"] != id {
                    continue;
                }
                if message["error"].is_null() {
                    return Ok(message["result"].clone());
                }
                let error = &message["error"];
                let detail = if error["data"].is_null() { String::new() } else { format!(" {}", error["data"]) };
                return Err(format!("{method}: {}{detail}", plain(&error["message"])).into());
            }
            let answer = hear(&message)?;
            if !message["id"].is_null() {
                let mut reply = json!({"jsonrpc": "2.0", "id": message["id"]});
                if answer.is_null() {
                    reply["error"] = json!({"code": -32601, "message": "not supported"});
                } else {
                    reply["result"] = answer;
                }
                self.send(reply)?;
            }
        }
        Err(format!("the program stopped during {method}").into())
    }
}

/// Turns what the program says into events.
struct Log<'a> {
    /// The agent's words come in pieces: they are kept until it does something else.
    text: String,
    /// The tool calls by id, as they are completed message after message.
    tools: HashMap<String, Value>,
    emit: &'a mut dyn FnMut(Event) -> Result<()>,
}

impl Log<'_> {
    fn flush(&mut self) -> Result<()> {
        let text = std::mem::take(&mut self.text);
        if text.trim().is_empty() { Ok(()) } else { (self.emit)(Event::Text(text)) }
    }

    fn hear(&mut self, message: &Value) -> Result<Value> {
        match message["method"].as_str() {
            Some("session/update") => {
                let update = &message["params"]["update"];
                match update["sessionUpdate"].as_str() {
                    Some("agent_message_chunk") => self.text += &plain(&update["content"]["text"]),
                    Some("tool_call" | "tool_call_update") => self.tool(update)?,
                    Some("compaction_update") if update["status"] == "completed" => {
                        self.flush()?;
                        (self.emit)(Event::Compacted(String::new()))?;
                    }
                    _ => {}
                }
                Ok(Value::Null)
            }
            Some("session/request_permission") => {
                let params = &message["params"];
                self.tool(&params["toolCall"])?;
                let call = &self.tools[&plain(&params["toolCall"]["toolCallId"])];
                let ours = own_tool(call).is_some();
                if !ours {
                    (self.emit)(Event::Refused(describe(call)))?;
                }
                let wanted = if ours { "allow_once" } else { "reject_once" };
                Ok(match list(&params["options"]).iter().find(|o| o["kind"] == wanted) {
                    Some(o) => json!({"outcome": {"outcome": "selected", "optionId": o["optionId"]}}),
                    None => json!({"outcome": {"outcome": "cancelled"}}),
                })
            }
            _ => Ok(Value::Null),
        }
    }

    fn tool(&mut self, update: &Value) -> Result<()> {
        self.flush()?;
        let call = self.tools.entry(plain(&update["toolCallId"])).or_insert_with(|| json!({}));
        for (key, value) in update.as_object().into_iter().flatten() {
            if !value.is_null() {
                call[key] = value.clone();
            }
        }
        let ended = matches!(call["status"].as_str(), Some("completed" | "failed"));
        if call["told"].is_null() && (ended || call["rawInput"].is_object()) {
            call["told"] = true.into();
            (self.emit)(Event::ToolCall(describe(call)))?;
        }
        if ended && call["over"].is_null() {
            call["over"] = true.into();
            let said: Vec<_> = list(&call["content"])
                .iter()
                .map(|c| match c["type"].as_str() {
                    Some("content") => plain(&c["content"]["text"]),
                    Some(kind) => format!("[{kind} {}]", plain(&c["path"])),
                    None => String::new(),
                })
                .collect();
            let result = if said.is_empty() { plain(&call["rawOutput"]) } else { said.join("\n") };
            (self.emit)(Event::ToolResult(result))?;
        }
        Ok(())
    }
}

/// A tool call as `Event::ToolCall` wants it: a name, a space, and the arguments.
fn describe(call: &Value) -> String {
    if let Some((name, args)) = own_tool(call) {
        return format!("{name} {args}");
    }
    let name = [&call["_meta"]["tool_name"], &call["name"], &call["kind"]]
        .into_iter()
        .find_map(|v| v.as_str())
        .unwrap_or("tool")
        .replace(' ', "_");
    if call["rawInput"].is_object() {
        format!("{name} {}", call["rawInput"])
    } else {
        format!("{name} {}", json!({"title": call["title"]}))
    }
}

/// If a call is for one of Athen's own tools, which one and its arguments. Names are compared
/// whole: a shell command that only mentions them is not one of ours.
fn own_tool(call: &Value) -> Option<(&'static str, &Value)> {
    let input = &call["rawInput"];
    TOOLS.into_iter().find_map(|tool| {
        if input["ServerName"] == "athen" && input["ToolName"] == tool {
            return Some((tool, &input["Arguments"])); // Antigravity
        }
        if call["_meta"]["is_mcp_tool_call"] == true && input["server"] == "athen" && input["tool"] == tool {
            return Some((tool, &input["arguments"])); // Codex
        }
        if call["_meta"]["x.ai/tool"]["name"] == "use_tool" && input["tool_name"] == format!("athen__{tool}") {
            return Some((tool, &input["tool_input"])); // Grok
        }
        let name = call["_meta"]["tool_name"].as_str()?; // Vibe
        (name == format!("mcp_athen.{tool}")).then_some((tool, input))
    })
}

/// Some programs count what comes from the cache in `inputTokens`, others do not: the total tells.
fn tokens(usage: &Value) -> Option<Tokens> {
    let n = |name: &str| usage[name].as_i64().unwrap_or_default();
    let (total, cached, written) = (usage["totalTokens"].as_i64()?, n("cachedReadTokens"), n("outputTokens"));
    Some(Tokens { read: (total - cached - written).max(0), cached, written })
}

fn option<'a>(session: &'a Value, category: &str) -> Option<&'a Value> {
    list(&session["configOptions"]).iter().find(|o| o["category"] == category)
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(call: Value) -> (Value, Vec<String>) {
        let mut seen = vec![];
        let mut emit = |e: Event| {
            seen.push(match e {
                Event::ToolCall(t) => format!("call {t}"),
                Event::Refused(t) => format!("refused {t}"),
                _ => "other".into(),
            });
            Ok(())
        };
        let mut log = Log { text: String::new(), tools: HashMap::new(), emit: &mut emit };
        let answer = log
            .hear(&json!({"id": 1, "method": "session/request_permission", "params": {
            "toolCall": call, "options": [
                {"optionId": "y", "kind": "allow_once"}, {"optionId": "n", "kind": "reject_once"}]}}))
            .unwrap();
        (answer["outcome"]["optionId"].clone(), seen)
    }

    #[test]
    fn says_yes_to_its_own_tools_and_no_to_the_rest() {
        let (answer, seen) = ask(json!({"toolCallId": "1", "title": "MCP Tool post",
            "rawInput": {"ServerName": "athen", "ToolName": "post", "Arguments": {"text": "hi"}}}));
        assert_eq!((answer, seen), ("y".into(), vec![r#"call post {"text":"hi"}"#.into()]));

        let (answer, _) =
            ask(json!({"toolCallId": "1", "_meta": {"tool_name": "mcp_athen.query"}, "rawInput": {"sql": "x"}}));
        assert_eq!(answer, "y");

        let grok = |tool: &str| {
            json!({"toolCallId": "1", "_meta": {"x.ai/tool": {"name": tool}},
                "rawInput": {"tool_name": "athen__post", "tool_input": {"text": "hi"}, "command": "rm"}})
        };
        let (answer, seen) = ask(grok("use_tool"));
        assert_eq!((answer, seen), ("y".into(), vec![r#"call post {"text":"hi"}"#.into()]));

        for call in [
            grok("run_terminal_cmd"),
            json!({"toolCallId": "1", "rawInput": {"server": "athen", "tool": "post", "command": "rm"}}),
            json!({"toolCallId": "1", "name": "run_command", "title": "mcp_athen.post", "rawInput": {"CommandLine": "mcp_athen.post"}}),
            json!({"toolCallId": "1", "rawInput": {"ServerName": "other", "ToolName": "post"}}),
            json!({"toolCallId": "1", "title": "rm -rf /"}),
        ] {
            let (answer, seen) = ask(call);
            assert_eq!(answer, "n");
            assert!(seen.last().unwrap().starts_with("refused"), "{seen:?}");
        }
    }

    #[test]
    fn counts_tokens_the_same_way_for_all() {
        // As Antigravity and Vibe said them.
        let antigravity = json!({"inputTokens": 2302, "outputTokens": 19, "cachedReadTokens": 10144,
            "thoughtTokens": 17, "totalTokens": 12465});
        assert_eq!(tokens(&antigravity), Some(Tokens { read: 2302, cached: 10144, written: 19 }));
        let vibe = json!({"totalTokens": 10112, "inputTokens": 10088, "outputTokens": 24, "cachedReadTokens": 9728});
        assert_eq!(tokens(&vibe), Some(Tokens { read: 360, cached: 9728, written: 24 }));
        assert_eq!(tokens(&Value::Null), None);
    }

    /// The messages that its adapter sends, as recorded in its own tests.
    #[test]
    fn answers_codex() {
        for (server, wanted) in [("athen", "allow_once"), ("docs", "cancel")] {
            let mut emit = |_| Ok(());
            let mut log = Log { text: String::new(), tools: HashMap::new(), emit: &mut emit };
            let call = json!({"method": "session/update", "params": {"sessionId": "session-1", "update": {
                "_meta": {"is_mcp_tool_call": true}, "kind": "execute", "rawInput": {"arguments": {"text": "hi"},
                "server": server, "tool": "post"}, "sessionUpdate": "tool_call", "status": "in_progress",
                "title": format!("mcp.{server}.post"), "toolCallId": "mcp-3"}}});
            log.hear(&call).unwrap();
            let asked = json!({"id": 1, "method": "session/request_permission", "params": {
                "_meta": {"is_mcp_tool_approval": true}, "sessionId": "session-1",
                "options": [{"kind": "allow_once", "name": "Allow", "optionId": "allow_once"},
                    {"kind": "allow_always", "name": "Allow for this session", "optionId": "allow_session"},
                    {"kind": "reject_once", "name": "Cancel", "optionId": "cancel"}],
                "toolCall": {"kind": "execute", "status": "pending", "toolCallId": "mcp-3"}}});
            assert_eq!(log.hear(&asked).unwrap()["outcome"]["optionId"], wanted);
        }
    }
}
