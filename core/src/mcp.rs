//! The MCP server: two tools, `query` and `post`, over HTTP on this machine only. Each session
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
            tool("post", "Share a message with the team, in the channel you are working in. The user \
                  and the other agents only see what you post. Writing @slug wakes that agent up to act on this message: do it only when \
                  you need something from it. To speak of an agent, to thank it or to close a \
                  conversation, write its name without the @. When what the user asked is done, stop: \
                  do not offer more, nor ask for more.", "text"),
            tool("query", &format!("Read anything about the team with a SQL query (read-only). \
                  The database:\n\n{}", athen.store.schema()), "sql"),
        ]}),
        "tools/call" => {
            let arg = |name: &str| {
                params["arguments"][name].as_str().ok_or_else(|| format!("missing argument: {name}").into())
            };
            let result: Result<String> = match params["name"].as_str()? {
                "post" => arg("text").and_then(|text| athen.post(channel, slug, text)),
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

fn tool(name: &str, description: &str, arg: &str) -> Value {
    json!({"name": name, "description": description, "inputSchema": {
        "type": "object", "properties": {arg: {"type": "string"}}, "required": [arg]}})
}
