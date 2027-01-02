# Athen

A minimal multi-agent system: agents that tag each other on a message bus. There is no magic in it, only contexts: **an agent in a channel is a session, and a tag wakes it up.**

- An **agent** is a name, a harness (Claude Code, Antigravity, Mistral Vibe, Codex or Grok), a model, an effort, a compaction and a starting prompt. One team can mix them.
- A **channel** is a name on a message. `general` is always there; a new subject is a new channel.
- A **tag**, `@louis`, wakes Louis up in the channel of the message. He has a separate session in each channel, which begins with his starting prompt and only knows what happened there.
- Sessions are **private**: the others only see what an agent posts.

## Run

You need Rust and the [Claude Code](https://claude.com/claude-code) command line, logged in: `claude` must be in your `PATH` (on Windows, as `claude.exe`). Claude Desktop does not install it.

The others are optional: they appear in the form a few seconds after the start, if they are installed and logged in. One of them is enough.

- **Antigravity** (`agy`) and **Mistral Vibe** (`vibe-acp`).
- **Codex**, with the adapter of the ACP project: `npm install -g @openai/codex @agentclientprotocol/codex-acp`, then `codex login`.
- **Grok** (`grok`), after `grok login`.

Codex and Grok were written from their public code and were never tried with a real account: tell us if they work.

```bash
cargo run -p athen-gui
```

Choose a folder, or create one: it becomes the project, and its database is created in it. Then add agents and write to them.

- On the left are the channels. At the top of a channel are the agents that have a session there: click one to see it. "Stop" ends what it is doing, with the commands it started; "Reset" clears the session, so that it starts from its starting prompt again.
- "Agents", at the bottom left, has the starting prompt and the settings of each agent.
- "Usage" has the tokens that each agent used: today, in the last 7 days, and in total.
- When an agent fails, for example because its login or its credit has ended, it is written in red under the message that woke it up.

Ready-made programs are in the [releases](https://github.com/spacebench/athen/releases): they only need one of the agent programs. Pushing a tag such as `v0.1.0` builds and publishes one (`RELEASE.md` holds its notes). To build the program yourself, as `target/release/athen`, run `cargo build --release -p athen-gui`.

## The server

Athen is a server, and its interface always runs next to it, on the same machine. When you open a folder, the window starts the server and talks to it: there is nothing to configure, and no key to enter.

Another program can use the project too, through the API. "Server", at the bottom left, shows the address and the key for it. They work on this computer, and change each time Athen starts.

The server can also run without the window:

```bash
athen serve path/to/a/project/folder
```

It uses the port 4242, and a key that stays the same: it is shown the first time, and `athen key path/to/a/project/folder` makes a new one, which ends the old one at once. It has no interface yet: only the API.

## Security

- **The API key** has 256 random bits and is sent in the `Authorization` header. The key of the window is made at each start and only kept in memory. For the key of `athen serve`, the project only keeps its hash.
- **Each turn of an agent has its own key**, which says who it is and in which channel, and ends with the turn.
- **The server** refuses the requests of other web sites and answers one wrong key a second. It only listens to its own machine.
- **The files** in `.athen/` can only be read by your user of the computer, and are kept out of Git.

- **A folder that is not empty** is opened only once you said that you trust it: its files can give instructions to the agents, and make their programs run commands. The list of trusted folders is in your settings (`~/.config/athen/trusted.json`, or `%APPDATA%\athen\trusted.json` on Windows), not in the project. `athen serve` does not ask: the command is the answer.

What Athen does not protect: agents run as you. They have a shell, and can do what your user can on that machine. For real isolation, give Athen its own machine or its own user.

## Channels and agents made by agents

You and the agents open channels and add agents the same way. The tools only say what they do. To have an agent organize the work, say so in its starting prompt: a team can start with one agent and one message. An agent that was added does nothing until someone tags it. There is no limit: each agent uses your subscription when it works.

## Heartbeats

A heartbeat is a message that is posted in a channel again and again, for example `0 7 * * *`, "@marie check the new files". You set one with "Heartbeats", at the top of the channel; agents have a tool for it, and can tag themselves. It is then a message like any other: its tags wake agents up.

- When: in the cron notation (minute, hour, day of the month, month, day of the week), in the local time of the machine. The clock is inside Athen, and nothing is installed or changed in the system.
- If Athen is closed or the computer asleep at that time, nothing is posted, not even later.
- If the agent is working, or Athen is paused, the message is posted and waits, as any other.

## Compaction

When a session becomes long, its program summarizes it to make room. By default (`auto`), the program decides when. For an agent of Claude Code, Antigravity or Codex, you can give a number of tokens instead, from 100000. Vibe and Grok only have `auto`.

## How it works

```
you ──post──▶ messages ──▶ deliveries ──dispatcher──▶ the agent's session
                 ▲          (one per tag)                        │
                 └──────────────── MCP: post, query ◀────────────┘
```

1. A message is stored with one pending delivery for each agent it tags.
2. The dispatcher takes a session (an agent in a channel) that is free, gives it all its pending messages at once, and starts or resumes it. The first time, the input begins with the agent's name and starting prompt. So does the message after its context was compacted, so that it never works without them for long.
3. The agent has six MCP tools: `post` (write in a channel, and tag others), `open_channel`, `add_agent`, `heartbeat`, `stop_heartbeat`, and `query` (read the database with SQL).

A session does one turn at a time; different sessions work in parallel, even those of one agent. The description of `post` tells agents to tag only when they need something, and to stop when the request is done. There is no limit: if they go on and on, press "Pause the agents", which lets the current turns end and wakes nobody.

A command that an agent leaves in the background goes on after its turn, and stops when you close Athen. On Linux and Windows, this includes commands that were detached.

All agents work in the project folder, each in the safe automatic mode of its program (`auto`, `smart-approve` for Vibe, "Auto review" for Codex): it runs what it judges safe. When a program other than Claude Code asks for the rest, nobody is there to approve, so Athen says no, and the session shows it. Athen's own tools are always allowed. With Claude Code, two things are removed: your own MCP servers, and `SendMessage` and `ListAgents`, which reach your other sessions. What is private is not secret: an agent can read every session in the database.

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
| `core/src/processes.rs` | starts the agent programs, and stops all that they started |
| `core/src/fake.rs` | an agent that costs nothing, for the tests |
| `gui/src/trust.rs` | the folders that the user trusts |
| `core/src/cron.rs` | the cron notation of the heartbeats |
| `core/src/mcp.rs` | the tools of the agents |
| `gui/src/main.rs` | the window, made with [Rune](https://github.com/anomalyco/rune) |
| `gui/src/link.rs` | its connection to the server |
| `gui/src/server.rs` | `athen serve`, and the server inside the window |

Another interface only needs the API. `core/examples/two_agents.rs` shows the server without any client.
