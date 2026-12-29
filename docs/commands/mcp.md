---
title: gage mcp
---

Give your coding agents the hub as an MCP server.

Once an agent has the hub, it can search your sessions. It gets one tool,
`query`, which runs SQL over them.

Gage MCP works with Claude Code, Codex, Grok Build, Gemini CLI, Cursor CLI,
Copilot CLI, OpenCode, Pi, and Antigravity.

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

| Agent       | Change                                                            |
| ----------- | ----------------------------------------------------------------- |
| Claude Code | Runs `claude mcp add-json --scope user gage …`                    |
| Codex       | Writes `[mcp_servers.gage]` in `~/.codex/config.toml`             |
| Grok Build  | Writes `[mcp_servers.gage]` in `~/.grok/config.toml`              |
| Gemini CLI  | Writes `mcpServers.gage` in `~/.gemini/settings.json`             |
| Cursor CLI  | Writes `mcpServers.gage` in `~/.cursor/mcp.json`                  |
| Copilot CLI | Writes `mcpServers.gage` in `~/.copilot/mcp-config.json`          |
| OpenCode    | Writes `mcp.gage` in `~/.config/opencode/opencode.json`           |
| Pi          | Writes `mcpServers.gage` in `~/.pi/agent/mcp.json`                |
| Antigravity | Writes `mcpServers.gage` in `~/.gemini/config/mcp_config.json`    |

The token is never written to an agent's settings. There are two ways an agent
gets it:

- **Claude Code and Codex** reach the hub over HTTP. Their settings hold the
  hub's address and a command, `gage mcp headers`, which the agent runs to get
  your token each time it connects.
- **Every other agent** runs Gage as a local server,
  [`gage mcp serve`](#gage-mcp-serve). Gage passes what the agent asks to the
  hub and sends the token itself.

See [Authentication](../topics/authentication).

Codex needs version 0.148 or later.

The rest of an agent's settings file stays as it is. Gage does not change a
settings file that has comments in it, since writing it would lose them. It
says so, and you add the server by hand.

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

## `gage mcp serve`

Run Gage MCP as a local server.

```shell
gage mcp serve
```

You don't run this yourself. An agent that takes a local MCP server runs it.
It reads requests from standard input, passes each one to the hub with your
token, and writes the answers to standard output. It ends when the agent closes
it.

It uses the hub of this computer, so it keeps working when the hub's address
changes or when this computer joins another hub.
