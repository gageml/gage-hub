---
title: gage hub
---

Manage the hub of this computer.

A [hub](../topics/hub) keeps the sessions of your computers and answers the
queries of your agents, on a computer of your own. It keeps the sessions that
[`gage session push`](session) sends, and answers [`gage query`](query) and your
agents over [MCP](mcp).

## `gage hub start`

Start the hub.

```shell
gage hub start --foreground [--listen <ADDR:PORT>]
```

The hub runs in the terminal until you press Ctrl+C.

```text
Hub is running at http://127.0.0.1:7433
Press Ctrl+C to stop it
```

The hub accepts requests only from this computer, and only with a token. It
issues the token to this computer when it starts. See
[Authentication](../topics/authentication).

When the hub runs in the foreground you can see its logged output.

For example:

```text
INFO gage_store: receiving session site="ada@box" id="13e88f4f-…" size=4909685 restart=false
```

Set `RUST_LOG` to see more or less, as in `RUST_LOG=debug`.

The first start creates the directory of the hub, `~/.gage/hub`. See
[Directory layout](../reference/directory-layout).

| Option                 | What it does                                                    |
| ---------------------- | --------------------------------------------------------------- |
| `-f`, `--foreground`   | Run in this terminal. The hub cannot run in the background yet  |
| `--listen <ADDR:PORT>` | Listen at this address. Default: as before, or `127.0.0.1:7433` |
| `-h`, `--help`         | Show help                                                       |

Gage remembers the specified address for subsequent commands.

If the address is in use, the command exits with an error. You can check if
another hub is running by running `gage hub status`.

Run the hub on a different port:

```shell
gage hub start --foreground --listen 127.0.0.1:8000
```

## `gage hub status`

Show whether the hub runs, and where.

```shell
gage hub status
```

```text
╭────────────────────────────────────╮
│   Hub is running without issues    │
│                                    │
│ ✓  Hub       Running               │
│    Address   http://127.0.0.1:7433 │
│    Store     /home/ada/.gage/hub   │
│    Sessions  3                     │
│    Version   0.6.0                 │
╰────────────────────────────────────╯
```

When the hub does not run, the command says so and ends with 1, so that a script
can test for a hub:

```text
╭────────────────────────────────╮
│       Hub has a problem        │
│                                │
│ ✗       Hub     Not running    │
│                                │
│    To fix run:                 │
│    gage hub start --foreground │
╰────────────────────────────────╯
```
