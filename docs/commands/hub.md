---
title: gage hub
---

Manage the hub of this computer.

A [hub](../topics/hub) keeps the sessions of your computers and answers the
queries of your agents, on a computer of your own. It keeps the sessions that
[`gage session push`](session) sends, and answers [`gage query`](query) and your
agents over [MCP](mcp).

You can run the hub in a terminal with `gage hub start --foreground`, or install
it as a service that starts each time you log in.

## `gage hub install`

Install the hub as a service.

```shell
gage hub install [--connector] [--new | --days <N>] [--yes]
```

The service runs for your user, in the background, from each login on. Gage uses
systemd on Linux and launchd on macOS. Neither needs an administrator.

Windows is not supported yet. Run the hub with `gage hub start --foreground`
there.

Installing does not start the hub. Run `gage hub start` next.

```text
Hub is installed. Use 'gage hub start' to start it.
```

| Option             | What it does                                                  |
| ------------------ | ------------------------------------------------------------- |
| `--connector`      | Have the hub run a connector                                  |
| `--no-connector`   | Have the hub run no connector                                 |
| `--new`            | With a connector: only send sessions that change from now on  |
| `-d`, `--days <N>` | With a connector: only send the last N days, and what changes |
| `-y`, `--yes`      | Skip the confirmation                                         |
| `-h`, `--help`     | Show help                                                     |

A service starts the hub with no options, so `gage hub install` saves what you
choose in `~/.gage/config.toml`:

- `--connector` and `--no-connector` set `hub.connector`.
- `--new` and `--days` set `connect.since` to a fixed time. With `--new` that is
  the time of the install.

Without these options the config stays as it is. To copy every session after you
used `--new` or `--days`, remove `since` from the `[connect]` section.

If a hub runs in a terminal, stop it first.

Run `gage hub install` again after you upgrade Gage or move the program. A hub
that runs as a service is restarted.

On Linux, the hub stops when you log out unless your user lingers.
`gage hub install` tells you when this applies. To keep the hub running, run
this once:

```shell
loginctl enable-linger
```

## `gage hub uninstall`

Remove the service.

```shell
gage hub uninstall [--yes]
```

A hub that runs as a service is stopped. The program and your sessions stay.

## `gage hub start`

Start the hub.

```shell
gage hub start [--listen <ADDR:PORT>]
gage hub start --foreground [--listen <ADDR:PORT>] [--connector]
```

Without `--foreground`, the command starts the service that `gage hub install`
installed, and returns once the hub answers.

```text
Hub is running at http://127.0.0.1:7433
```

If the hub is not installed as a service, the command says so.

With `--foreground`, the hub runs in the terminal until you press Ctrl+C.

```text
Hub is running at http://127.0.0.1:7433
Press Ctrl+C to stop it
```

The hub accepts requests only from this computer, and only with a token. It
issues the token to this computer when it starts. See
[Authentication](../topics/authentication).

When the hub runs in the foreground you can see its logged output. A hub that
runs as a service logs only what goes wrong: to the journal on Linux
(`journalctl --user -u gage-hub`), and to `~/.gage/hub/run/hub.log` on macOS.

For example:

```text
INFO gage_store: receiving session site="ada@box" id="13e88f4f-…" size=4909685 restart=false
```

Set `RUST_LOG` to see more or less, as in `RUST_LOG=debug`.

The first start creates the directory of the hub, `~/.gage/hub`. See
[Directory layout](../reference/directory-layout).

| Option                 | What it does                                                    |
| ---------------------- | --------------------------------------------------------------- |
| `-f`, `--foreground`   | Run in this terminal                                            |
| `--listen <ADDR:PORT>` | Listen at this address. Default: as before, or `127.0.0.1:7433` |
| `--connector`          | Run a connector in the hub                                      |
| `--no-connector`       | Run no connector, whatever the config says                      |
| `--new`                | With a connector: only send sessions that change from now on    |
| `-d`, `--days <N>`     | With a connector: only send the last N days, and what changes   |
| `-h`, `--help`         | Show help                                                       |

The connector options are for `--foreground`. A hub that runs as a service takes
them from the config, as `gage hub install` saved them.

Gage remembers the specified address for subsequent commands.

If the address is in use, the command exits with an error. You can check if
another hub is running by running `gage hub status`.

Run the hub on a different port:

```shell
gage hub start --foreground --listen 127.0.0.1:8000
```

### Run a connector in the hub

A hub only receives. To also copy the sessions of this computer, start it with
`--connector`:

```shell
gage hub start --foreground --connector
```

```text
Hub is running at http://127.0.0.1:7433
Press Ctrl+C to stop it
Connector is running in the hub
claude  13e88f4f-4334-470c-872e-ccecfbc1de3a  sent 4.9 MB (788.5 kB compressed)
Up to date: 2542 sessions
```

This is the same connector that [`gage connector start`](connector) runs. It
runs inside the hub, so there's one thing to start and stop.

It takes the same options. `--new` sends only what changes from now on. `--days`
sends the last few days as well.

```shell
gage hub start --foreground --connector --new
```

Check it with `gage connector status`.

Only one connector can run at a time. If one is already running in another
terminal, the hub says so and runs without one.

To run a connector every time the hub starts, set it in `~/.gage/config.toml`:

```toml
[hub]
connector = true
```

Use `--no-connector` to start the hub without one.

## `gage hub stop`

Stop the hub that runs as a service.

```shell
gage hub stop
```

```text
Hub is stopped
```

The hub stays stopped until you run `gage hub start` or log in again. To stop a
hub that runs in a terminal, press Ctrl+C there.

## `gage hub status`

Show whether the hub runs, where, and whether it is installed as a service.

```shell
gage hub status
```

```text
╭────────────────────────────────────╮
│   Hub is running without issues    │
│                                    │
│ ✓  Hub       Running               │
│    Service   Not installed         │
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
│                                │
│       Service   Not installed  │
╰────────────────────────────────╯
```

The Service row is one of:

| Service                      | What it means                               |
| ---------------------------- | ------------------------------------------- |
| Not installed                | The hub runs only in a terminal             |
| Installed, stopped           | Run `gage hub start`                        |
| Installed, starts at login   | The service is running                      |
| Not available on this system | This system cannot run the hub as a service |

When the service is installed, the fix that the command shows is
`gage hub start`.
