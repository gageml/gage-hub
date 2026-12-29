---
title: Add computers
---

One hub can hold the sessions of all your computers. You run the hub on one
computer and invite the others to join it.

A computer that joined sends its sessions to the hub, and its agents query the
hub. So an agent on your laptop can read what an agent did on your desktop.

## What you need

- A hub that is running. See [Manual setup](manual-setup).
- Gage [installed](install) on the other computer.
- A way for the other computer to reach the hub's computer. Two computers on the
  same network can. So can two user accounts on one computer. For computers on
  different networks, set up a relay first. See
  [Computers on different networks](#computers-on-different-networks).

## Invite the other computer

On the computer with the hub, run:

```shell
gage hub invite
```

```text
┌  Invite a computer
│
●  Run this command on the other computer within 10 minutes:
│
│  gage join gage-eyJodWIiOnsiaWQiOiJjOTUyYTAxNDRiNTNjYzc2…
│
◒  Waiting for the computer to join
```

Copy the whole `gage join` line. The command waits until the other computer
joins.

The join command works once, and for ten minutes. If it expires, run
`gage hub invite` again.

## Join

On the other computer, paste the line:

```shell
gage join gage-eyJodWIiOnsiaWQiOiJjOTUyYTAxNDRiNTNjYzc2…
```

```text
Joined hub 95955962bb
```

The first computer says that the other one joined, and `gage hub invite` ends.

## Copy sessions

Still on the other computer, install the connector as a service and start it:

```shell
gage connector install --new
gage connector start
```

`--new` copies only what changes from now on. Use `--days N` to also copy the
last few days, or neither to copy everything.

The connector then starts each time you log in. See
[`gage connector`](commands/connector).

On a computer that joined, the connector does two jobs. It copies sessions, and
it carries every request from that computer to the hub. Agents there reach the
hub only while the connector runs.

## Check

On the hub's computer, list who joined:

```shell
gage hub sites
```

```text
╭────────────┬────────────┬──────────────────────────────────────╮
│ Name       │ Key        │ Site                                 │
├────────────┼────────────┼──────────────────────────────────────┤
│ ada@laptop │ 5dddae91b9 │ 9ac018ad-a0e8-4020-8224-aa450c70bc02 │
╰────────────┴────────────┴──────────────────────────────────────╯
```

On the other computer, check everything at once:

```shell
gage status
```

The Hub row says "Running on another computer".

## Give the hub to your agents

On the other computer:

```shell
gage mcp install
```

Start a new session there and ask about work you did on the first computer.

## Remove a computer

On the other computer, stop the connector and leave:

```shell
gage connector stop
gage leave
```

`gage leave` tells the hub. The hub takes the computer off its list and its
token stops working. The sessions it sent stay on the hub.

You can also remove a computer from the hub's side, as when you no longer have
it. Use the key that `gage hub sites` shows:

```shell
gage hub remove 5dddae91b9
```

## Computers on different networks

A computer on another network usually can't reach the hub's computer. The hub is
behind a home router or a firewall. A relay fixes this. It's a server that both
computers can reach, and it passes what one sends to the other.

**The relay can't read your sessions.** Everything is encrypted between the keys
of the two computers before it's sent.

### Use the gage.io relay

On the hub's computer, run:

```shell
gage hub relay login
```

This opens a browser. Log in and approve the hub. The hub then uses the gage.io
relay, and so does each computer you invite from then on.

If the hub runs in a terminal, restart it. A hub that runs as a service is
restarted for you.

Then invite and join as above. A computer that joined before you logged in keeps
reaching the hub directly. To have it use the relay, invite it again.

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

- To join a hub from a computer that runs one, stop and uninstall that hub
  first.
- To run a hub on a computer that joined one, run `gage leave` first.

Gage tells you when either applies.
