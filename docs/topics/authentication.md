---
title: Authentication
---

The hub authenticates every request with a token. A request without a valid
token gets a `401` and nothing else.

## How it works

The hub issues a token to this computer the first time it starts. You don't have
to do anything.

- **Your computer keeps the token.** It's in
  `~/.gage/connector/secrets/credential.json`. Only your user account can read
  that file.
- **The hub keeps a hash of the token.** It's in `~/.gage/hub/secrets/issued/`.
  The hub can check a token with the hash, but the hash can't be turned back
  into the token.

Every `gage` command that talks to the hub reads the token and sends it with the
request.

## What it protects

For requests over HTTP the hub listens on `127.0.0.1`, so nothing on your
network can reach it that way. The token protects against what's on your own
computer:

- **Other user accounts.** They can reach the hub's port, but they can't read
  your token.
- **Web pages in your browser.** A page can send requests to `127.0.0.1`, but it
  has no token.

A program that runs as you can read your token. It can also read your agents'
session files directly, so the hub doesn't expose anything new to it.

## File permissions

Only your user account can read `~/.gage/hub` and `~/.gage/connector`. Gage sets
this each time the hub starts.

## If the hub refuses your token

```text
gage query: http://127.0.0.1:7433 does not take the token of this computer
```

Stop the hub and start it again:

```shell
gage hub start --foreground
```

The hub issues a new token when it starts and this computer has none that it
accepts.

`gage hub status` also tells you when the hub is running but refuses the token.

## Don't open the hub to your network

The token is sent in plain HTTP. On `127.0.0.1` it never leaves your computer.
If you start the hub with `--listen` on a network address, anyone on that
network who can see the traffic can read the token and your sessions.

## Other computers

A hub that only its own computer uses listens on `127.0.0.1` and nowhere else.

When you run [`gage hub invite`](../commands/hub), the hub opens a UDP port on
every address of its computer, for the computer that you invite. The port has
the same number as the hub's address, 7433 unless you changed it. It stays open
while an invite is good or a computer has joined. When you remove the last
computer, the hub closes it.

Each computer has a key, and the hub knows a computer by it:

- **The hub answers only the keys of computers that joined.** Any other gets a
  refusal and nothing else.
- **A computer joins with a ticket.** `gage hub invite` makes one. It is good
  once, and for ten minutes.
- **Everything sent between the two is encrypted.**

A computer that joined also gets a token, and sends it with each request as this
computer does.

`gage hub remove` on the hub's computer, or `gage leave` on the other one, makes
the hub stop answering that computer. Its token stops working too. The sessions
that the computer sent stay on the hub unless you ask for them to be deleted.

A site is one computer. The hub refuses a ticket from a computer that says it is
a site that another computer already joined as.
