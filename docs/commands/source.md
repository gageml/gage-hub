---
title: gage source
---

Show where Gage looks for sessions on this computer.

A _source_ is a directory in which a coding agent keeps its sessions. It is
written as `SCHEME:PATH`, as in `claude:/home/ada/.claude`. The scheme says
which agent the sessions are of, and so how to read them.

The schemes are `claude` and `codex`.

## `gage source list`

List the sources.

```shell
gage source list
```

```text
╭────────┬───────────╮
│ Name   │ Path      │
├────────┼───────────┤
│ claude │ ~/.claude │
│ codex  │ ~/.codex  │
╰────────┴───────────╯
```

When one source is marked `(default)`, `gage session list` reads it when you
don't name a source. A source is the default when it's the only one with
sessions on this computer, or when you name it `default` in the config.

With more than one source and no default, name the source:

```shell
gage session list --source codex
```

## Where sources come from

Each agent is a source at the directory where it keeps its files, under the name
of its scheme:

| Agent       | Directory   | Set another with    |
| ----------- | ----------- | ------------------- |
| Claude Code | `~/.claude` | `CLAUDE_CONFIG_DIR` |
| Codex       | `~/.codex`  | `CODEX_HOME`        |

You name other sources in `~/.gage/config.toml`:

```toml
[source]
work = "claude:~/work/.claude"
```

A source named `default` is the one that a command reads when you give it none:

```toml
[source]
default = "claude:~/work/.claude"
```

## Naming a source in a command

Where a command takes a source, specify one of:

| What you give   | What it is                                      |
| --------------- | ----------------------------------------------- |
| `work`          | A name from the config                          |
| `claude`        | The agent at the directory where it keeps files |
| `claude:/srv/c` | The agent at this directory                     |

```shell
gage session list -s work
gage session list -s claude:/srv/c
```

## Which sources are sent

`gage session push` sends the sessions of every source. To send those of some
sources only, list them in the config:

```toml
[connect]
sources = ["claude", "work"]
```
