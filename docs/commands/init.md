---
title: gage init
---

Set up Gage on this computer.

```shell
gage init [--yes] [--ticket <TICKET>]
```

`gage init` asks where your hub is and which coding agents to use. It then gives
those agents access to the hub, copies your sessions, and leaves Gage running in
the background.

Run it again at any time to change an answer. Each question starts with the
answer you gave before.

## Options

| Option              | What it does                                                               |
| ------------------- | -------------------------------------------------------------------------- |
| `-y`, `--yes`       | Skip the questions and keep the earlier answers                            |
| `--ticket <TICKET>` | Join the hub of this ticket, from `gage hub invite` on the hub's computer  |
| `-h`, `--help`      | Show help                                                                  |

## What it asks

### How do you want to set up Gage?

- **On this computer** starts a hub here. The hub keeps your sessions and
  answers queries. Choose this for your first computer, or when you use only
  one.
- **Join a hub on another computer** connects this computer to a hub that you
  already run elsewhere. Gage asks for a ticket.

To get a ticket, run this on the hub's computer:

```shell
gage hub invite
```

Paste the ticket when Gage asks for it. A ticket is good once, and for ten
minutes.

When this computer already joined a hub, press Enter at the ticket question to
keep that hub.

### Which agents do you want to use with Gage?

Gage lists the coding agents that are installed on this computer or that have
sessions here, with how many sessions each has. Gage copies the sessions of the
agents you choose and gives those agents access to the hub.

Gage works with Claude Code, Codex, Grok Build, Gemini CLI, Cursor, Copilot,
OpenCode, Pi, and Antigravity.

## What it does

After the questions, `gage init`:

1. **Starts or joins the hub.** A hub on this computer is started in the
   background. A hub on another computer is joined with the ticket.
2. **Gives the hub to your agents.** Each agent you chose gets the hub as an MCP
   server, as `gage mcp install` does.
3. **Copies your sessions.** Gage shows the progress and says how many sessions
   it copied. A later run copies only what the hub lacks.
4. **Keeps Gage running.** New sessions are copied as they are written, with no
   terminal left open.
5. **Checks the setup.** These are the checks that `gage status` makes: the hub,
   the background service, and each agent.

When all is well, it ends with:

```text
Gage is running without issues
```

Start a new session in your agent and ask it something:

```text
What was I last working on? Is there anything left to do?
```

When a check fails, `gage init` says what is wrong and ends with an error. Run
`gage status` for the details.

## Without the questions

`--yes` runs the setup with no questions. On a first run that is a hub on this
computer, with every agent that Gage finds. On a later run it keeps your earlier
answers.

```shell
gage init --yes
```

With a ticket, it joins the hub on another computer:

```shell
gage init --yes --ticket <ticket>
```

`gage init` needs `--yes` when it is not run in a terminal, as in a script.

## Changing where the hub is

A later run can move this computer to another hub. Gage asks you to confirm
first, since each move ends something:

- **From a hub here to a hub elsewhere.** The hub on this computer stops, and
  the computers that joined it have no hub.
- **From a hub elsewhere to a hub here.** This computer leaves the hub that it
  joined.

With `--yes`, these are not asked.

## Keeping Gage running on Linux

On Linux, Gage may stop when you log out. To keep it running, run this once:

```shell
loginctl enable-linger
```

`gage init` tells you when this applies.

On a system that cannot run Gage in the background, `gage init` says so. Run
`gage connector start --foreground` in a terminal to copy new sessions.
