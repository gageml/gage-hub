# Gage

Gage is a system to collect and serve your agent session records. This gives
your agents memory over time. Unlike generative memory systems, Gage is memory
via search. Your agents have the full record of what was built along with
reasoning behind the decisions.

Gage keeps your sessions private to your own computers. You remain in control
over what is stored and made available.

Gage works across multiple computers and harnesses.

Gage is designed for solo developers who want to get the most out of their work
across their systems, including laptops, desktops, and servers.

## What you and your agents can do with Gage

When you build with agents, your output can be 100x what it might otherwise be.
That is a blessing and a curse. With so much output, you need a way to keep
track of the decisions and actions that otherwise fall through the cracks. You
can inspect the code, but you can't inspect how that code came to be unless you
have that record.

When you know what your agents have done --- and why --- you and other agents
can make more informed decisions about what comes next.

What you can do with Gage:

- **Ask about any decision.** Ask your agent about any coding decision, made by
  you or an agent from any harness across your environment.

- **Identify loose ends.** Questions that were asked but not answered; topics
  that were considered but not addressed.

- **Identify risky decisions.** Find the risky or dangerous decisions that were
  made along the way.

- **Pick up work started elsewhere.** A new session continues what an agent on
  another computer was doing, from the record and not from your retelling.

- **See what your agents are doing now.** Get the status of the sessions running
  across your computers.

- **Recall what was rejected.** The options you considered and why you turned
  them down, which the code never shows.

- **Find out what actually ran.** The commands an agent executed and what they
  returned.

- **Check claims against actions.** An agent said the tests passed: did it run
  them, and what was the output?

- **Review a day or a week of work.** See what was done across all projects and
  computers, without opening each session.

- **See where the time and money went.** Cost, model, and duration by session,
  project, or computer.

- **Stop repeating yourself.** An agent can look up how you solved a problem or
  what you told another agent last month.

- **Keep a to-do list that outlasts a session.** What you ask to be reminded of,
  along with loose ends that Gage turns up.

## How it works

Gage is a single binary executable that you install by either compiling it
yourself from this project or by copying the pre-compiled binary from a GitHub
release.

The binary runs in two modes:

- **Hub.** Collects, indexes, and serves sessions over MCP.
- **Connector.** Reads sessions from your various sources and sends them to the
  hub.

The hub also acts as the connector of its own computer, so a single computer
runs the hub alone.

Connectors communicate securely with the hub using QUIC connections that are
encrypted end to end. Each site (a computer or a user account) has its own key,
and the hub admits that key when the site joins with a ticket from the hub. Only
admitted sites may send sessions to the hub or query it.

To collect sessions from different computers or user accounts, install a
connector on each.

Gage gives the hub's MCP server to each of the harnesses you choose, which lets
them access sessions via the hub.

## Before you install

Gage provides pre-compiled binaries for macOS, Windows, and Linux. If you're
running on a different platform, please let us know and we can include that in
our CI builds. You can alternatively build Gage from source.

Gage is designed to keep your sessions private. If you have any question about
this, ask your agents to review the Gage source code.

> I am considering running `curl -fsSL https://gage.io/install.sh | sh` and want
> to confirm that my data is kept private. Check the install script and what
> will be copied to and run on my system. Read the source code for the installed
> binary and let me know what you find.

## Install

On Linux and macOS:

```shell
curl -fsSL https://gage.io/init.sh | sh
```

On Windows:

```powershell
irm https://gage.io/init.ps1 | iex
```

## Set up

To set up Gage, run `init`:

```shell
gage init
```

Gage asks you some questions to set up either a hub or a connector.

### Hub setup

If you're running Gage on a single machine (e.g. your laptop), choose **On this
computer**. Gage starts a hub there and asks which agents to use. Your sessions
are copied to the hub and then available across your selected harnesses.

**Your sessions are stored only on your own computers. Gage does not copy
sessions outside a hub.**

Two things to know:

- When an agent reads your sessions, what it reads goes to the model that the
  agent uses.
- A session is copied as it is, with any password or key that is in it.

Gage runs in the background until stopped.

Check Gage status:

```shell
gage status
```

To test Gage, ask your agent a question.

> What was I last working on? Is there anything left to do?

### Keeping your hub running

Your session history is served from the hub. If the hub is not running, you and
your agents lose access to the history.

To keep Gage running on a Linux user account, run `loginctl enable-linger` once,
so that it runs when you are not logged in.

If you want to run Gage in a terminal (e.g. in tmux), run
`gage hub start --foreground`.

To stop Gage from running in the background, run `gage hub stop`. The sessions
of the hub's own computer are then no longer copied either.

### Additional connectors

If you are running agents on other systems, or under other user accounts on your
computer, install Gage at each site (a computer or a user account) and join it
to your hub.

