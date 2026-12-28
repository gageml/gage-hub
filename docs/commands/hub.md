---
title: gage hub
---

Manage the hub of this computer.

A [hub](../topics/hub) keeps the sessions of your computers and answers the
queries of your agents, on a computer of your own.

## `gage hub start`

Start the hub.

```shell
gage hub start --foreground [--listen <ADDR:PORT>]
```

The hub runs in the terminal until you press Ctrl+C. It says where it is:

```text
Hub is running at http://127.0.0.1:7433
Press Ctrl+C to stop it
```

Only programs on this computer can reach that address.

The first start creates the directory of the hub, `~/.gage/hub`. See
[Directory layout](../reference/directory-layout).

| Option                   | What it does                                                          |
| ------------------------ | --------------------------------------------------------------------- |
| `-f`, `--foreground`     | Run in this terminal. The hub cannot run in the background yet        |
| `--listen <ADDR:PORT>`   | Listen at this address. Default: as before, or `127.0.0.1:7433`       |
| `-h`, `--help`           | Show help                                                             |

The hub remembers the address that it listens on. Give `--listen` once, and
later starts use that address until you give another.

When the address is in use, the hub does not start. Another hub may be running:
check with `gage hub status`. To use another port:

```shell
gage hub start --foreground --listen 127.0.0.1:8000
```

## `gage hub status`

Show whether the hub runs, and where.

```shell
gage hub status
```

```text
Hub      Running
Address  http://127.0.0.1:7433
Store    /home/ada/.gage/hub
Version  0.6.0
```

When the hub does not run, the command says so and ends with 1, so that a script
can test for a hub:

```text
Hub  Not running

Use 'gage hub start --foreground' to start it.
```
