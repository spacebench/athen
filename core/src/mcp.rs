//! The MCP server: three tools, `query`, `post` and `open_channel`, over HTTP on this machine only. Each session
//! has its own token, so the sender and the channel of a message are known, never declared.
use crate::{Athen, Result};
use serde_json::{Value, json};
use std::sync::Arc;
use tiny_http::{Header, Method, Request, Response, Server};

pub fn serve(server: Server, athen: Arc<Athen>) {
    for request in server.incoming_requests() {
        let athen = athen.clone();
        std::thread::spawn(move || handle(request, &athen));
    }
}

fn handle(mut request: Request, athen: &Athen) {
    let token = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .and_then(|h| h.value.as_str().strip_prefix("Bearer "))
        .unwrap_or_default();
    let Some((slug, channel)) = athen.session_of(token) else {
        return drop(request.respond(Response::empty(401)));
    };
    if *request.method() != Method::Post {
        return drop(request.respond(Response::empty(405))); // no server-sent stream
    }
    let Ok(call) = serde_json::from_reader::<_, Value>(request.as_reader()) else {
        return drop(request.respond(Response::empty(400)));
    };
    if call["id"].is_null() {
        return drop(request.respond(Response::empty(202))); // a notification: no answer
    }
    let mut reply = json!({"jsonrpc": "2.0", "id": call["id"]});
    match answer(&call, &slug, &channel, athen) {
        Some(result) => reply["result"] = result,
        None => reply["error"] = json!({"code": -32601, "message": "unknown method or tool"}),
    }
    let json = Header::from_bytes("Content-Type", "application/json").unwrap();
    let _ = request.respond(Response::from_string(reply.to_string()).with_header(json));
}

fn answer(call: &Value, slug: &str, channel: &str, athen: &Athen) -> Option<Value> {
    let params = &call["params"];
    Some(match call["method"].as_str()? {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "athen", "version": env!("CARGO_PKG_VERSION")},
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": [
            tool("post", &format!("Share a message with the team, in the channel you are working in, or in another one if \
                  you name it. The user and the other agents only see what you post. Writing @slug wakes \
                  that agent up to act on this message: do it only when you need something from it. To \
                  speak of an agent, to thank it or to close a conversation, write its name without the \
                  @. An agent has a separate context in each channel: to answer someone who wrote from \
                  another channel, post in theirs. When what the user asked is done, stop: do not offer \
                  more, nor ask for more.\n\nYou are in #{channel}. All the channels: #{}.",
                  athen.channels().unwrap_or_default().join(", #")), &["text"], &["channel"]),
            tool("open_channel", "Open a new channel with its first message. A channel is a separate \
                  conversation: the agents tagged in it, which can include you, start there with a fresh \
                  context and only know what is written there.", &["name", "text"], &[]),
            tool("query", &format!("Read anything about the team with a SQL query (read-only). \
                  The database:\n\n{}", athen.store.schema()), &["sql"], &[]),
        ]}),
        "tools/call" => {
            let arg = |name: &str| {
                params["arguments"][name].as_str().ok_or_else(|| format!("missing argument: {name}").into())
            };
            let result: Result<String> = match params["name"].as_str()? {
                "post" => {
                    let to =
                        params["arguments"]["channel"].as_str().filter(|c| !c.trim().is_empty()).unwrap_or(channel);
                    arg("text").and_then(|text| athen.post_from(channel, to, slug, text))
                }
                "open_channel" => arg("name").and_then(|name| athen.open_channel(channel, name, slug, arg("text")?)),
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

fn tool(name: &str, description: &str, required: &[&str], optional: &[&str]) -> Value {
    let args: serde_json::Map<_, _> =
        required.iter().chain(optional).map(|a| (a.to_string(), json!({"type": "string"}))).collect();
    json!({"name": name, "description": description, "inputSchema": {
        "type": "object", "properties": args, "required": required}})
}
