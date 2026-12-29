---
title: gage init
---

Set up Gage on this computer, or change how it is set up.

```shell
gage init [--yes] [--new | --days <N>]
```

On a new computer, `gage init` asks how to set Gage up and which sessions to
copy. It then starts Gage in the background, gives your agents access to the
hub, and copies your sessions.

On a computer that is already set up, it shows what the computer is and how it
copies sessions, and asks what you want to do.

## Options

| Option             | What it does                                              |
| ------------------ | --------------------------------------------------------- |
| `-y`, `--yes`      | Skip the questions and keep the earlier answers           |
| `--new`            | Only copy sessions that change from now on                |
| `-d`, `--days <N>` | Only copy the last N days, and what changes from now on   |
| `-h`, `--help`     | Show help                                                 |

## On a new computer

`gage init` says what Gage does and asks whether to continue. Then it asks:

### How do you want to set up Gage?

- **On this computer** starts a hub here. The hub keeps your sessions and
  answers queries. Choose this if you're new to Gage, or use only one computer.
- **Join a hub on another computer** has this computer send its sessions to a
  hub that you already run elsewhere. Gage asks for a ticket.

To get a ticket, run this on the hub computer:

```shell
gage hub invite
```

Copy the ticket that it shows and paste it when `gage init` asks. A ticket is
good once, and for ten minutes.

If the hub does not answer, `gage init` says what to do on the hub computer and
asks for a new ticket. You don't have to start over. See
[Topologies](../topologies) for why two computers may not reach each other.

It then asks the three questions under
[Settings](#settings).

## On a computer that is set up

`gage init` first says what the computer is and how it copies sessions:

```text
●  This computer is connected to hub d70a4108da (ada@desktop)
│
●  Settings
│
│  Sources    Claude Code, Codex
│  Projects   All
│  History    Everything
│  Tray       On
│
◆  What do you want to do?
│  ● Change settings
│  ○ Leave this hub
│  ○ Exit this command without making changes
```

A computer that runs a hub says "This computer is running as hub …". The name
in brackets is the site name of the hub's computer.

- **Change settings** asks the three questions below, each
  starting on the current setting.
- **Leave this hub**, on a computer that joined one, asks you to confirm. Gage
  then stops copying, removes the hub from your agents, and tells the hub. The
  sessions already sent stay on the hub.
- **Join a hub on another computer**, on a computer that runs a hub, asks you
  to confirm, since the hub here stops and the computers that joined it lose
  it. It then asks for a ticket. The settings are kept, and the
  session data on this computer is not deleted.
- **Exit this command without making changes** ends the command.

## Settings

### Which sources do you want Gage to copy?

Gage lists the coding agents that are installed on this computer or that have
sessions here, with how many sessions each has. Gage copies the sessions of the
ones you select and gives those agents access to the hub.

Gage works with Claude Code, Codex, Grok Build, Gemini CLI, Cursor CLI, Copilot
CLI, OpenCode, Pi, and Antigravity.

The answer is saved as `connect.sources` in the config.

### Which projects do you want Gage to copy?

- **All projects** copies every project, also the ones you start later.
- **Selected projects** shows the directories that your sessions ran in, with
  how many sessions each has, the largest first. Gage copies the ones you
  select. A project you start later is not copied until you add it.

A project is one directory. Selecting `~/work` copies the sessions that ran in
`~/work`, and not those that ran in `~/work/app`, which is its own row.

In the list, Space selects or clears a row, and the first row selects or clears
all of them.

The answer is saved as `connect.projects`.

### How far back do you want Gage to copy?

- **Everything**
- **The last 30 days**
- **The last 7 days**
- **Only new sessions**, which is what your agents write from now on

Each choice shows how many sessions it covers. A session from before the cutoff
is copied, whole, once it changes. On a computer that has a cutoff, the first
choice is the current setting.

A later run can reach further back. A shorter answer does not delete what the
hub already has.

The answer is saved as `connect.since`. `--new` and `--days` answer this
question on the command line.

### Add Gage to your system tray?

The tray is an icon that shows how Gage stands, with a menu to stop and start
it. See [Tray](../topics/tray). Gage runs in the background either way.

This question is left out on a desktop that has no place for the icon.

## What it does

After the questions, `gage init`:

1. **Starts Gage in the background.** On a computer with its own hub, that is
   the hub, which also copies the sessions of that computer. On a computer that
   joined a hub, it is the connector. Gage that already runs is restarted when
   a setting changed.
2. **Gives the hub to your agents.** Each agent you selected gets the hub as an
   MCP server, as [`gage mcp install`](mcp) does.
3. **Copies your sessions.** Gage shows the progress. A later run copies only
   what the hub lacks. Press Ctrl+C to stop waiting. The copying goes on in the
   background.
4. **Checks the setup.** These are the checks that [`gage status`](status)
   makes: the hub, the background service, and each agent.

It ends with what it did:

```text
◇  Changes
│
│  Started the hub on this computer
│  Added Gage to Claude Code, Codex
│  Copied 2566 sessions
│
└  Gage is running without issues
```

Only what changed is listed. When nothing did, it says "No changes".

Start a new session in your agent and ask it something:

```text
What was I last working on? Is there anything left to do?
```

When something went wrong, a Problems block lists it and `gage init` ends with
an error. Run `gage status` for the details.

## Without the questions

`--yes` runs the setup with no questions. On a first run that is a hub on this
computer, with every source that Gage finds and every session. On a later run it
keeps your earlier answers.

```shell
gage init --yes
```

To copy less on a first run:

```shell
gage init --yes --days 30
```

To join a hub from a script, run [`gage join`](join) with the ticket first.
`gage init` then sets up the rest for that hub:

```shell
gage join <ticket>
gage init --yes
```

`gage init` needs `--yes` when it is not run in a terminal.

## Keeping Gage running on Linux

On Linux, Gage may stop when you log out. To keep it running, run this once:

```shell
loginctl enable-linger
```

`gage init` tells you when this applies.

On a system that cannot run Gage in the background, `gage init` says so and
changes nothing. See [Manual setup](../manual-setup) to run Gage in a terminal.
