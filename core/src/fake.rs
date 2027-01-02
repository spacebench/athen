//! An agent that costs nothing, for the tests: a real program, that Athen starts and talks to as it does
//! with Claude Code. It does what the message says: `crash`, `linger`..., or a call to one of Athen's tools.
//!
//! The program is this test binary itself, started again for the single test `play`.
use crate::harness::{Claude, Event, Harness, Turn};
use crate::{Agent, Athen, GENERAL, Look, Result, USER, View, new_epoch};
use athen_api::{Choices, Problem, Tokens};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct Fake;

impl Harness for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn check(&self) -> std::result::Result<Choices, Problem> {
        Ok(Choices { models: vec![], efforts: vec![], compaction: false })
    }

    fn command(&self, turn: &Turn) -> Result<Command> {
        let mut cmd = again("fake::play");
        cmd.env("FAKE_URL", turn.url).env("FAKE_KEY", turn.token);
        let turns = std::fs::read_to_string(turn.folder.join(&turn.session.agent.slug)).unwrap_or_default();
        cmd.env("FAKE_TURNS", turns);
        cmd.env("FAKE_SESSION", turn.session.id.as_deref().unwrap_or_default());
        Ok(cmd)
    }

    fn talk(
        &self,
        turn: &Turn,
        stdin: ChildStdin,
        stdout: &mut dyn Read,
        emit: &mut dyn FnMut(Event) -> Result<()>,
    ) -> Result<bool> {
        Claude.talk(turn, stdin, stdout, emit)
    }
}

