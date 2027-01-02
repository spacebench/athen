//! The connection to a server, the same on a computer and in a browser: see `athen_api`.
use crate::State;
use athen_api::{Action, Answer, Look, View};
use rune::AppHandle;
use serde::{Serialize, de::DeserializeOwned};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

#[derive(Clone)]
pub struct Link {
    address: String,
    password: String,
}

impl Link {
    /// To the server at this address; in a browser, it is empty: the server is the one that gave the page.
    pub fn new(address: &str, password: &str) -> Result<Self, String> {
        let address = address.trim().trim_end_matches('/');
        let http = if address.is_empty() || address.contains("://") { "" } else { "http://" };
        let link = Self { address: format!("{http}{address}"), password: password.trim().into() };
        platform::check(&link.address)?;
        Ok(link)
    }

    /// Once it works, a browser keeps the password, so that it is asked once; the window does not.
    pub fn keep(&self) {
        #[cfg(target_arch = "wasm32")]
        platform::keep(&self.password);
    }

    pub fn forget(&self) {
        #[cfg(target_arch = "wasm32")]
        platform::forget();
    }

    async fn call<Q: Serialize, A: DeserializeOwned>(&self, path: &str, question: &Q) -> Result<A, String> {
        let question = serde_json::to_string(question).map_err(|e| e.to_string())?;
        let answer = platform::post(&format!("{}/api/{path}", self.address), &self.password, question).await?;
        serde_json::from_str(&answer).map_err(|_| "this server and this window are not the same version".into())
    }

    /// Ask for something, and do `then` with the answer.
    pub fn act(
        &self,
        handle: &AppHandle<State>,
        action: Action,
        then: impl FnOnce(&mut State, Answer) + Send + 'static,
    ) {
        let (link, handle) = (self.clone(), handle.clone());
        platform::spawn(async move {
            let answer = link.call("act", &action).await.unwrap_or_else(Err);
            handle.update(move |s, _| then(s, answer));
        });
    }

    /// Keep the window up to date with what `look` is about, until `turn` changes: each call
    /// takes the next turn, which ends the previous one.
    pub fn follow(&self, handle: &AppHandle<State>, turn: &Arc<AtomicU64>, mut look: Look) {
        let (link, handle, turn) = (self.clone(), handle.clone(), turn.clone());
        let mine = turn.fetch_add(1, SeqCst) + 1;
        platform::spawn(async move {
            while turn.load(SeqCst) == mine {
                match link.call::<_, View>("look", &look).await {
                    Ok(view) => {
                        let whole = view.epoch != look.epoch;
                        let news = whole || view.version != look.version;
                        let last = |new: Option<i64>, old| new.unwrap_or(if whole { 0 } else { old });
                        look.message = last(view.messages.last().map(|m| m.id), look.message);
                        look.entry = last(view.entries.last().map(|e| e.id), look.entry);
                        (look.epoch, look.version) = (view.epoch.clone(), view.version);
                        let (channel, agent, turn) = (look.channel.clone(), look.agent.clone(), turn.clone());
                        handle.update_if(move |s, _| {
                            let current = turn.load(SeqCst) == mine;
                            if current {
                                s.show(channel, agent, view, whole);
                            }
                            current && news
                        });
                    }
                    Err(e) => {
                        let turn = turn.clone();
                        handle.update_if(move |s, _| turn.load(SeqCst) == mine && s.lose(e));
                        platform::wait(2000).await;
                    }
                }
            }
        });
    }
}

pub const REFUSED: &str = "wrong password";
const TOO_MANY: &str = "too many wrong passwords at once, try again";

#[cfg(not(target_arch = "wasm32"))]
mod platform {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    /// Nothing here ever waits for another task: each future has its thread, and ends at once.
    pub fn spawn(task: impl Future<Output = ()> + Send + 'static) {
        std::thread::spawn(move || {
            let mut task = Box::pin(task);
            while let Poll::Pending = task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {}
        });
    }

