//! The tools of the agents, in MCP. Each turn has its own key, so the sender and the channel of a message are known, never declared.
use crate::server::{body, code, json as respond};
use crate::{Agent, Athen, Choice, Choices, MIN_COMPACTION, Result};
use serde_json::{Value, json};
use tiny_http::{Request, ResponseBox};

pub const TOOLS: [&str; 6] = ["post", "open_channel", "add_agent", "heartbeat", "stop_heartbeat", "query"];

/// The server has checked the key: the call is from this agent, in this channel.
pub fn answer(request: &mut Request, athen: &Athen, agent: &str, channel: &str) -> ResponseBox {
    let Some(call) = body::<Value>(request) else { return code(400) };
    if call["id"].is_null() {
        return code(202); // a notification: no answer
    }
    let mut reply = json!({"jsonrpc": "2.0", "id": call["id"]});
    match result(&call, agent, channel, athen) {
        Some(result) => reply["result"] = result,
        None => reply["error"] = json!({"code": -32601, "message": "unknown method or tool"}),
    }
    respond(&reply)
}

fn result(call: &Value, slug: &str, channel: &str, athen: &Athen) -> Option<Value> {
    let params = &call["params"];
    Some(match call["method"].as_str()? {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "athen", "version": env!("CARGO_PKG_VERSION")},
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": [
            tool("post", "Post a message in a channel. The user and the other agents only see what you post. \
                  @slug wakes that agent up: use it only when you need something from it, and stop when the \
                  request is done.", &["channel", "text"]),
            tool("open_channel", "Open a new channel, with its first message.", &["name", "text"]),
            tool("add_agent", &format!("Add an agent. A tag wakes it up. Its prompt is given to it at the start of each of its \
                  sessions. A session is summarized after `compaction` tokens: a number from {MIN_COMPACTION}, or auto.\n\n\
                  What is available:\n{}", programs(athen)),
                  &["slug", "harness", "model", "effort", "compaction", "prompt"]),
            tool("heartbeat", "Schedule a message in a channel: it is posted each time the cron expression says so, in the \
                  local time of this machine, until it is stopped. Its tags wake agents up, you included.",
                  &["channel", "cron", "text"]),
            tool("stop_heartbeat", "Stop a heartbeat.", &["id"]),
            tool("query", &format!("Read anything with a SQL query (read-only). The database:\n\n{}",
                  athen.store.schema()), &["sql"]),
        ]}),
        "tools/call" => {
            let arg = |name: &str| {
                params["arguments"][name].as_str().ok_or_else(|| format!("missing argument: {name}").into())
            };
            let result: Result<String> = match params["name"].as_str()? {
                "post" => arg("channel").and_then(|to| athen.post_from(channel, to, slug, arg("text")?)),
                "open_channel" => arg("name").and_then(|name| athen.open_channel(channel, name, slug, arg("text")?)),
                "add_agent" => agent(arg).and_then(|a| {
                    athen.add_agent(&a)?;
                    Ok(format!("@{} is added.", a.slug))
                }),
                "heartbeat" => arg("channel").and_then(|to| athen.add_heartbeat(to, slug, arg("cron")?, arg("text")?)),
                "stop_heartbeat" => {
                    let id = &params["arguments"]["id"]; // a number, or its text
                    let id = id.as_i64().or_else(|| id.as_str()?.trim().parse().ok());
                    id.ok_or_else(|| "the id is a number".into()).and_then(|id| athen.stop_heartbeat(id))
                }
                "query" => arg("sql").and_then(|sql| athen.store.query(sql)),
                _ => return None,
            };
            let failed = result.is_err();
            let text = result.unwrap_or_else(|e| e.to_string());
            json!({"content": [{"type": "text", "text": text}], "isError": failed})
        }
        _ => return None,
    })
}

fn agent<'a>(arg: impl Fn(&str) -> Result<&'a str>) -> Result<Agent> {
    let arg = |name| arg(name).map(String::from);
    Ok(Agent {
        slug: arg("slug")?,
        harness: arg("harness")?,
        model: arg("model")?,
        effort: arg("effort")?,
        compaction: arg("compaction")?,
        prompt: arg("prompt")?,
    })
}

