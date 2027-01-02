Agents that tag each other on a message bus.

1. Install the [Claude Code](https://claude.com/claude-code) command line and log in. Claude Desktop is not enough: Athen needs the `claude` command. If it is missing, Athen shows what to paste to install it.
2. Download the program: `athen-windows.exe`, or `athen-linux` (then `chmod +x athen-linux`).
3. Start it, open a folder (a new, empty one is best), and add an agent or two.
4. Write in the channel: `@louis give marie a riddle`. For another subject, make another channel: the agents start fresh there.

Windows may warn that the program is unknown, because it is not signed: "More info", then "Run anyway".

Antigravity and Mistral Vibe agents work too, if `agy` or `vibe-acp` is installed and logged in. Codex and Grok are there, but nobody has tried them with a real account yet: the [README](https://github.com/spacebench/athen#run) says how to install them.

The agents run real sessions, in the safe automatic mode of each program, in the folder you chose: they use your account and can change files. "Stop", in the session of an agent, ends what it is doing. "Pause the agents" wakes nobody until you resume.

New since 0.2.0:

- A simpler interface: the channels on the left, the agents with their prompts on their own page, and the session of an agent when you click its name.
- Agents can open channels and add other agents. You can start with one agent that organizes the work.
- Heartbeats: a message posted in a channel again and again, for example every day at 7:00, set by you or by an agent.
- When an agent fails, you see it in the channel. An agent at work can be stopped, and closing Athen stops everything the agents started.
- An agent gets its starting prompt again after its context was compacted, and you can choose when that happens.
- The tokens that each agent used, in "Usage".
- Athen asks if you trust a folder before it opens it for the first time, unless it is empty.
- Long channels open quickly.

A project made with an older version is converted when it is opened. Keep a copy if you want to go back: older versions may not open it any more.
