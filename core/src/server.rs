//! The HTTP server, on this machine only: the tools of the agents (`/mcp`), the API of the clients
//! (`/api/look` and `/api/act`, see `athen_api`), and the web page.
//!
//! It has no encryption of its own, so it never listens to the network. To use it from elsewhere, bring its
//! port to your computer with SSH, or put an HTTPS proxy before it.
use crate::{Athen, mcp};
use athen_api::{Action, Answer, Look};
use serde::de::DeserializeOwned;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, ResponseBox, Server};

/// A file of the web page: its path, its type, and its content compressed with gzip.
pub type File = (&'static str, &'static str, &'static [u8]);

/// How long a client waits for something new before it asks again.
const WAIT: Duration = Duration::from_secs(25);
/// More than any message needs.
const MAX_BODY: u64 = 10_000_000;

/// What the page can do: run its own code and talk to this server, nothing else.
const PAGE_RULES: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self'; \
    font-src 'self'; img-src 'self' blob: data:; style-src 'unsafe-inline'; worker-src 'self' blob:; \
    base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

pub(crate) fn serve(server: Server, athen: Arc<Athen>, page: &'static [File]) {
    for mut request in server.incoming_requests() {
        let athen = athen.clone();
        std::thread::spawn(move || {
            let mut answer = answer(&mut request, &athen, page);
            for (name, value) in [
                ("X-Content-Type-Options", "nosniff"),
                ("Referrer-Policy", "no-referrer"),
                ("Cross-Origin-Resource-Policy", "same-origin"),
                ("Cross-Origin-Opener-Policy", "same-origin"),
                ("X-Frame-Options", "DENY"),
                ("Content-Security-Policy", PAGE_RULES),
            ] {
                answer.add_header(header(name, value));
            }
            let _ = request.respond(answer);
        });
    }
}

fn answer(request: &mut Request, athen: &Athen, page: &'static [File]) -> ResponseBox {
    // The page names its big files with their version: the browser can keep them.
    let cache = if request.url().contains("?v=") { "max-age=31536000, immutable" } else { "no-cache" };
    let path = request.url().split(['?', '#']).next().unwrap_or_default().to_string();
    if !matches!(path.as_str(), "/mcp" | "/api/look" | "/api/act") {
        let name = if path == "/" { "index.html" } else { path.trim_start_matches('/') };
        let Some((_, kind, content)) = page.iter().find(|(p, ..)| *p == name) else { return code(404) };
        return Response::from_data(*content)
            .with_header(header("Content-Type", kind))
            .with_header(header("Content-Encoding", "gzip"))
            .with_header(header("Cache-Control", cache))
            .boxed();
    }

    // Another site, open in the same browser, has no business here.
    if let Some(origin) = value(request, "Origin") {
        let site = origin.split_once("://").map(|(_, host)| host.to_string());
        if site.is_none() || site != value(request, "Host") {
            return code(403);
        }
    }
    if *request.method() != Method::Post {
        return code(405);
    }
    let key = value(request, "Authorization").and_then(|v| v.strip_prefix("Bearer ").map(String::from));
    let Some(key) = key else { return code(401) };
    if path == "/mcp" {
        let Some((agent, channel)) = athen.keys.turn(&key) else { return wrong_key(athen) };
        return mcp::answer(request, athen, &agent, &channel);
    }
    if !athen.keys.is_user(&key) {
        return wrong_key(athen);
    }
    if !value(request, "Content-Type").is_some_and(|t| t.starts_with("application/json")) {
        return code(415);
    }
    if path == "/api/look" {
        let Some(look) = body::<Look>(request) else { return code(400) };
        athen.look(&look, WAIT).map_or_else(|_| code(500), |view| json(&view))
    } else {
        let Some(action) = body::<Action>(request) else { return code(400) };
        json(&Answer::from(athen.act(action).map_err(|e| e.to_string())))
    }
}

/// One wrong key a second for everyone, whatever the number of connections; the right one never waits.
fn wrong_key(athen: &Athen) -> ResponseBox {
    let Ok(_turn) = athen.keys.wrong.try_lock() else { return code(429) };
    std::thread::sleep(Duration::from_secs(1));
    code(401)
}

fn value(request: &Request, name: &'static str) -> Option<String> {
    request.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.to_string())
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).unwrap()
}

pub(crate) fn code(code: u16) -> ResponseBox {
    Response::empty(code).boxed()
}

pub(crate) fn json(value: &impl serde::Serialize) -> ResponseBox {
    Response::from_string(serde_json::to_string(value).unwrap_or_default())
        .with_header(header("Content-Type", "application/json"))
        .with_header(header("Cache-Control", "no-store"))
        .boxed()
}

pub(crate) fn body<T: DeserializeOwned>(request: &mut Request) -> Option<T> {
    serde_json::from_reader(request.as_reader().take(MAX_BODY)).ok()
}
