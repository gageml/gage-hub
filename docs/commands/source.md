---
title: gage source
---

Show where Gage looks for sessions on this computer.

A _source_ is a directory in which a coding agent keeps its sessions. It is
written as `SCHEME:PATH`, as in `claude:/home/ada/.claude`. The scheme says
which agent the sessions are of, and so how to read them.

The schemes are `claude`, `codex`, `grok`, `gemini`, `cursor`, `copilot`,
`opencode`, `pi`, and `antigravity`.

## `gage source list`

List the sources.

```shell
gage source list
```

```text
╭─────────────┬─────────────────────────╮
│ Name        │ Path                    │
├─────────────┼─────────────────────────┤
│ claude      │ ~/.claude               │
│ codex       │ ~/.codex                │
│ grok        │ ~/.grok                 │
│ gemini      │ ~/.gemini               │
│ cursor      │ ~/.cursor               │
│ copilot     │ ~/.copilot              │
│ opencode    │ ~/.local/share/opencode │
│ pi          │ ~/.pi/agent             │
│ antigravity │ ~/.gemini               │
╰─────────────┴─────────────────────────╯
```

When one source is marked `(default)`, `gage session list` reads it when you
don't name a source. A source is the default when it's the only one with
sessions on this computer, or when you set it with `gage source default`.

With more than one source and no default, name the source:

```shell
gage session list --source codex
```

## `gage source default`

Show the default source.

```shell
gage source default
```

```text
claude
```

A default that has no name is shown as `SCHEME:PATH`. The command fails when
there is no default.

To set the default, name the source:

```shell
gage source default codex
```

Gage shows the source and asks you to confirm. Use `--yes` to skip the
question. The source is a name from `gage source list` or `SCHEME:PATH`.

The default is saved as `source.default` in the config. For a name from the
config, Gage saves the directory the name has now. If you change the name
later, set the default again.

## Where sources come from

Each agent is a source at the directory where it keeps its files, under the name
of its scheme:

| Agent       | Directory                 | Set another with      |
| ----------- | ------------------------- | --------------------- |
| Claude Code | `~/.claude`               | `CLAUDE_CONFIG_DIR`   |
| Codex       | `~/.codex`                | `CODEX_HOME`          |
| Grok Build  | `~/.grok`                 | `GROK_HOME`           |
| Gemini CLI  | `~/.gemini`               | `GEMINI_CLI_HOME`     |
| Cursor CLI  | `~/.cursor`               |                       |
| Copilot CLI | `~/.copilot`              | `COPILOT_HOME`        |
| OpenCode    | `~/.local/share/opencode` | `XDG_DATA_HOME`       |
| Pi          | `~/.pi/agent`             | `PI_CODING_AGENT_DIR` |
| Antigravity | `~/.gemini`               |                       |

You name other sources in `~/.gage/config.toml`:

```toml
[source]
work = "claude:~/work/.claude"
```

A source named `default` is the one that a command reads when you give it none.
`gage source default` sets it:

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
