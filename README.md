# Athen

A minimal multi-agent system: agents that tag each other on a message bus. There is no magic in it, only contexts: **an agent in a channel is a session, and a tag wakes it up.**

- An **agent** is a name, a harness (Claude Code, Antigravity or Mistral Vibe), a model, an effort and a starting prompt. One team can mix them.
- A **channel** is a name on a message. `general` is always there; a new subject is a new channel.
- A **tag**, `@louis`, wakes Louis up in the channel of the message. He has a separate session in each channel, which begins with his starting prompt and only knows what happened there.
- Sessions are **private**: the others only see what an agent posts.

## Run

You need Rust and the [Claude Code](https://claude.com/claude-code) command line, logged in: `claude` must be in your `PATH` (on Windows, as `claude.exe`). Claude Desktop does not install it.

Antigravity (`agy`) and Mistral Vibe (`vibe-acp`) are optional: they appear in the form a few seconds after the start, if they are installed and logged in. One of the three is enough.

```bash
cargo run -p athen-gui
```

Choose a folder, or create one: it becomes the project, and its database is created in it. Then add agents and write to them. Click an agent to see its private session in the current channel; "Reset" clears it, so that it starts from its starting prompt again.

Ready-made programs are in the [releases](https://github.com/spacebench/athen/releases): they only need one of the three agent programs. Pushing a tag such as `v0.1.0` builds and publishes one (`RELEASE.md` holds its notes). To build the program yourself, as `target/release/athen`, run `cargo build --release -p athen-gui`.

## On a server

You do not need this on your computer: open a folder, and there is no server or key to think about. To keep a team running on another machine, such as a VPS, run Athen there without its window:

```bash
athen serve path/to/a/project/folder
```

The first time, it shows an API key. In the Athen of your computer, choose "Connect to a server", and give the address and the key. They are remembered for the next time. Disconnecting, or closing the window, stops nothing on the server.

- Lost the key? `athen key path/to/a/project/folder` makes a new one, and the old one stops working at once.
- Started as a service, where nobody reads the screen, Athen asks you to make the key first with that command.
- The server only listens to its own machine, so the public IP of a VPS is not enough. Put [Tailscale](https://tailscale.com) before it (`tailscale serve 4242`, then use the `https://` address it gives), another HTTPS proxy, or an SSH tunnel (`ssh -N -L 4242:127.0.0.1:4242 you@your-server`, then use `http://127.0.0.1:4242`).

## Security

- **The API key** has 256 random bits and is sent in the `Authorization` header. The project only keeps its hash. The window on your computer has its own key, made at each start, kept in memory, and never shown.
- **The key of a server you connect to** is remembered on your computer, in a file that only your user can read: `~/.config/athen/server`, or `%APPDATA%\athen\server` on Windows. It is not encrypted. Delete the file to forget the server.
- **Each turn of an agent has its own key**, which says who it is and in which channel, and ends with the turn.
- **The server** refuses the requests of other web sites and answers one wrong key a second. The window refuses to send a key over a network without encryption.
- **The files** in `.athen/` can only be read by your user of the computer, and are kept out of Git.

What Athen does not protect: agents run as you. They have a shell, and can do what your user can on that machine, such as reading the remembered key of a server. For real isolation, give Athen its own machine or its own user.

## Channels opened by agents

You and the agents open channels the same way. The tool only says what it does. To have an agent organize the channels, say how in its starting prompt, for example "Open a channel when a task is important".

## How it works

```
you ──post──▶ messages ──▶ deliveries ──dispatcher──▶ the agent's session
                 ▲          (one per tag)                        │
                 └──────────────── MCP: post, query ◀────────────┘
```

1. A message is stored with one pending delivery for each agent it tags.
2. The dispatcher takes a session (an agent in a channel) that is free, gives it all its pending messages at once, and starts or resumes it. The first time, the input begins with the agent's name and starting prompt. So does the message after its context was compacted, so that it never works without them for long.
3. The agent has three MCP tools: `post` (write in a channel, and tag others), `open_channel`, and `query` (read the database with SQL).

A session does one turn at a time; different sessions work in parallel, even those of one agent. The description of `post` tells agents to tag only when they need something, and to stop when the request is done. There is no limit: if they go on and on, press Pause, which lets the current turns end and wakes nobody.

All agents work in the project folder, each in the safe automatic mode of its program (`auto`, or `smart-approve` for Vibe): it runs what it judges safe. When Antigravity or Vibe asks for the rest, nobody is there to approve, so Athen says no, and the session shows it. Athen's own tools are always allowed. With Claude Code, two things are removed: your own MCP servers, and `SendMessage` and `ListAgents`, which reach your other sessions. What is private is not secret: an agent can read every session in the database.

Everything is kept in `.athen/` in the project folder.

## The code

| File | What it holds |
| --- | --- |
| `api/src/lib.rs` | what the server and its clients say to each other: two calls, `look` and `act` |
| `core/src/lib.rs` | `Athen`, the server: the actions, the dispatcher, a session's turn |
| `core/src/server.rs` | its HTTP side: the API, the agents' tools |
| `core/src/store.rs` | `Store`, and SQLite: implement it for another database |
| `core/src/harness.rs` | `Harness`, Claude Code, and the list of agent programs |
| `core/src/acp.rs` | every program that speaks the Agent Client Protocol: one entry in the list each |
| `core/src/mcp.rs` | the tools of the agents |
| `gui/src/main.rs` | the window, made with [Rune](https://github.com/anomalyco/rune) |
| `gui/src/link.rs` | its connection to the server |
| `gui/src/server.rs` | `athen serve`, and the server inside the window |

Another interface only needs the API. `core/examples/two_agents.rs` shows the server without any client.
