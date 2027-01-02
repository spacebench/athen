//! The connection to a server, in this program or elsewhere: see `athen_api`.
use crate::State;
use athen_api::{Action, Answer, Look, View};
use rune::AppHandle;
use serde::{Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::time::Duration;

pub const REFUSED: &str = "wrong API key";

#[derive(Clone)]
pub struct Link {
    address: String,
    key: String,
}

impl Link {
    pub fn new(address: &str, key: &str) -> Result<Self, String> {
        let address = address.trim().trim_end_matches('/');
        let http = if address.contains("://") { "" } else { "http://" };
        let link = Self { address: format!("{http}{address}"), key: key.trim().into() };
        check(&link.address)?;
        Ok(link)
    }

    /// Remember this server and its key for the next start, in a file that only this user can read.
    pub fn remember(&self) -> Result<(), String> {
        self.write(&saved().ok_or("this computer has no folder for it")?)
    }

    fn write(&self, file: &Path) -> Result<(), String> {
        let text = format!("{}\n{}\n", self.address, self.key);
        athen_core::make_private_folder(file.parent().unwrap_or(file))
            .and_then(|()| athen_core::write_private(file, &text))
            .map_err(|e| e.to_string())
    }

    /// The address and the key of the server used last, if there is one.
    pub fn remembered() -> Option<(String, String)> {
        read(&saved()?)
    }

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

/// The key must not cross a network in clear.
fn check(address: &str) -> Result<(), String> {
    let uri: ureq::http::Uri = address.parse().map_err(|_| "this is not an address")?;
    let host = uri.host().unwrap_or_default().trim_matches(['[', ']']);
    let here = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    match uri.scheme_str() {
        Some("https") => Ok(()),
        Some("http") if here => Ok(()),
        Some("http") => Err("the key would cross the network in clear: use https, or SSH".into()),
        _ => Err("this is not an address".into()),
    }
}

fn post(url: &str, key: &str, body: String) -> Result<String, String> {
    let request = ureq::post(url)
        .config()
        .http_status_as_error(false)
        .max_redirects(0) // the key is for this server only
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .header("Authorization", format!("Bearer {key}"))
        .content_type("application/json");
    let mut answer = request.send(body).map_err(|e| e.to_string())?;
    match answer.status().as_u16() {
        200 => answer.body_mut().with_config().limit(1 << 30).read_to_string().map_err(|e| e.to_string()),
        401 => Err(REFUSED.into()),
        429 => Err("too many wrong keys at once, try again".into()),
        code => Err(format!("the server answers {code}")),
    }
}

/// Where the last server is remembered.
fn saved() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let settings = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))
    };
    Some(settings?.join("athen").join("server"))
}

fn read(file: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(file).ok()?;
    let (address, key) = text.trim_end().split_once('\n')?;
    Some((address.into(), key.into()))
}

#[cfg(test)]
mod tests {
    use super::{Link, read};

    #[test]
    fn a_server_is_remembered() {
        let folder = std::env::temp_dir().join(format!("athen-saved-{}", std::process::id()));
        let file = folder.join("athen").join("server");
        assert_eq!(read(&file), None);
        for key in ["first", "second"] {
            Link::new("https://a.example/", key).unwrap().write(&file).unwrap();
            assert_eq!(read(&file), Some(("https://a.example".into(), key.into())));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_key_never_crosses_a_network_in_clear() {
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
