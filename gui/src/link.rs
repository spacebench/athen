//! The connection of the window to the server that is in this program: see `athen_api`.
use crate::State;
use athen_api::{Action, Answer, Look, View};
use rune::AppHandle;
use serde::{Serialize, de::DeserializeOwned};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::time::Duration;

#[derive(Clone)]
pub struct Link {
    pub address: String,
    pub key: String,
}

impl Link {
    fn call<Q: Serialize, A: DeserializeOwned>(&self, path: &str, question: &Q) -> Result<A, String> {
        let question = serde_json::to_string(question).map_err(|e| e.to_string())?;
        let answer = post(&format!("{}/api/{path}", self.address), &self.key, question)?;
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
        std::thread::spawn(move || {
            let answer = link.call("act", &action).unwrap_or_else(Err);
            handle.update(move |s, _| then(s, answer));
        });
    }

    /// Keep the window up to date with what `look` is about, until `turn` changes: each call
    /// takes the next turn, which ends the previous one.
    pub fn follow(&self, handle: &AppHandle<State>, turn: &Arc<AtomicU64>, mut look: Look) {
        let (link, handle, turn) = (self.clone(), handle.clone(), turn.clone());
        let mine = turn.fetch_add(1, SeqCst) + 1;
        std::thread::spawn(move || {
            while turn.load(SeqCst) == mine {
                match link.call::<_, View>("look", &look) {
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
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
            }
        });
    }
}

fn post(url: &str, key: &str, body: String) -> Result<String, String> {
    let request = ureq::post(url)
        .config()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .header("Authorization", format!("Bearer {key}"))
        .content_type("application/json");
    let mut answer = request.send(body).map_err(|e| e.to_string())?;
    match answer.status().as_u16() {
        200 => answer.body_mut().with_config().limit(1 << 30).read_to_string().map_err(|e| e.to_string()),
        code => Err(format!("the server answers {code}")),
    }
}