/// The harnesses that work here, with what each one offers.
fn programs(athen: &Athen) -> String {
    let programs = athen.programs.lock().unwrap();
    let working = programs.iter().filter_map(|p| Some((&p.name, p.state.as_ref().ok()?)));
    let line = |(name, c): (&String, &Choices)| {
        let only_auto = if c.compaction { "" } else { "; compaction: only auto" };
        format!("- harness {name}; models: {}; efforts: {}{only_auto}", values(&c.models), values(&c.efforts))
    };
    working.map(line).collect::<Vec<_>>().join("\n")
}

pub fn values(list: &[Choice]) -> String {
    list.iter().map(|c| c.value.as_str()).collect::<Vec<_>>().join(", ")
}

fn tool(name: &str, description: &str, args: &[&str]) -> Value {
    let properties: serde_json::Map<_, _> = args.iter().map(|a| (a.to_string(), json!({"type": "string"}))).collect();
    json!({"name": name, "description": description, "inputSchema": {
        "type": "object", "properties": properties, "required": args}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Problem, Program};

    #[test]
    fn an_agent_adds_an_agent_that_can_work() {
        let folder = std::env::temp_dir().join(format!("athen-mcp-{}", std::process::id()));
        let athen = Athen::open(&folder, 0).unwrap();
        let list =
            |names: &[&str]| names.iter().map(|n| Choice { value: n.to_string(), label: n.to_string() }).collect();
        let has = |compaction| Ok(Choices { models: list(&["big", "small"]), efforts: list(&["low"]), compaction });
        let broken = Problem {
            title: "Antigravity is not ready".into(),
            why: "".into(),
            place: "".into(),
            command: "".into(),
            then: "".into(),
        };
        for (name, state) in [("claude", has(true)), ("antigravity", Err(broken)), ("vibe", has(false))] {
            athen.programs.lock().unwrap().push(Program { name: name.into(), state });
        }
        let call = |method: &str, params: Value| {
            result(&json!({"method": method, "params": params}), "louis", "general", &athen).unwrap()
        };

        let tools = call("tools/list", json!({}))["tools"].clone();
        let names: Vec<_> = tools.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, TOOLS);
        let about = tools[2]["description"].as_str().unwrap();
        assert!(about.contains("harness claude; models: big, small; efforts: low\n"), "{about}");
        assert!(about.ends_with("efforts: low; compaction: only auto") && !about.contains("antigravity"), "{about}");

        let add = |change: Value| {
            let mut args = json!({"slug": "marie", "harness": "claude", "model": "big", "effort": "low",
                "compaction": "150000", "prompt": "You write."});
            for (key, value) in change.as_object().unwrap() {
                args[key] = value.clone();
            }
            let said = call("tools/call", json!({"name": "add_agent", "arguments": args}));
            (said["isError"] == true, said["content"][0]["text"].as_str().unwrap().to_string())
        };
        for (change, why) in [
            (json!({"slug": "user"}), "already taken"),
            (json!({"slug": "Marie"}), "a slug is made of"),
            (json!({"harness": "other"}), "unknown harness"),
            (json!({"harness": "antigravity"}), "not ready"),
            (json!({"model": "huge"}), "claude has no model \"huge\", only: big, small"),
            (json!({"effort": "max"}), "no effort"),
            (json!({"compaction": "99999"}), "from 100000"),
            (json!({"compaction": "150k"}), "from 100000"),
            (json!({"harness": "vibe"}), "can only be \"auto\""),
            (json!({"prompt": null}), "missing argument: prompt"),
        ] {
            let (failed, said) = add(change);
            assert!(failed && said.contains(why), "{said}");
        }
        assert!(athen.agents().unwrap().is_empty());
        assert_eq!(add(json!({})), (false, "@marie is added.".into()));
        assert!(add(json!({})).1.contains("already taken"));
        let marie = &athen.agents().unwrap()[0];
        assert_eq!((marie.compaction.as_str(), marie.prompt.as_str()), ("150000", "You write."));
        assert!(athen.messages("general").unwrap().is_empty() && athen.working().unwrap().is_empty());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
