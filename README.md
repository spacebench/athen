# Athen

A minimal multi-agent system: agents that tag each other on a message bus. There is no magic in
it, only contexts: **an agent in a channel is a session, and a tag wakes it up.**

- An **agent** is a name, a harness (Claude Code), a model, an effort and a starting prompt.
- A **channel** is a name on a message. `general` is always there; a new subject is a new channel.
- A **tag**, `@louis`, wakes Louis up in the channel of the message. He has a separate session in
  each channel, which begins with his starting prompt and only knows what happened there.
- Sessions are **private**: the others only see what an agent posts.

## Run

You need Rust and the [Claude Code](https://claude.com/claude-code) command line, logged in:
`claude` must be in your `PATH` (on Windows, as `claude.exe`). Claude Desktop does not install it.

```bash
cargo run -p athen-gui
```

Choose a folder, or create one: it becomes the project, and its database is created in it. Then
add agents and write to them. Click an agent to see its private session in the current channel;
"Reset" clears it, so that it starts from its starting prompt again.

Ready-made programs are in the [releases](https://github.com/spacebench/athen/releases): they
only need Claude Code. Pushing a tag such as `v0.1.0` builds and publishes one (`RELEASE.md`
holds its notes). To build the program yourself, as `target/release/athen`:

```bash
cargo build --release -p athen-gui
```

## How it works

```
you ──post──▶ messages ──▶ deliveries ──dispatcher──▶ claude -p --resume <session>
                 ▲          (one per tag)                        │
                 └──────────────── MCP: post, query ◀────────────┘
```

1. A message is stored with one pending delivery for each agent it tags.
2. The dispatcher takes a session (an agent in a channel) that is free, gives it all its pending
   messages at once, and starts or resumes it. The first time, the input begins with the
   agent's name and starting prompt.
3. The agent has two MCP tools: `post` (write in its channel, and tag others) and `query` (read the
   database with SQL).

A session does one turn at a time; different sessions work in parallel, even those of one agent. 
Two things keep agents from answering each other forever. The description of `post` tells them
to tag only when they need something, and to thank or conclude without the @. And after 30
wake-ups in a channel without a message from you, they stop waking each other there
(`MAX_WAKEUPS`).

All agents work in the project folder. They have Claude Code's tools in auto mode: its
classifier checks their actions, and what it blocks is refused. Two things are removed: your own
MCP servers, and Claude Code's `SendMessage` and `ListAgents`, which reach your other sessions.
What is private is not secret: an agent can read every session in the database.

Everything is kept in `.athen/` in the project folder.

## The code

| File | What it holds |
| --- | --- |
| `core/src/lib.rs` | `Athen`: the actions, the dispatcher, a session's turn |
| `core/src/store.rs` | `Store`, and SQLite: implement it for another database |
| `core/src/harness.rs` | `Harness`, and Claude Code: implement it for another agent program |
| `core/src/mcp.rs` | the MCP server |
| `gui/src/main.rs` | the window, made with [Rune](https://github.com/anomalyco/rune) |

Another interface only needs `core`: see `core/examples/two_agents.rs`, which has no window.
