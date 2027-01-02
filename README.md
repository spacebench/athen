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

Ready-made programs are in the [releases](https://github.com/spacebench/athen/releases): they only need one of the three agent programs. Pushing a tag such as `v0.1.0` builds and publishes one (`RELEASE.md` holds its notes). To build the program yourself, as `target/release/athen`, run `cargo build --release -p athen-gui`, after `./web.sh` if you want the web page in it.

## On a server

Athen is a server and its clients. When you open a folder in the window, the server is in the same program and ends with it. On another machine, run the server alone:

```bash
athen serve path/to/a/project/folder
```

The first time, it shows a password, which your browser asks for once. If you lose it, `athen password path/to/a/project/folder` makes a new one. Started as a service, where nobody reads the screen, it asks you to make the password first with that command.

It only listens on its own machine, port 4242. To reach it from your computer, bring that port to you with SSH, then open http://127.0.0.1:4242 in a browser:

```bash
ssh -N -L 4242:127.0.0.1:4242 you@your-server
```

The web page is the same interface as the window. Closing it stops nothing. To do without SSH, put an HTTPS proxy before the server, which must keep the `Host` header.

## Security

What Athen does:

- **The user's password** has 256 random bits. It is shown once; the project only keeps its hash. `athen password` replaces it at once, even while the server runs.
- **Each turn of an agent has its own key**, which says who it is and in which channel, and ends with the turn. An agent cannot write as another one, nor use the API of the user.
- **The server** only listens on its own machine, refuses the requests of other web sites, and answers one wrong key a second. The window refuses to send the password over a network without encryption.
- **The web page** can only run its own code and talk to its own server. The browser keeps the password until "Disconnect".
- **The files** of a project, in `.athen/`, can only be read by your user of the computer, and are kept out of Git. Agents can read the database of the project, and no other, with `query`.

What it does not do:

- **Agents run as you.** They have a shell, and can do what your user can on that machine: read your files, and even change the database or the password of a project. The safe mode of each program judges each action, which is not a wall. For real isolation, give Athen its own machine, or its own user.
- **The password gives every right** in the project: there is no "read only".
- **What agents read can be a trap**: an email or a web page can hold instructions written for them.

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
| `core/src/server.rs` | its HTTP side: the API, the agents' tools, the web page |
| `core/src/store.rs` | `Store`, and SQLite: implement it for another database |
| `core/src/harness.rs` | `Harness`, Claude Code, and the list of agent programs |
| `core/src/acp.rs` | every program that speaks the Agent Client Protocol: one entry in the list each |
| `core/src/mcp.rs` | the tools of the agents |
| `gui/src/main.rs` | the window and the web page, made with [Rune](https://github.com/anomalyco/rune) |
| `gui/src/link.rs` | their connection to the server |
| `gui/src/server.rs` | `athen serve`, and the server inside the window |
| `web.sh` | makes the web page from the same code |

Another interface only needs the API. `core/examples/two_agents.rs` shows the server without any client.
