---
title: gage connector
---

Copy sessions to the hub as your agents write them.

A connector does what [`gage session push`](session) does, and keeps doing it.
It sends what the hub is missing, then watches your agents' session folders and
sends each change.

## `gage connector start`

Start the connector.

```shell
gage connector start --foreground
```

```text
Connector is running. It copies to http://127.0.0.1:7433
Press Ctrl+C to stop it
claude  13e88f4f-4334-470c-872e-ccecfbc1de3a  sent 4.9 MB (788.5 kB compressed)
Up to date: 2542 sessions
```

The connector runs in the terminal until you press Ctrl+C. It prints a line for
each session it sends.

A change to a session reaches the hub about a second after the agent writes it.
You can query it right away.

Start it again at any time. It picks up where it stopped.

The hub has to be running. See [`gage hub start`](hub).

Only one connector can run at a time.

You can also run the connector inside the hub. See
[`gage hub start --connector`](hub).

| Option               | What it does                                                         |
| -------------------- | -------------------------------------------------------------------- |
| `-f`, `--foreground` | Run in this terminal. The connector cannot run in the background yet |
| `--new`              | Only send sessions that change from now on                           |
| `-d`, `--days <N>`   | Only send sessions changed in the last N days, and what changes after |

### Which sessions it sends

With no option, the connector sends every session of every [source](source).
That's the same as `gage session push --all`. If you only pushed a few sessions
before, the connector sends the rest when it starts.

To send only what you work on from now on, use `--new`:

```shell
gage connector start --foreground --new
```

An older session is sent when it changes. It's sent whole, not only the new
lines.

To also send recent sessions, use `--days`:

```shell
gage connector start --foreground --days 7
```

If your config names the sources to send, the connector sends only those.

## `gage connector status`

Show whether the connector is running and what it's doing.

```shell
gage connector status
```

```text
╭──────────────────────────────────────────╮
│   Connector is running without issues    │
│                                          │
│ ✓  Connector  Running                    │
│ ✓  Copying    Up to date (2542 sessions) │
│    Hub        http://127.0.0.1:7433      │
│    Site       ada@box                    │
│    Updated    2s ago                     │
│    Version    0.6.0                      │
╰──────────────────────────────────────────╯
```

The `Copying` row is one of:

| Value                   | What it means                                    |
| ----------------------- | ------------------------------------------------ |
| Starting                | The connector just started                       |
| Copying 40 of 2542      | It's sending what the hub is missing             |
| Up to date              | The hub has everything                           |
| The hub does not answer | The connector has something to send and can't    |
| Failed                  | Something you have to fix. The row says what     |

The command ends with 1 when the connector isn't running or can't copy.

If the hub stops while the connector has nothing to send, the row stays at
`Up to date`. The connector finds out the hub is gone when it next has a change
to send, and sends it once the hub is back.