/// This program, for only one of its tests.
fn again(test: &str) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([test, "--exact", "--nocapture", "--test-threads=1"]);
    cmd
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// The agent. As a normal test, it does nothing.
#[test]
fn play() {
    let (Some(url), Some(key)) = (var("FAKE_URL"), var("FAKE_KEY")) else { return };
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let say = |v: Value| println!("\n{v}"); // the test harness can have begun a line
    let text = |t: &str| say(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": t}]}}));
    let old = var("FAKE_SESSION").filter(|s| !s.is_empty());
    say(json!({"type": "system", "subtype": "init", "session_id": old.clone().unwrap_or_else(new_epoch)}));
    text(if old.is_some() { "resumed" } else { "new" });

    for line in input.lines().filter_map(|l| l.strip_prefix("@louis ").or(l.strip_prefix("@marie "))) {
        match line.split_once(' ').unwrap_or((line, "")) {
            ("crash", why) => {
                eprintln!("{why}");
                std::process::exit(3);
            }
            ("refuse", why) => {
                say(json!({"type": "result", "is_error": true, "result": why}));
                std::process::exit(1);
            }
            ("compact", _) => say(json!({"type": "system", "subtype": "compact_boundary",
                "compact_metadata": {"pre_tokens": 9, "post_tokens": 1}})),
            // A command that goes on in the background, away from its parent.
            ("linger", file) => {
                let mut cmd = again("fake::linger");
                cmd.env("FAKE_FILE", file).stdin(Stdio::null()); // it keeps both outputs open
                #[cfg(unix)]
                std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
                cmd.spawn().unwrap();
                while !Path::new(file).exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            ("sleep", _) => std::thread::sleep(Duration::from_secs(60)),
            ("call", what) => {
                let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": serde_json::from_str::<Value>(what).unwrap()});
                text(&post(&url, &key, &call.to_string()));
            }
            (other, _) => text(other),
        }
    }
    // As Claude Code: the tokens since the session began. Here, each turn has 10, 100 and 1.
    let turns = var("FAKE_TURNS").and_then(|n| n.parse().ok()).unwrap_or(1);
    say(json!({"type": "result", "is_error": false, "result": "ok", "modelUsage": {"fake": {"inputTokens": 4 * turns,
        "cacheCreationInputTokens": 6 * turns, "cacheReadInputTokens": 100 * turns, "outputTokens": turns}}}));
    std::process::exit(0);
}

/// A command that writes all the time, for a minute at most.
#[test]
fn linger() {
    let Some(file) = var("FAKE_FILE") else { return };
    for i in 0..3000 {
        std::fs::write(&file, i.to_string()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn post(url: &str, key: &str, body: &str) -> String {
    let (host, path) = url.trim_start_matches("http://").split_once('/').unwrap();
    let mut stream = std::net::TcpStream::connect(host).unwrap();
    write!(stream, "POST /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer.split_once("\r\n\r\n").unwrap().1.into()
}

fn team() -> (PathBuf, Arc<Athen>) {
    let folder = std::env::temp_dir().join(format!("athen-fake-{}", new_epoch()));
    let a = Athen::open(&folder, 0).unwrap();
    for slug in ["louis", "marie"] {
        let (slug, harness) = (slug.into(), "fake".into());
        a.add_agent(&Agent {
            slug,
            harness,
            compaction: "auto".into(),
            prompt: "Be brief.".into(),
            ..Agent::default()
        })
        .unwrap();
    }
    (folder, a)
}

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "still not: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn rest(a: &Athen) {
    let open = "SELECT count(*) AS n FROM deliveries WHERE status IN ('pending', 'running')";
    until("everyone at rest", || a.store.query(open).unwrap() == "n\n0");
}

fn session(a: &Athen, slug: &str) -> Vec<String> {
    a.session(slug, GENERAL).unwrap().into_iter().map(|e| format!("{}: {}", e.kind, e.text)).collect()
}

fn see(a: &Athen) -> View {
    a.look(&Look { channel: GENERAL.into(), ..Look::default() }, Duration::ZERO).unwrap()
}

/// If the command that writes in this file still runs.
fn lives(file: &Path) -> bool {
    let read = || std::fs::read_to_string(file).unwrap_or_default();
    let before = read();
    std::thread::sleep(Duration::from_millis(400));
    read() != before
}

#[test]
fn agents_wake_each_other_and_keep_their_session() {
    let (_, a) = team();
    let call = json!({"name": "post", "arguments": {"channel": "general", "text": "@marie hello"}});
    let call = call.to_string().replace('@', "\\u0040"); // the user does not tag marie
    a.post(GENERAL, USER, &format!("@louis call {call}")).unwrap();
    until("marie is woken up", || !session(&a, "marie").is_empty());
    rest(&a);
    let messages = a.messages(GENERAL).unwrap();
    assert_eq!((messages[1].sender.as_str(), messages[1].text.as_str()), ("louis", "@marie hello"));
    let marie = session(&a, "marie");
    assert!(marie[0].starts_with("input: You are marie.\n\nBe brief.\n\n[Message 2 in #general from @louis"));
    assert_eq!(marie[1..], ["text: new", "text: hello"]);

    a.post(GENERAL, USER, "@marie compact").unwrap();
    rest(&a);
    a.post(GENERAL, USER, "@marie again").unwrap();
    rest(&a);
    let marie = session(&a, "marie");
    assert!(marie[3].starts_with("input: [Message 3") && marie[4] == "text: resumed", "{marie:?}");
    assert!(marie[6].starts_with("input: Your context was compacted."), "{marie:?}");
    assert_eq!(see(&a).present, ["louis", "marie"]);
    assert!(see(&a).failures.is_empty());
}

#[test]
fn a_failure_is_seen_in_the_channel_and_the_agent_can_be_woken_up_again() {
    let (folder, a) = team();
    a.post(GENERAL, USER, "@louis crash out of memory").unwrap();
    rest(&a);
    a.post(GENERAL, USER, "@louis refuse your credit is used up").unwrap();
    rest(&a);
    // What a dead program leaves behind does not block its session.
    let file = folder.join("left");
    a.post(GENERAL, USER, &format!("@louis linger {}\n@louis crash with a command behind", file.display())).unwrap();
    rest(&a);
    assert!(!lives(&file));
    a.post(GENERAL, USER, "@louis fine").unwrap();
    rest(&a);
    let failures = see(&a).failures;
    assert_eq!(failures.iter().map(|f| f.message).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(failures[0].why.contains("out of memory") && failures[0].agent == "louis" && !failures[0].stopped);
    assert_eq!(failures[1].why, "your credit is used up");
    assert!(session(&a, "louis").last().unwrap() == "text: fine");
}

#[test]
fn stop_ends_a_turn_and_its_commands() {
    let (folder, a) = team();
    let (file, other) = (folder.join("louis"), folder.join("marie"));
    a.post(GENERAL, USER, &format!("@louis linger {}\n@louis sleep", file.display())).unwrap();
    a.post(GENERAL, USER, &format!("@marie linger {}\n@marie sleep", other.display())).unwrap();
    until("both work", || file.exists() && other.exists());
    a.stop("louis", GENERAL).unwrap();
    until("louis stops", || a.working().unwrap() == [("marie".to_string(), GENERAL.to_string())]);
    assert!(!lives(&file) && lives(&other), "only his");
    assert!(a.stop("louis", GENERAL).is_err(), "he no longer works");
    let failure = &see(&a).failures[0];
    assert!(failure.stopped && failure.message == 1 && failure.why.is_empty());

    a.post(GENERAL, USER, "@louis hello").unwrap();
    until("louis answers", || session(&a, "louis").last().unwrap() == "text: hello");
    assert!(session(&a, "louis").contains(&"text: resumed".to_string()));
    a.close();
    assert!(!lives(&other));
}

#[test]
fn closing_ends_every_command_and_an_interrupted_message_comes_back() {
    let (folder, a) = team();
    let (old, new) = (folder.join("old"), folder.join("new"));
    a.post(GENERAL, USER, &format!("@louis linger {}", old.display())).unwrap();
    rest(&a);
    assert!(lives(&old), "a command can outlive its turn");
    a.post(GENERAL, USER, &format!("@marie linger {}\n@marie sleep", new.display())).unwrap();
    until("marie works", || new.exists());
    a.close();
    assert!(!lives(&old) && !lives(&new));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(a.store.recover().unwrap(), 1, "her message waits for the next time");
}

#[test]
fn the_tokens_of_each_turn_are_counted_once() {
    let (folder, a) = team();
    for (turns, text) in [("1", "@louis hello"), ("2", "@louis again"), ("4", "@louis and one that was missed")] {
        std::fs::write(folder.join("louis"), turns).unwrap();
        a.post(GENERAL, USER, text).unwrap();
        rest(&a);
    }
    a.post(GENERAL, USER, "@marie hello").unwrap();
    rest(&a);
    let usage = see(&a).usage;
    let (one, four) = (Tokens { read: 10, cached: 100, written: 1 }, Tokens { read: 40, cached: 400, written: 4 });
    assert_eq!(
        usage.iter().map(|u| (u.agent.as_str(), u.total)).collect::<Vec<_>>(),
        [("louis", four), ("marie", one)]
    );
    assert!(usage.iter().all(|u| u.today == u.total && u.week == u.total));
    std::fs::write(folder.join("louis"), "1").unwrap(); // it counts from the beginning again
    a.post(GENERAL, USER, "@louis hello").unwrap();
    rest(&a);
    assert_eq!(see(&a).usage[0].total.cached, 500);
}

#[test]
fn a_long_channel_comes_in_parts() {
    let (_, a) = team();
    for i in 1..=30 {
        a.post(GENERAL, USER, &format!("message {i}")).unwrap();
    }
    let look = |l: Look| a.look(&l, Duration::ZERO).unwrap();
    let last = look(Look { channel: GENERAL.into(), messages: 10, ..Look::default() });
    assert!(last.older_messages && last.messages.len() == 10 && last.messages[0].id == 21);
    let all = look(Look { channel: GENERAL.into(), messages: 30, ..Look::default() });
    assert!(!all.older_messages && all.messages.len() == 30);
    a.post(GENERAL, USER, "one more").unwrap();
    let (epoch, version) = (last.epoch, last.version);
    let new = look(Look { channel: GENERAL.into(), messages: 10, message: 30, epoch, version, ..Look::default() });
    assert!(!new.older_messages && new.messages.len() == 1);
}
