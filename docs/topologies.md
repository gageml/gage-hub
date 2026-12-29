---
title: Topologies
---

Gage has one hub and any number of computers that use it. How those computers
reach the hub depends on where they are. This page shows each layout and what
to answer in [`gage init`](commands/init) and
[`gage hub invite`](commands/hub#gage-hub-invite) to get it.

In every layout, what two computers send each other is encrypted between their
keys. A relay passes it along and can't read it.

## One computer

The hub and your agents are on the same computer. Nothing leaves it.

```text
┌─ your computer ─────────────┐
│  agents ──► connector ──►   │
│                        hub  │
└─────────────────────────────┘
```

**Set up:** run `gage init` and choose **Start a hub on this computer**.

## Several computers on one network

The other computers reach the hub directly, as at home or in one office.

```text
┌─ desktop ──────┐         ┌─ laptop ───────┐
│  hub           │◄────────│  connector     │
│                │  direct │  agents        │
└────────────────┘         └────────────────┘
        same network
```

**Set up:**

1. On the laptop, run `gage init` and choose **Join a hub on another
   computer**.
2. On the desktop, run `gage hub invite` and answer **Yes** when it asks whether
   the other computer is always on the same network.
3. Paste the line that it shows into `gage init` on the laptop.

The hub opens a UDP port for the laptop, 7433 unless you changed it. If a
firewall runs on the hub's computer, allow UDP on that port.

## Computers on different networks

A computer on another network usually can't reach the hub's computer, which is
behind a router or a firewall. Both connect to a relay instead. They move to a
direct link when they find that they can.

```text
┌─ desktop ──────┐                      ┌─ server ───────┐
│  hub           │──►  ┌─────────┐  ◄───│  connector     │
│                │     │  relay  │      │  agents        │
└────────────────┘     └─────────┘      └────────────────┘
   home network                            another network
```

**Set up:** as above, but answer **No, or not sure** in `gage hub invite`. It
opens a browser to log the hub in to the gage.io relay, and then shows the line
to paste.

To use a relay of your own, see
[Use your own relay](add-computers#use-your-own-relay).

## A computer that moves

A laptop that is sometimes at home and sometimes not needs the relay for the
times it is away. At home it still uses the direct link, so the relay costs
nothing there.

```text
at home:   laptop ───────────────► hub     direct
away:      laptop ───► relay ◄──── hub     through the relay
```

**Set up:** answer **No, or not sure** in `gage hub invite`. This is the reason
to pick that answer whenever you are unsure.

A laptop that joined directly and then leaves the network loses the hub. To fix
it, run `gage hub invite` on the hub again, answer **No, or not sure**, and
paste the new line into `gage init` or run it on the laptop. Joining again
replaces the earlier join, and nothing has to be undone.

## A hub that opens no port

A hub can take every computer through the relay alone, as on a server that only
allows the ports it lists. This is slower than a direct link.

```text
laptop ───► relay ◄──── hub     no open port on the hub
```

**Set up:** give the hub a relay, then set `hub.direct` to `false`. See
[Use the relay alone](commands/hub#use-the-relay-alone).

## Two user accounts on one computer

Each account has its own Gage. One runs the hub, and the other joins it as
another computer would. They reach each other directly.

**Set up:** as for several computers on one network.

## When a computer can't reach the hub

`gage init` and `gage join` say "the hub did not answer". The usual causes:

| Cause                                         | Fix                                                        |
| --------------------------------------------- | ---------------------------------------------------------- |
| The computers are on different networks       | Invite again and answer **No, or not sure**                |
| A firewall on the hub's computer blocks UDP   | Allow UDP on the hub's port, or invite again with a relay  |
| The hub is not running                        | Run `gage hub status` on the hub's computer                |
| The ticket is older than ten minutes, or used | Run `gage hub invite` again                                |

In `gage init` you paste the new ticket at the same prompt. Nothing has to be
run again on the joining computer.
