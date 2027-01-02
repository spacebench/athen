//! The smallest interface: two agents, one message, no window. It uses real Claude sessions.
//! cargo run -p athen-core --example two_agents -- some/empty/folder
use athen_core::{Agent, Athen, GENERAL, USER};
use std::time::Duration;

fn main() -> athen_core::Result<()> {
    let folder = std::env::args().nth(1).ok_or("give a folder")?;
    let athen = Athen::open(folder.as_ref(), 0)?;
    for (slug, prompt) in [("louis", "You like riddles."), ("marie", "You solve riddles.")] {
        athen.add_agent(&Agent {
            slug: slug.into(),
            prompt: prompt.into(),
            harness: "claude".into(),
            model: "sonnet".into(),
            effort: "low".into(),
            compaction: "auto".into(),
        })?;
    }
    athen.post(GENERAL, USER, "@louis give @marie a short riddle. When she answers, tell me if she is right.")?;
    std::thread::sleep(Duration::from_secs(2));
    while !athen.working()?.is_empty() {
        std::thread::sleep(Duration::from_secs(1));
    }
    for m in athen.messages(GENERAL)? {
        println!("@{}: {}\n", m.sender, m.text);
    }
    for slug in ["louis", "marie"] {
        println!("--- session of {slug}");
        for e in athen.session(slug, GENERAL)? {
            println!("[{}] {}", e.kind, e.text);
        }
    }
    Ok(())
}
