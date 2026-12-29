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
systemd on Linux, launchd on macOS, and Task Scheduler on Windows. None needs an
administrator.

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

The hub accepts requests from this computer, and from computers that joined it
with [`gage hub invite`](#gage-hub-invite). Each needs a token. The hub issues
one to this computer when it starts. See
[Authentication](../topics/authentication).

When the hub runs in the foreground you can see its logged output. A hub that
runs as a service logs only what goes wrong: to the journal on Linux
(`journalctl --user -u gage-hub`), and to `~/.gage/hub/run/hub.log` on macOS and
Windows.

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
| `--relay <URL>`        | Use this relay for computers that can't reach the hub directly  |
| `--relay-token <TOKEN>`| The token that the relay asks for                               |
| `--no-relay`           | Use no relay from now on                                        |
| `--direct`             | Open a port for other computers, whatever the config says       |
| `--no-direct`          | Open no port, so other computers use the relay alone            |
| `-h`, `--help`         | Show help                                                       |

The connector options, `--direct`, and `--no-direct` are for `--foreground`. A
hub that runs as a service takes them from the config.

Gage remembers the specified address for subsequent commands.

If the address is in use, the command exits with an error. You can check if
another hub is running by running `gage hub status`.

Run the hub on a different port:

```shell
gage hub start --foreground --listen 127.0.0.1:8000
```

### Use a relay

A relay passes what a computer sends to the hub when that computer can't reach
the hub directly. The relay can't read what it passes. See
[Add computers](../add-computers#computers-on-different-networks).

The easy way to have one is [`gage hub relay login`](#gage-hub-relay). To use a
relay of your own, name it:

```shell
gage hub start --relay https://relay.example.com --relay-token <token>
```

Gage remembers the relay. A hub that is already running uses it once you run
`gage hub restart`. Every invite from then on carries the relay, so the computer
that joins uses it too.

`--relay-token` is a secret that you set in your relay's configuration, so that
it serves only those who have it. Leave it out when your relay asks for none.

To stop using the relay:

```shell
gage hub start --no-relay
```

### Use the relay alone

A hub that other computers use opens a UDP port for them, with or without a
relay. A computer starts through the relay and moves to that port when it can
reach it.

To open no port, set `hub.direct` to `false` and restart the hub:

```shell
gage config set hub.direct false
gage hub restart
```

Everything then goes through the relay, which is slower than a direct link. Use
it on a computer where an open port is not wanted, as on a server that only
allows the ports it lists.

`--no-direct` does the same for one run of `gage hub start --foreground`.

The hub must have a relay. Without one the hub does not start, and Gage does not
remove the relay while `hub.direct` is `false`.

A computer that joined without the relay can't reach the hub once the port is
gone. Invite it again.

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

## `gage hub restart`

Stop the service and start it again.

```shell
gage hub restart
```

```text
Hub is restarted
```

The hub reads `~/.gage/config.toml` when it starts. Restart it after you change
a setting. A hub that is stopped is started.

## `gage hub invite`

Invite another computer to use this hub.

```shell
gage hub invite [--address <ADDR:PORT>]
```

The hub has to be running. While the hub has no relay, the command first asks
where the other computer is:

```text
◆  Will the other computer always be on the same network as this one?
│  ● Yes
│  ○ No or unsure
```

- **Yes** makes a ticket for a direct link.
- **No or unsure** logs the hub in to the gage.io relay first, as
  [`gage hub relay login`](#gage-hub-relay) does, so that the other computer
  reaches the hub from anywhere. It still uses the direct link when it can.

See [Topologies](../topologies) for which answer fits your computers.

The command then shows a ticket, and waits:

```text
┌  Invite a computer
│
●  Paste this ticket on the other computer within 10 minutes:
│
│  gage-eyJodWIiOnsiaWQiOiJjOTUyYTAxNDRiNTNjYzc2…
│
◒  Waiting for the computer to join
```

Copy the ticket. On the other computer, paste it into [`gage init`](init) when
it asks for one. When that computer joins, the command says so and ends:

```text
└  ada@laptop joined hub
```

The ticket is good once, and for ten minutes. Press Ctrl+C to stop waiting. The
ticket stays good until it is used or expires.

When the output is not a terminal, `gage hub invite` prints the ticket alone.
It asks nothing and does not wait.

The other computer reaches the hub at the addresses of this computer, on the UDP
port with the same number as the hub's address. That is 7433 unless you changed
it with `--listen`. The ticket carries the addresses and the port, so you don't
have to know them.

The hub opens that port when you run `gage hub invite`. It keeps it open while
an invite is good or a computer has joined, and closes it when neither is so. A
hub that no other computer uses listens only on `127.0.0.1`.

If the other computer reaches this one at a different
address, as through a forwarded port, name it:

```shell
gage hub invite --address 203.0.113.5:7433
```

| Option                  | What it does                                                            |
| ----------------------- | ----------------------------------------------------------------------- |
| `--address <ADDR:PORT>` | Where the other computer reaches the hub. Give it once for each address |
| `-h`, `--help`          | Show help                                                               |

## `gage hub sites`

List the sites of this hub.

```shell
gage hub sites
```

```text
╭────────────┬──────────┬────────────┬──────────┬───────────┬─────────┬───────────────────────────╮
│ Name       │ Site     │ Joined     │ Sessions │ Last seen │ Version │ Connector                 │
├────────────┼──────────┼────────────┼──────────┼───────────┼─────────┼───────────────────────────┤
│ ada@box    │ 1f0c7a52 │ (this hub) │ 2566     │ 12s ago   │ 0.6.0   │ Up to date (2566 sessions) │
│ ada@laptop │ 9ac018ad │ yes        │ 412      │ 40s ago   │ 0.6.0   │ Copying 3 of 415          │
│ ada@old    │ 77b2e0c4 │ no         │ 88       │ 21d ago   │ 0.5.2   │ Up to date (88 sessions)  │
╰────────────┴──────────┴────────────┴──────────┴───────────┴─────────┴───────────────────────────╯
```

A site is a place that sessions come from: a user account on a computer. The
list has every site that joined or that the hub has sessions of.

| Column    | What it shows                                                        |
| --------- | -------------------------------------------------------------------- |
| Name      | What the site is called                                              |
| Site      | The start of the site's id, which stays the same when the name changes |
| Joined    | `yes` for a computer that joined, `no` for one that left, and `(this hub)` for the hub's own computer when the hub runs a connector |
| Sessions  | How many sessions of the site the hub has                            |
| Last seen | When the site's connector last reported to the hub                   |
| Version   | The version of Gage that the connector runs                          |
| Connector | What the connector was doing when it last reported                   |

A connector reports about once a minute while it runs. A site whose connector is
stopped keeps its last report, so look at **Last seen** to tell whether the rest
of the row is current. To change how often a connector reports, see
[`connect.report_interval`](config).

Use this to confirm that a computer joined, and to see whether each computer is
still copying.

A site that left with [`gage leave`](join) is still listed for as long as the hub
has sessions of it.

## `gage hub remove`

Remove a site from the hub.

```shell
gage hub remove [OPTIONS] <SITE>
```

`<SITE>` is the name of the site, or the start of its id, as `gage hub sites`
shows them.

```shell
gage hub remove ada@laptop
```

```text
┌  Remove site
│
▲  You are about to remove site 9ac018ad (ada@laptop).
│
◆  Do you want to delete site sessions?
│  ○ Yes  / ● No
```

The hub stops answering that computer, and the token it issued to that computer
stops working. To add the computer again, run `gage hub invite`.

Gage then asks whether to delete the sessions that the hub has of the site.

- **No** keeps them. `gage hub sites` still lists the site, as not joined, and
  its sessions still show in queries.
- **Yes** deletes them. Gage asks you to type `I AGREE` first:

  ```text
  ◆  Type I AGREE to confirm
  │  _
  ```

  The hub deletes every session of the site, and they no longer show in
  queries. This can't be undone. The sessions on the other computer are not
  touched.

To delete the sessions without the question, use `--delete`. Gage still asks
you to type `I AGREE`.

```shell
gage hub remove ada@laptop --delete
```

Use `-y / --yes` to skip what Gage asks, as in a script. With `--yes` alone, the
sessions are kept. With `--delete --yes`, they are deleted with no question.

You can't remove the hub site, which is the hub's own computer, while the hub
runs a connector:

```text
gage hub remove: cannot remove hub site ada@box
```

Turn the connector off first, and then remove the site:

```shell
gage config set hub.connector false
gage hub restart
gage hub remove ada@box
```

A computer can also remove itself with [`gage leave`](join).

| Option        | What it does                                              |
| ------------- | --------------------------------------------------------- |
| `--delete`    | Delete the sessions that the hub has of the site          |
| `-y`, `--yes` | Skip the questions. Sessions are kept without `--delete`  |

## `gage hub relay`

Use the gage.io relay, so that computers on other networks can reach the hub.

```shell
gage hub relay login
gage hub relay logout
```

`gage hub relay login` opens a browser, where you log in and approve the hub.
The hub then uses the gage.io relay, and so does each computer that you invite.

```text
Logged in as ada. Relay: https://relay.gage.io
```

A hub that runs as a service is restarted. If the hub runs in a terminal, the
command tells you to restart it.

gage.io can't read your sessions. It is told the keys and the names of your
computers, so that the relay serves only them.

`gage hub relay logout` logs the hub out. Computers then reach the hub only
where they can directly.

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
│    Disk      1.4 MB                │
│    Version   0.6.0                 │
╰────────────────────────────────────╯
```

`Disk` is how much the files of the hub take: all that is under `Store`.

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

When the hub was told to use a relay, a Relay row shows it:

| Relay                        | What it means                                           |
| ---------------------------- | ------------------------------------------------------- |
| `<url>` (connected)          | Computers on other networks can reach the hub           |
| `<url>` (connecting)         | The hub just began to listen for other computers        |
| `<url>` (not connected: …)   | The relay refused the hub or can't be reached. A problem |
| `<url>` (not in use)         | No computer is invited or joined, so the hub needs none |

A hub that opens no port for other computers adds "relay only", as in
`<url>` (connected, relay only). See [Use the relay alone](#use-the-relay-alone).

The Service row is one of:

| Service                      | What it means                               |
| ---------------------------- | ------------------------------------------- |
| Not installed                | The hub runs only in a terminal             |
| Installed, stopped           | Run `gage hub start`                        |
| Installed, starts at login   | The service is running                      |
| Not available on this system | This system cannot run the hub as a service |

When the service is installed, the fix that the command shows is
`gage hub start`.

On a computer that never ran a hub, the Hub row says "None on this computer".
That's so also when a hub of another user account answers on the same port.

### On a computer that joined a hub

When this computer [joined](join) a hub on another computer, the command shows
that hub. It asks the hub through the encrypted link.

```text
╭──────────────────────────────────────────╮
│      Hub is running without issues       │
│                                          │
│ ✓  Hub       Running on another computer │
│    Joined    74712e1519                  │
│    Address   http://127.0.0.1:46441      │
│    Sessions  2561                        │
│    Disk      1.2 GB                      │
│    Version   0.6.0                       │
╰──────────────────────────────────────────╯
```

`Joined` is the start of the hub's id. `Address` is where this computer has the
hub: a local address that carries each request to it.

The Hub row is one of:

| Hub                         | What it means                                               |
| --------------------------- | ----------------------------------------------------------- |
| Running on another computer | The hub answers                                             |
| Removed this computer       | The hub answers, and no longer has this computer. Join again |
| Does not answer             | The hub is stopped, or this computer can't reach it         |
