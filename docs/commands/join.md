---
title: gage join
---

Use a hub that runs on another computer, with `gage join`. Stop using it with
[`gage leave`](#gage-leave).

## `gage join`

```shell
gage join <TICKET>
```

You don't write this command yourself. Run [`gage hub invite`](hub) on the
computer with the hub. It shows the whole command, with the ticket in it. Copy
it and run it on the other computer.

[`gage init`](init) does this and the steps after it in one go. It asks for the
same line and then sets up the connector and your agents. Use `gage join` when
you want to do each step yourself, or in a script.

```text
Joined hub 95955962bb
Use 'gage connector install' and then 'gage connector start' to copy the sessions of this computer.
```

A ticket is good once, and for ten minutes.

After you join, every command on this computer uses that hub. So do your agents,
once you run [`gage mcp install`](mcp).

### What to run next

Install the connector as a service and start it. It copies the sessions of this
computer to the hub:

```shell
gage connector install
gage connector start
```

On a joined computer the connector does a second job. It carries every request
from this computer to the hub. Your agents reach the hub only while the
connector runs, which is why it runs as a service.

See [`gage connector`](connector).

A command such as `gage query` works without a connector. It reaches the hub
itself for as long as it runs.

### How the two computers talk

Each computer has a key. The hub answers only the keys of computers that joined,
and everything sent between the two is encrypted.

This computer has to be able to reach the hub's computer at one of its
addresses, on the UDP port with the same number as the hub's address. That is
7433 unless you changed it with `--listen`. Two computers on one network can.
So can two user accounts on one computer.

### When the hub does not answer

`gage join` says "the hub did not answer" when this computer can't reach the
hub. Most often the two are on different networks, or a firewall is in the way.

On the hub's computer, run `gage hub invite` again and answer **No, or not
sure** when it asks whether the other computer is always on the same network.
The hub then uses a relay, and the new ticket carries it. Run the new command
here.

See [Topologies](../topologies).

### Join again

Run `gage hub invite` on the hub's computer and run the new command here. Do
this when the hub removed this computer, when it can no longer reach the hub, or
when you want to move to another hub. Joining again replaces the earlier join.

### A computer that runs a hub

A computer uses one hub. If this computer runs a hub of its own, `gage join`
says so. Stop and uninstall that hub first.

To go the other way, and run a hub on a computer that joined one, run
`gage leave` first. `gage hub start` tells you when this applies.

## `gage leave`

Stop using the hub that this computer joined.

```shell
gage leave
```

```text
Left hub 95955962bb
```

Stop the connector first. `gage leave` says so when one runs.

`gage leave` tells the hub. The hub takes this computer off its list, and the
token it issued to this computer stops working. The sessions that this computer
sent stay on the hub.

If the hub can't be reached, this computer leaves anyway, and the command says
that the hub still lists it:

```text
Left hub 95955962bb
The hub was not told: the hub did not answer: timeout: global
It still lists this computer. Use 'gage hub remove' there to remove it.
```

Run [`gage hub remove`](hub) on the hub's computer in that case.

If you gave the hub to your agents here, run `gage mcp uninstall` as well.
