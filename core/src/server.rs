//! The HTTP server, on this machine only: the tools of the agents (`/mcp`), the API of the clients
//! (`/api/look` and `/api/act`, see `athen_api`), and the web page.
//!
//! To use it from elsewhere, bring its port to your computer with SSH, or put an HTTPS proxy before it.
use crate::{Athen, mcp};
use athen_api::{Action, Answer, Look};
use serde::de::DeserializeOwned;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server};

/// A file of the web page: its path, its type, and its content compressed with gzip.
pub type File = (&'static str, &'static str, &'static [u8]);

/// How long a client waits for something new before it asks again.
const WAIT: Duration = Duration::from_secs(25);
/// More than any message needs.
const MAX_BODY: u64 = 10_000_000;

pub(crate) fn serve(server: Server, athen: Arc<Athen>, page: &'static [File]) {
    for request in server.incoming_requests() {
        let athen = athen.clone();
        std::thread::spawn(move || handle(request, &athen, page));
    }
}

fn handle(mut request: Request, athen: &Athen, page: &'static [File]) {
    // The page names its big files with their version: the browser can keep them.
    let cache = if request.url().contains("?v=") { "max-age=31536000, immutable" } else { "no-cache" };
    let path = request.url().split(['?', '#']).next().unwrap_or_default().to_string();
    match path.as_str() {
        "/mcp" => mcp::handle(request, athen),
        "/api/look" | "/api/act" => {
            if *request.method() != Method::Post {
                return end(request, 405);
            }
            if !athen.is_user(&bearer(&request)) {
                return end(request, 401);
            }
            let json = if path == "/api/look" {
                let Some(look) = body::<Look>(&mut request) else { return end(request, 400) };
                match athen.look(&look, WAIT) {
                    Ok(view) => serde_json::to_string(&view),
                    Err(_) => return end(request, 500),
                }
            } else {
                let Some(action) = body::<Action>(&mut request) else { return end(request, 400) };
                let answer: Answer = athen.act(action).map_err(|e| e.to_string());
                serde_json::to_string(&answer)
            };
            let json = Response::from_string(json.unwrap_or_default());
            let _ = request.respond(json.with_header(header("Content-Type", "application/json")));
        }
        _ => {
            let name = if path == "/" { "index.html" } else { path.trim_start_matches('/') };
            let Some((_, kind, content)) = page.iter().find(|(p, ..)| *p == name) else { return end(request, 404) };
            let _ = request.respond(
                Response::from_data(*content)
                    .with_header(header("Content-Type", kind))
                    .with_header(header("Content-Encoding", "gzip"))
                    .with_header(header("Cache-Control", cache))
                    .with_header(header("X-Frame-Options", "DENY")),
            );
        }
    }
}

pub(crate) fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).unwrap()
}

pub(crate) fn end(request: Request, code: u16) {
    let _ = request.respond(Response::empty(code));
}

/// The secret that says who is asking.
pub(crate) fn bearer(request: &Request) -> String {
    let value = request.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.as_str());
    value.and_then(|v| v.strip_prefix("Bearer ")).unwrap_or_default().into()
}

pub(crate) fn body<T: DeserializeOwned>(request: &mut Request) -> Option<T> {
    serde_json::from_reader(request.as_reader().take(MAX_BODY)).ok()
}
