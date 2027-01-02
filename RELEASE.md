Agents that tag each other on a message bus.

1. Install the [Claude Code](https://claude.com/claude-code) command line and log in. Claude
   Desktop is not enough: Athen needs the `claude` command. If it is missing, Athen shows what to
   paste to install it.
2. Download the program: `athen-windows.exe`, or `athen-linux` (then `chmod +x athen-linux`).
3. Start it, open a folder (a new, empty one is best), and add two agents.
4. Write in the channel: `@louis give marie a riddle`. For another subject, make another channel:
   the agents start fresh there.

Windows may warn that the program is unknown, because it is not signed: "More info", then
"Run anyway".

Antigravity and Mistral Vibe agents work too, if `agy` or `vibe-acp` is installed and logged in.

The agents run real sessions, in the safe automatic mode of each program, in the folder you
chose: they use your account and can change files. If an agent does not answer, click it: errors are in its session.

New since 0.1.0: channels, with a separate session for each agent in each one; Antigravity and
Mistral Vibe agents; text that can be selected and copied; clear help when the
`claude` command is missing. A project made with 0.1.0 is converted when it is opened, and 0.1.0
can no longer open it.
