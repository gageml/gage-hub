---
title: gage connector
---

Copy sessions to the hub as your agents write them.

A connector does what [`gage session push`](session) does, and keeps doing it.
It sends what the hub is missing, then watches your agents' session folders and
sends each change.

You can run the connector in a terminal with
`gage connector start --foreground`, or install it as a service that starts each
time you log in.

On the computer that runs the hub, you don't need a separate connector. The hub
can run one. See [`gage hub install --connector`](hub). The connector service is
for a computer that [joined](join) a hub on another computer.

## `gage connector install`

Install the connector as a service.

```shell
gage connector install [--new | --days <N>] [--yes]
```

The service runs for your user, in the background, from each login on. Gage uses
systemd on Linux, launchd on macOS, and Task Scheduler on Windows.

Installing does not start the connector. Run `gage connector start` next.

```text
Connector is installed. Use 'gage connector start' to start it.
```

| Option             | What it does                                |
| ------------------ | ------------------------------------------- |
| `--new`            | Only send sessions that change from now on  |
| `-d`, `--days <N>` | Only send the last N days, and what changes |
| `-y`, `--yes`      | Skip the confirmation                       |
| `-h`, `--help`     | Show help                                   |

A service starts the connector with no options. So `--new` and `--days` set
`connect.since` in `~/.gage/config.toml` to a fixed time. With `--new` that is
the time of the install. Without these options the config stays as it is.

If the hub of this computer is installed to run a connector, the command says
so. Only one connector can run.

On Linux, the connector stops when you log out unless your user lingers.
`gage connector install` tells you when this applies. To keep it running, run
this once:

```shell
loginctl enable-linger
```

A connector that runs as a service writes only what goes wrong: to the journal
on Linux (`journalctl --user -u gage-connector`), and to
`~/.gage/connector/run/connector.log` on macOS and Windows.

## `gage connector uninstall`

Remove the service.

```shell
gage connector uninstall [--yes]
```

A connector that runs as a service is stopped.

## `gage connector start`

Start the connector.

```shell
gage connector start
gage connector start --foreground [--new | --days <N>]
```

Without `--foreground`, the command starts the service that
`gage connector install` installed.

```text
Connector is running
```

With `--foreground`, the connector runs in the terminal:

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
| `-f`, `--foreground` | Run in this terminal                                                  |
| `--new`              | Only send sessions that change from now on                            |
| `-d`, `--days <N>`   | Only send sessions changed in the last N days, and what changes after |

`--new` and `--days` are for `--foreground`. A connector that runs as a service
takes them from the config, as `gage connector install` saved them.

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

## `gage connector stop`

Stop the connector that runs as a service.

```shell
gage connector stop
```

The connector stays stopped until you run `gage connector start` or log in
again. To stop a connector that runs in a terminal, press Ctrl+C there.

## `gage connector restart`

Stop the service and start it again.

```shell
gage connector restart
```

The connector reads `~/.gage/config.toml` when it starts. Restart it after you
change a setting. A connector that is stopped is started.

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
│    Service    Not installed              │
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
| Not responding          | The connector started something two minutes ago and has not moved since |
| Failed                  | Something you have to fix. The row says what     |

A connector that is not responding for five minutes ends itself with a failure.
The service then starts it again, and it sends what the hub is missing. A
connector in a terminal ends, and you start it again. When the hub runs the
connector, the hub ends and its service starts it again. To start it again
sooner, run `gage connector restart`, or `gage hub restart` for a hub.

When the hub of this computer runs the connector, the title says
`Connector (as hub) is running without issues` and the `Connector` row says
`Running (as Hub)`. There is then no connector to start or stop besides the hub. See
[`gage hub start --connector`](hub).

The count in `Up to date` is the sessions that this connector sends. With `--new`
or `--days`, that's only the sessions changed since then, so it can be far fewer
than the hub has.

The `Service` row says whether the connector is installed as a service: Not
installed, Installed and stopped, or Installed and starts at login.

The command ends with 1 when the connector isn't running or can't copy.

If the hub stops while the connector has nothing to send, the row stays at
`Up to date`. The connector finds out the hub is gone when it next has a change
to send, and sends it once the hub is back.