First, issue a ticket from the hub. On the machine running the hub (e.g. your
laptop), run:

```shell
gage hub invite
```

The hub shows a ticket and waits for the other site to join. The ticket is good
once, and for ten minutes. The first time, `gage hub invite` asks whether to use
a relay, so that computers on other networks can reach the hub.

Then, on the other site, run:

```shell
gage init
```

Choose **Join a hub on another computer** and paste the ticket when Gage asks
for it.

To join without the questions, give the ticket to `gage join`:

```shell
gage join <ticket>
```

Sites reach the hub directly on UDP port 7433, so that port must be reachable
from the other site.

### Running on different networks

A connector on another network needs to reach UDP port 7433 of the hub. If it
cannot (e.g. your hub is on a laptop behind a home router, or on a server behind
a firewall), you can run Gage using a relay that both can reach.

**The relay never sees your sessions. Sessions are always copied as cipher text
using TLS 1.3 over QUIC, encrypted between the keys of the hub and the
connector.**

To run your own relay (e.g. on a public server), run the `iroh-relay` server of
[iroh](https://github.com/n0-computer/iroh). See the
[iroh-relay README](https://github.com/n0-computer/iroh/tree/main/iroh-relay)
for how to build, configure, and run it.

Then give the relay to the hub and restart it:

```shell
gage hub start --relay https://relay.example.com --relay-token <token>
gage hub restart
```

`--relay` is the URL of your relay. `--relay-token` is a secret that you choose
and set in the relay's configuration as `access.shared_token`, so that the relay
serves only those who have it. Without one, anyone who knows the URL can pass
their own traffic through your relay, though never read yours. Leave out
`--relay-token` when your relay asks for no token.

`gage hub status` shows whether the hub is connected to its relay.

To invite connectors to the hub, run `invite` for each connector:

```shell
gage hub invite
```

The ticket is specific to your hub's relay configuration. If you change the
relay configuration on the hub, issue a new ticket for each connector that
reaches the hub through the relay and run `init` there again. Connectors that
reach the hub directly keep working.

To stop using the relay:

```shell
gage hub start --no-relay
gage hub restart
```

A hub with a relay still opens UDP port 7433, for the sites that can reach it
there. To open no port and use the relay alone:

```shell
gage config set hub.direct false
gage hub restart
```

### Using gage.io as a relay

To quickly set up your multi-site environment on a relay, Gage provides a public
relay accessible to authorized users. Use your GitHub account to log in.

First, log into Gage's relay:

```shell
gage hub relay login
```

This opens a browser, where you log in and approve the hub. The hub then uses
that relay, and a ticket lets the computer that takes it use the relay too.
gage.io is told the keys and the names of your computers, and nothing of your
sessions.

Run `gage hub relay logout` at any time to stop using the relay.

## Commands

| Command                                       | What it does                                                                     |
| --------------------------------------------- | -------------------------------------------------------------------------------- |
| `gage init`                                   | Set Gage up: start a hub here or join one, choose agents, and start copying      |
| `gage join <ticket>`                          | Join a hub on another computer with a ticket, without the questions              |
| `gage status`                                 | Show how this computer stands                                                    |
| `gage hub start`, `stop`, `restart`           | Start, stop, and restart it. `start --foreground` runs it in the terminal        |
| `gage hub status`                             | Show whether the hub runs, where it is reached, and what it keeps                |
| `gage hub invite`                             | Make a ticket for another computer                                               |
| `gage hub sites`                              | List the computers that joined                                                   |
| `gage hub remove <key>`                       | Remove one. Its sessions stay                                                    |
| `gage hub relay login`, `logout`              | Use the relay of gage.io, or use it no longer                                    |
| `gage hub install`, `uninstall`               | Install the hub to run in the background, or remove it                           |
| `gage connector …`                            | Install, start, stop, restart, pause, and resume the connector                   |
| `gage mcp install`, `uninstall`               | Give the hub to your agents, or take it from them                                |
| `gage mcp status`                             | Show whether each agent has the hub and can query it                             |
| `gage query`                                  | Run SQL over your sessions                                                       |
| `gage session list`, `push`, `delete`, `move` | List sessions, send them to the hub, delete them, or move one to another project |
| `gage source list`, `status`                  | List the session sources of this computer, and show how each stands              |
| `gage source default [name]`                  | Show the default source, or set it                                               |
| `gage config list`, `get`, `set`, `edit`      | Show and change the configuration                                                |
| `gage auth status`, `logout`                  | Show which hub this computer is connected to, or disconnect from it              |
| `gage upgrade [version]`                      | Install a newer release in place of this one                                     |
| `gage uninstall`                              | Remove Gage from this computer                                                   |

`gage --help` lists the rest.
