# Athen

A minimal multi-agent system: agents that tag each other on a message bus.

- An **agent** is a name, a harness (Claude Code), a model, an effort and a starting prompt.
- The **bus** is a list of messages. Writing `@louis` in a message wakes Louis up: his session
  is resumed with that message.
- Each agent has its own **private session**. The others only see what it posts on the bus.

## Run

You need Rust and [Claude Code](https://claude.com/claude-code), logged in (`claude` must be in
your `PATH`; on Windows, as `claude.exe`).

```bash
cargo run -p athen-gui
```

Choose a folder, or create one: it becomes the project, and its database is created in it. Then
add agents and write to them on the bus. Click an agent to see its private session; "Reset"
clears its context, so that its next message starts from its starting prompt again.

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
2. The dispatcher takes an agent that is free, gives it all its pending messages at once, and
   starts or resumes its session. The first time, the input begins with its name and its
   starting prompt.
3. The agent has two MCP tools: `post` (write on the bus, and tag others) and `query` (read the
   database with SQL).

An agent does one turn at a time; different agents work in parallel. 
Two things keep agents from answering each other forever. The description of `post` tells them
to tag only when they need something, and to thank or conclude without the @. And after 30
wake-ups without a message from you, they stop waking each other (`MAX_WAKEUPS`).

All agents work in the project folder. They have Claude Code's tools in auto mode: its
classifier checks their actions, and what it blocks is refused. Two things are removed: your own
MCP servers, and Claude Code's `SendMessage` and `ListAgents`, which reach your other sessions.
What is private is not secret: an agent can read every session in the database.

Everything is kept in `.athen/` in the project folder.

## The code

| File | What it holds |
| --- | --- |
| `core/src/lib.rs` | `Athen`: the actions, the dispatcher, an agent's turn |
| `core/src/store.rs` | `Store`, and SQLite: implement it for another database |
| `core/src/harness.rs` | `Harness`, and Claude Code: implement it for another agent program |
| `core/src/mcp.rs` | the MCP server |
| `gui/src/main.rs` | the window, made with [Rune](https://github.com/anomalyco/rune) |

Another interface only needs `core`: see `core/examples/two_agents.rs`, which has no window.
