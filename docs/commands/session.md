---
title: gage session
---

List the sessions of your coding agents, send them to the hub, and delete or
move the ones on this computer.

Gage reads the sessions of Claude Code, Codex, Grok Build, Gemini CLI, Cursor
CLI, Copilot CLI, OpenCode, Pi, and Antigravity.

## `gage session list`

List the sessions on this computer, the most recent first.

```shell
gage session list [OPTIONS]
```

```text
╭──────────┬───────────────┬─────────────────────┬───────────┬──────────┬──────┬──────────╮
│ Id       │ Project       │ Title               │ Model     │ Size     │ Msgs │ Modified │
├──────────┼───────────────┼─────────────────────┼───────────┼──────────┼──────┼──────────┤
│ 13e88f4f │ Code-gage-hub │ README setup        │ fable-5-2 │ 4.9 MB   │  690 │ 12s ago  │
│ 01555891 │ Code-gage-hub │ Docs server setup   │ fable-5-2 │ 1.1 MB   │  118 │ 4m ago   │
╰──────────┴───────────────┴─────────────────────┴───────────┴──────────┴──────┴──────────╯
 Showing 2 of 2521 sessions
```

The title, the model, and the number of messages are read from the session.

Specify `--hub` to list sessions stored in the hub.

```shell
gage session list --hub
```

```text
╭──────────┬───────────────┬────────┬─────────┬──────────┬──────────╮
│ Id       │ Project       │ Type   │ Site    │ Size     │ Modified │
├──────────┼───────────────┼────────┼─────────┼──────────┼──────────┤
│ 13e88f4f │ Code-gage-hub │ claude │ ada@box │ 4.9 MB   │ 14s ago  │
╰──────────┴───────────────┴────────┴─────────┴──────────┴──────────╯
 Showing 1 session
```

| Option                      | What it does                                                         |
| --------------------------- | -------------------------------------------------------------------- |
| `-s`, `--source <SOURCE>`   | Read this [source](source). With `--hub`, a type of session          |
| `-H`, `--hub`               | List the sessions that the hub has                                   |
| `-p`, `--project <PROJECT>` | Only the sessions of this project, by its name or its directory      |
| `--since <SINCE>`           | Only the sessions that changed within this time, as in `30m` or `7d` |
| `--empty`                   | Only the sessions with no prompt and no response                     |
| `-n`, `--limit <N>`         | Show this many. Default: 20                                          |
| `-m`, `--more`              | Show 20 more. Repeat it for more still                               |
| `-a`, `--all`               | Show all of them                                                     |
| `--full-id`                 | Show each id whole                                                   |

## `gage session push`

Send sessions to the hub.

```shell
gage session push [OPTIONS] [SOURCE] [SESSIONS]...
```

```text
claude  13e88f4f-4334-470c-872e-ccecfbc1de3a  sent 4.9 MB (788.5 kB compressed)
claude  01555891-55b9-4797-970e-eed2e99d80a6  sent 1.1 MB (170.9 kB compressed)
2 sent, 0 already current
```

`push` sends only what's changed in the session since the last push.

Say which sessions to push. To push the latest few, use `-n / --limit`.

```shell
gage session push -n 5
```

To send one session, give its source and its ID. You can shorten the ID as long
as it's still unique.

```shell
gage session push claude 13e88f4f
```

To push every session, use `-a / --all`. Gage says how many sessions that is and
asks before it starts.

```shell
gage session push --all
```

Use `-y / --yes` to skip the question, as in a script.

The hub has to be running. See [`gage hub start`](hub).

| Option              | What it does                                      |
| ------------------- | ------------------------------------------------- |
| `-n`, `--limit <N>` | Send no more than the N latest sessions           |
| `-d`, `--days <N>`  | Send the sessions that changed in the last N days |
| `-a`, `--all`       | Send every session                                |
| `-y`, `--yes`       | Skip the question that `--all` asks               |

## `gage session delete`

Delete sessions on this computer.

```shell
gage session delete [OPTIONS] [SESSION]...
```

Give the ID of each session. You can shorten an ID as long as it's still unique.

```shell
gage session delete 13e88f4f 01555891
```

Gage lists the sessions and asks before it deletes them. To delete every session
with no prompt and no response, use `--empty`.

```shell
gage session delete --empty
```

A session that the hub has stays in the hub. You can delete a session here and
still query it. To delete the sessions that a computer sent to the hub, see
[`gage hub remove --delete`](hub#gage-hub-remove).

Only Claude Code sessions can be deleted.

| Option                    | What it does                                      |
| ------------------------- | ------------------------------------------------- |
| `-s`, `--source <SOURCE>` | Delete from this [source](source)                 |
| `--empty`                 | Delete the sessions with no prompt and no response |
| `-y`, `--yes`             | Skip the question                                 |

## `gage session move`

Move a session to another project.

```shell
gage session move [OPTIONS] <SESSION> <DIR>
```

```shell
gage session move 13e88f4f ~/Code/other-project
```

The session then belongs to the project of that directory, as if the agent had
run there. Close the session in its agent first. Gage refuses to move a session
that is open. Use `--force` to move it without that check.

Only Claude Code sessions can be moved.

| Option                    | What it does                                     |
| ------------------------- | ------------------------------------------------ |
| `-s`, `--source <SOURCE>` | Move a session of this [source](source)          |
| `--force`                 | Move without checking that the session is closed |
| `-y`, `--yes`             | Skip the question                                |

## Working with different hubs

For any `gage session` command, you can specify the hub address using
`--server`.

For example, to list sessions on the hub running on port 8000, run:

```shell
gage --server http://127.0.0.1:8000 session list --hub
```
