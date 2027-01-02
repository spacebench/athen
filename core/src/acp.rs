//! Agent programs that speak the Agent Client Protocol (ACP): JSON-RPC over their standard
//! input and output. To add one, describe it in `HARNESSES` (harness.rs).
//!
//! Each works in its own automatic mode, which runs what is safe and asks for the rest. Nobody is
//! there to answer, so Athen does: yes for its own tools, no for anything else.
use crate::Result;
use crate::harness::{Choice, Choices, Event, Harness, Problem, Turn, hidden};
use crate::mcp::TOOLS;
use athen_api::AUTO;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::process::{ChildStdin, Command, Stdio};

pub struct Acp {
    pub name: &'static str,
    /// The program, and the arguments that make it speak ACP.
    pub program: &'static [&'static str],
    /// The name it gives to its safe automatic mode.
    pub mode: &'static str,
    /// The environment variable that sets its compaction in tokens, if it has one.
    pub compaction: Option<&'static str>,
    /// What to tell the user when it does not work.
    pub problem: Problem,
}

impl Acp {
    fn start(&self) -> Command {
        let mut cmd = Command::new(self.program[0]);
        cmd.args(&self.program[1..]);
        cmd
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
        let answer = link.open().and_then(|_| link.call("session/new", json!({"cwd": folder, "mcpServers": []})));
        drop(link);
        let _ = child.kill();
        let _ = child.wait();
        let answer = answer?;
        if !list(&answer["modes"]["availableModes"]).iter().any(|m| m["id"] == self.mode) {
            return Err(format!("it has no mode \"{}\"", self.mode).into());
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
        if let Some(name) = self.compaction.filter(|_| compaction != AUTO) {
            cmd.env(name, compaction);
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
        let can = link.open()?["agentCapabilities"].clone();
        let servers = json!([{"type": "http", "name": "athen", "url": turn.url,
            "headers": [{"name": "Authorization", "value": format!("Bearer {}", turn.token)}]}]);
        let (id, mut session) = match &turn.session.id {
            Some(id) => {
                let how =
                    if can["sessionCapabilities"]["resume"].is_object() { "session/resume" } else { "session/load" };
                (id.clone(), link.call(how, json!({"sessionId": id, "cwd": turn.folder, "mcpServers": servers}))?)
            }
            None => {
                let new = link.call("session/new", json!({"cwd": turn.folder, "mcpServers": servers}))?;
                (plain(&new["sessionId"]), new)
            }
        };
        emit(Event::Session(id.clone()))?;
        link.call("session/set_mode", json!({"sessionId": id, "modeId": self.mode}))?;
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

    fn open(&mut self) -> Result<Value> {
        self.call("initialize", json!({"protocolVersion": 1, "clientCapabilities": {"session": {"compaction": {}}}}))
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
        let name = call["_meta"]["tool_name"].as_str()?; // Vibe
        (name == format!("mcp_athen.{tool}")).then_some((tool, input))
    })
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

        for call in [
            json!({"toolCallId": "1", "name": "run_command", "title": "mcp_athen.post", "rawInput": {"CommandLine": "mcp_athen.post"}}),
            json!({"toolCallId": "1", "rawInput": {"ServerName": "other", "ToolName": "post"}}),
            json!({"toolCallId": "1", "title": "rm -rf /"}),
        ] {
            let (answer, seen) = ask(call);
            assert_eq!(answer, "n");
            assert!(seen.last().unwrap().starts_with("refused"), "{seen:?}");
        }
    }
}
