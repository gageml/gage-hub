---
title: Add computers
---

One hub can hold the sessions of all your computers. You run the hub on one
computer and invite the others to join it.

A computer that joined sends its sessions to the hub, and its agents query the
hub. So an agent on your laptop can read what an agent did on your desktop.

## What you need

- A hub that is running. [`gage init`](commands/init) on your first computer
  starts one.
- A way for the other computer to reach the hub's computer. Two computers on the
  same network can. For computers on different networks, the hub uses a relay.
  `gage hub invite` asks, and sets it up. See [Topologies](topologies) for each
  layout.

## Start on the other computer

On the computer you want to add, [install](install) Gage with the init command.
It ends in `gage init`. If Gage is installed already, run:

```shell
gage init
```

Choose **Join a hub on another computer**. Gage asks for a ticket and waits.

## Invite it from the hub

On the computer with the hub, run:

```shell
gage hub invite
```

```text
┌  Invite a computer
│
◇  Will the other computer always be on the same network as this one?
│  Yes
│
●  Paste this ticket on the other computer within 10 minutes:
│
│  gage-eyJodWIiOnsiaWQiOiJjOTUyYTAxNDRiNTNjYzc2…
│
◒  Waiting for the computer to join
```

Answer **No or unsure** when the other computer is on another network, or
moves between networks. Gage then logs the hub in to the gage.io relay first.
See [Computers on different networks](#computers-on-different-networks).

Copy the ticket. The command waits until the other computer joins.

The ticket works once, and for ten minutes. If it expires, run `gage hub invite`
again.

## Paste the ticket

Back on the other computer, paste the ticket at the prompt. `gage init` joins
the hub and goes on to ask which sources and projects to copy, and how far
back. It then starts the connector, gives the hub to your agents, and copies
your sessions.

On the hub's computer, `gage hub invite` says that the other one joined, and
ends.

If the hub does not answer, `gage init` says what to do on the hub's computer
and asks for a new ticket.

On a computer that joined, the connector does two jobs. It copies sessions, and
it carries every request from that computer to the hub. Agents there reach the
hub only while the connector runs.

## Step by step

You can also do each step yourself. On the other computer, join with the ticket
that `gage hub invite` shows, then install and start the connector, and give
the hub to your agents:

```shell
gage join gage-eyJodWIiOnsiaWQiOiJjOTUyYTAxNDRiNTNjYzc2…
gage connector install --new
gage connector start
gage mcp install
```

`--new` copies only what changes from now on. Use `--days N` to also copy the
last few days, or neither to copy everything. See
[`gage connector`](commands/connector).

## Check

On the hub's computer, list who joined:

```shell
gage hub sites
```

```text
╭────────────┬──────────┬────────┬──────────┬───────────┬─────────┬──────────────────────────╮
│ Name       │ Site     │ Joined │ Sessions │ Last seen │ Version │ Connector                │
├────────────┼──────────┼────────┼──────────┼───────────┼─────────┼──────────────────────────┤
│ ada@laptop │ 9ac018ad │ yes    │ 412      │ 40s ago   │ 0.6.0   │ Up to date (412 sessions) │
╰────────────┴──────────┴────────┴──────────┴───────────┴─────────┴──────────────────────────╯
```

On the other computer, check everything at once:

```shell
gage status
```

The Hub row says "Running on another computer".

Start a new session there and ask about work you did on the first computer.

## Remove a computer

On the other computer, run `gage init` and choose **Leave this hub**. It stops
copying, removes the hub from your agents, and leaves.

To do it by hand, stop the connector and leave:

```shell
gage connector stop
gage leave
```

`gage leave` tells the hub. The hub stops answering the computer and its token
stops working. The sessions it sent stay on the hub, and `gage hub sites` still
lists the site, as not joined. To have the hub delete them as you leave, run
`gage leave --delete`.

You can also remove a computer from the hub's side, as when you no longer have
it. Use the name that `gage hub sites` shows:

```shell
gage hub remove ada@laptop
```

The hub stops answering that computer. Gage then asks whether to delete the
sessions that the hub has of it. They are kept unless you answer **Yes** and
type `I AGREE`.

## Computers on different networks

A computer on another network usually can't reach the hub's computer. The hub is
behind a home router or a firewall. A relay fixes this. It's a server that both
computers can reach, and it passes what one sends to the other.

**The relay can't read your sessions.** Everything is encrypted between the keys
of the two computers before it's sent.

### Use the gage.io relay

`gage hub invite` sets this up when you answer **No or unsure**. It asks
only while the hub has no relay.

To set it up yourself, run this on the hub's computer:

```shell
gage hub relay login
```

Either way, this opens a browser. Log in and approve the hub. The hub then uses
the gage.io relay, and so does each computer you invite from then on.

A hub that runs as a service is restarted for you. If the hub runs in a
terminal, restart it, and run `gage hub invite` again.

A computer that joined before you logged in keeps reaching the hub directly. To
have it use the relay, invite it again.

To stop using the relay:

```shell
gage hub relay logout
```

### Use your own relay

You can run the `iroh-relay` server of
[iroh](https://github.com/n0-computer/iroh) on a computer that both can reach,
and give it to the hub:

```shell
gage hub start --relay https://relay.example.com --relay-token <token>
gage hub restart
```

See [`gage hub start`](commands/hub).

### Check the relay

`gage hub status` on the hub's computer has a Relay row:

```text
│ ✓  Relay     https://relay.gage.io (connected)
```

The hub connects to its relay only while an invite is good or a computer has
joined. Until then the row says "not in use".

## How the computers talk

Each computer has a key. The hub answers only the keys of computers that joined,
and everything sent between the two is encrypted.

A hub that no other computer uses listens only on its own computer. When you run
`gage hub invite`, the hub opens a UDP port for the other computer. The port has
the same number as the hub's address, 7433 unless you changed it. It stays open
while an invite is good or a computer has joined, and closes when you remove the
last one.

If a firewall runs on the hub's computer, allow UDP on that port.

A hub with a relay can open no port at all. Other computers then reach it
through the relay alone. See
[Use the relay alone](commands/hub#use-the-relay-alone).

If the other computer reaches the hub's computer at a different address, as
through a forwarded port, name it when you invite:

```shell
gage hub invite --address 203.0.113.5:7433
```

See [Authentication](topics/authentication) for more on keys and tokens.

## One hub for each computer

A computer uses one hub. It either runs its own or joins another.

- To join a hub from a computer that runs one, run `gage init` and choose to
  join. It stops the hub for you. Before `gage join`, stop and uninstall that
  hub yourself.
- To run a hub on a computer that joined one, run `gage leave` first.

Gage tells you when either applies.
