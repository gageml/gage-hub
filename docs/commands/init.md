---
title: gage init
---

Set up Gage on this computer.

```shell
gage init [--yes] [--new | --days <N>]
```

`gage init` asks where your hub is, which coding agents and projects to copy,
and how far back. It then starts Gage in the background, gives your agents
access to the hub, and copies your sessions.

Run it again at any time to change an answer. Each question starts with the
answer you gave before.

## Options

| Option             | What it does                                              |
| ------------------ | --------------------------------------------------------- |
| `-y`, `--yes`      | Skip the questions and keep the earlier answers           |
| `--new`            | Only copy sessions that change from now on                |
| `-d`, `--days <N>` | Only copy the last N days, and what changes from now on   |
| `-h`, `--help`     | Show help                                                 |

## What it asks

### Where is your hub?

- **Start a hub on this computer.** The hub keeps your sessions and answers
  queries. Choose this for your first computer, or when you use only one.
- **Join a hub on another computer.** This computer sends its sessions to a hub
  that you already run elsewhere. Gage asks for a ticket.

To get a ticket, run this on the hub's computer:

```shell
gage hub invite
```

It shows a line that starts with `gage join`. Paste the whole line when Gage
asks for the ticket. The ticket alone works too. A ticket is good once, and for
ten minutes.

If the hub does not answer, `gage init` says what to do on the hub's computer
and asks for a new ticket. You don't have to start over. See
[Topologies](../topologies) for why two computers may not reach each other.

A computer that already joined a hub is not asked. To use another hub, run
[`gage leave`](join#gage-leave) first.

### Which agents do you want to use with Gage?

Gage lists the coding agents that are installed on this computer or that have
sessions here, with how many sessions each has. Gage copies the sessions of the
agents you choose and gives those agents access to the hub.

Gage works with Claude Code and Codex.

The answer is saved as `connect.sources` in the config.

### Which projects do you want Gage to copy?

- **All projects** copies every project, also the ones you start later.
- **Only the projects I choose** shows the projects that your sessions ran in,
  with how many sessions each has. Gage copies the ones you tick. A project you
  start later is not copied until you add it.

A project takes in the directories below it. If you tick `~/work` and untick
`~/work/scratch`, Gage copies everything under `~/work` except
`~/work/scratch`.

The answer is saved as `connect.include` and `connect.exclude`.

### How far back do you want Gage to copy?

- **Everything**
- **The last 30 days**
- **The last 7 days**
- **Only new sessions**, which is what your agents write from now on

Each choice shows how many sessions it covers. A session from before the cutoff
is copied, whole, once it changes.

A later run can reach further back. A shorter answer does not delete what the
hub already has.

The answer is saved as `connect.since`. `--new` and `--days` answer this
question on the command line.

## What it does

After the questions, `gage init`:

1. **Starts Gage in the background.** On a computer with its own hub, that is
   the hub, which also copies the sessions of that computer. On a computer that
   joined a hub, it is the connector.
2. **Gives the hub to your agents.** Each agent you chose gets the hub as an MCP
   server, as [`gage mcp install`](mcp) does.
3. **Copies your sessions.** Gage shows the progress and says how many sessions
   it copied. A later run copies only what the hub lacks. Press Ctrl+C to stop
   waiting. The copying goes on in the background.
4. **Checks the setup.** These are the checks that [`gage status`](status)
   makes: the hub, the background service, and each agent.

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
computer, with every agent that Gage finds and every session. On a later run it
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

## Changing where the hub is

- **From a hub here to a hub elsewhere.** Run `gage init` and choose to join.
  Gage asks you to confirm, since the hub on this computer stops and the
  computers that joined it have no hub. The sessions it keeps are not deleted.
- **From a hub elsewhere to a hub here.** Run `gage leave`, then `gage init`.

## Keeping Gage running on Linux

On Linux, Gage may stop when you log out. To keep it running, run this once:

```shell
loginctl enable-linger
```

`gage init` tells you when this applies.

On a system that cannot run Gage in the background, `gage init` says so and
changes nothing. See [Manual setup](../manual-setup) to run Gage in a terminal.
