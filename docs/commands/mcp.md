---
title: gage mcp
---

Give your coding agents the hub as an MCP server.

Once an agent has the hub, it can search your sessions. It gets one tool,
`query`, which runs SQL over them.

Gage MCP works with Claude Code and Codex.

## `gage mcp install`

Add the hub to your agents.

```shell
gage mcp install [OPTIONS] [AGENT]...
```

Run it with no arguments to pick from the agents you have installed:

```shell
gage mcp install
```

Or name the agent:

```shell
gage mcp install claude
```

The agent gets the hub for every project. If it already has a server named
`gage`, this replaces it.

Start a new session in your agent and ask it something:

```text
Use Gage to find what I left unfinished in this project.
```

The hub has to be running. See [`gage hub start`](hub).

| Option        | What it does                                 |
| ------------- | -------------------------------------------- |
| `-a`, `--all` | Install in every agent you have              |
| `-y`, `--yes` | Skip the questions. Name the agents or `--all` |

### What it changes

| Agent       | Change                                                    |
| ----------- | --------------------------------------------------------- |
| Claude Code | Runs `claude mcp add-json --scope user gage …`            |
| Codex       | Writes `[mcp_servers.gage]` in `~/.codex/config.toml`     |

The agent's settings hold the hub's address and a command, `gage mcp headers`.
The agent runs that command to get your token each time it connects. The token
itself is never written to the agent's settings. See
[Authentication](../topics/authentication).

Codex needs version 0.148 or later.

## `gage mcp uninstall`

Remove the hub from your agents.

```shell
gage mcp uninstall [OPTIONS] [AGENT]...
```

It takes the same arguments and options as `install`. Your agents and their
other servers stay as they are.

## `gage mcp status`

Check that the hub answers over MCP and that each agent has it.

```shell
gage mcp status
```

```text
╭────────────────────────────────────────────╮
│       MCP is working without issues        │
│                                            │
│ ✓  Hub          http://127.0.0.1:7433/mcp  │
│ ✓  Claude Code  Installed                  │
│ ✓  Codex        Installed                  │
╰────────────────────────────────────────────╯
```

When something is wrong, the command shows what to run to fix it and ends with
1.

An agent that you left out in [`gage init`](init) is listed as not installed,
and is not counted as a problem.

If you start the hub at another address, run `gage mcp install` again. An agent
keeps the address it was given.