    /// The password must not cross a network in clear.
    pub fn check(address: &str) -> Result<(), String> {
        let uri: ureq::http::Uri = address.parse().map_err(|_| "this is not an address")?;
        let host = uri.host().unwrap_or_default().trim_matches(['[', ']']);
        let here = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
        match uri.scheme_str() {
            Some("https") => Ok(()),
            Some("http") if here => Ok(()),
            Some("http") => Err("the password would cross the network in clear: use https, or SSH".into()),
            _ => Err("this is not an address".into()),
        }
    }

    pub async fn wait(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    pub async fn post(url: &str, password: &str, body: String) -> Result<String, String> {
        let request = ureq::post(url)
            .config()
            .http_status_as_error(false)
            .max_redirects(0) // the password is for this server only
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .header("Authorization", format!("Bearer {password}"))
            .content_type("application/json");
        let mut answer = request.send(body).map_err(|e| e.to_string())?;
        match answer.status().as_u16() {
            200 => answer.body_mut().with_config().limit(1 << 30).read_to_string().map_err(|e| e.to_string()),
            401 => Err(super::REFUSED.into()),
            429 => Err(super::TOO_MANY.into()),
            code => Err(format!("the server answers {code}")),
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod platform {
    use std::future::Future;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(inline_js = r#"
        export async function post(url, password, body) {
            const headers = { "Authorization": "Bearer " + password, "Content-Type": "application/json" };
            const answer = await fetch(url.replace(/^\//, ""), { method: "POST", headers, body, redirect: "error", credentials: "omit" });
            if (!answer.ok) throw answer.status;
            return await answer.text();
        }
        export const wait = (ms) => new Promise((done) => setTimeout(done, ms));
        export const kept = () => localStorage.getItem("athen") ?? "";
        export const keep = (password) => localStorage.setItem("athen", password);
        export const forget = () => localStorage.removeItem("athen");
    "#)]
    extern "C" {
        #[wasm_bindgen(catch, js_name = post)]
        async fn js_post(url: &str, password: &str, body: &str) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(js_name = wait)]
        async fn js_wait(ms: f64) -> JsValue;
        pub fn kept() -> String;
        pub fn keep(password: &str);
        pub fn forget();
    }

    pub fn spawn(task: impl Future<Output = ()> + 'static) {
        wasm_bindgen_futures::spawn_local(task);
    }

    pub fn check(_: &str) -> Result<(), String> {
        Ok(())
    }

    pub async fn wait(ms: u64) {
        js_wait(ms as f64).await;
    }

    pub async fn post(url: &str, password: &str, body: String) -> Result<String, String> {
        match js_post(url, password, &body).await {
            Ok(text) => Ok(text.as_string().unwrap_or_default()),
            Err(e) if e.as_f64() == Some(401.0) => Err(super::REFUSED.into()),
            Err(e) if e.as_f64() == Some(429.0) => Err(super::TOO_MANY.into()),
            Err(e) if e.as_f64().is_some() => Err(format!("the server answers {}", e.as_f64().unwrap())),
            Err(_) => Err("the server does not answer".into()),
        }
    }
}

/// The password that the browser kept.
#[cfg(target_arch = "wasm32")]
pub use platform::kept;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::Link;

    #[test]
    fn the_password_never_crosses_a_network_in_clear() {
        for good in
            ["http://127.0.0.1:4242/", "127.0.0.1:4242", "localhost:1", "http://[::1]:4242", "https://a.example"]
        {
            assert!(Link::new(good, "x").is_ok(), "{good}");
        }
        for bad in [
            "http://a.example",
            "a.example",
            "http://10.0.0.1",
            "http://127.0.0.1@a.example",
            "http://localhost.a.example",
            "ftp://127.0.0.1",
            "",
        ] {
            assert!(Link::new(bad, "x").is_err(), "{bad}");
        }
    }
}
