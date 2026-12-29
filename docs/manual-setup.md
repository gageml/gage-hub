---
title: Manual setup
---

[`gage init`](commands/init) is useful for getting everything setup quickly. It
combines a number of steps to keep things simple.

If you'd like to setup Gage step-by-step, follow the steps below.

## The hub

A [_hub_](topics/hub) is the core of any Gage setup. The hub is where your
sessions are sent by connectors.

Once you've [installed Gage](install), start the hub. Run it in the foreground
so you can see its output.

```shell
gage hub start --foreground
```

In a separate terminal, check the hub status.

```shell
gage hub status
```

You should see the hub network listen address and store location.

## Sessions

Your next step is to send sessions to the hub. When the hub has sessions, you
can search them.

First, list sessions on the hub:

```shell
gage session list --hub
```

If you are using Gage for the first time, the hub doesn't have sessions.
Otherwise you may see sessions from a previous connector or push command.

List available sources:

```shell
gage source list
```

You can list the sessions for any of these by running:

```shell
gage session list --source <NAME>
```

You can omit `--source` for the default source.

Push some sessions to the hub. This command pushes your latest 5 sessions.

```shell
gage session push --limit 5
```

List hub sessions again:

```shell
gage session list --hub
```

You should see the sessions pushed from the previous command.

## Query

You can run SQL to query your sessions. You typically would run the queries
through your agent but this steps shows how you can run SQL yourself.

Start the Gage query REPL:

```shell
gage query
```

Run this command:

```sql
> select id, title, source from session limit 5;
```

To the REPL, type `\q` and press Enter or press Ctrl+D.

You can also run SQL directly in the terminal:

```shell
gage query "select type, count(type) from message group by type"
```

Refer to [Query](commands/query) for details on running queries in Gage.

## MCP

Gage is far more useful in the hands of your agent. Once Gage is installed as an
MCP server you'll find your session history is referenced as second nature, as
needed, in your sessions.

Each harness has its own MCP install path. You can execute each manually or use
`gage mcp install` from Gage.

First, check the status of Gage MCP on your system:

```shell
gage mcp status
```

If you haven't run `init` or otherwise installed Gage MCP, you will see issues.

Install Gage MCP for your sources:

```shell
gage mcp install
```

To check the status, run `gage mcp status` again.

Once Gage is installed for a harness, start a new session and ask about any
session that you pushed to the hub earlier.

> How many sessions are on the hub

> Find something in a session I might not know about

> I want to take up the work in the last session, what's next?

## Connector

So far you've copied sessions using `gage push`. When sessions are updated, you
need to run `gage push` again to copy the updates to the hub.

To automatically copy session changes, use a connector.

To illustrate, start a connector in the foreground:

```shell
gage connector start --foreground --new
```

The `--new` option ensures that only new or newly modified sessions are copied.
If you want to copy all sessions, omit this option. You can alternatively use
`--days N`, which copies sessions back `N` days.

With the connector running, create a new session or chat in an existing session
to see the updates as the history changes.

In another terminal, check the connector status:

```shell
gage connector status
```

You should see the connector running and up to date.

You can now ask your agents about the new session content without having to run
`gage push`.

## Hub as collector

The hub can be run as a collector so that you don't need to run two separate
processes.

To illustrate, stop the connector process by typing Ctrl+C in connector
terminal.

Similarly, stop the hub in its terminal by typing Ctrl+C.

Start the hub again with this command:

```shell
gage hub start --foreground --connector --new
```

This runs the hub in the foreground and configures it to also watch your session
sources for changes. Session changes are automatically added to the hub.

Include `--new` as with the connector to copy only new changes. If you want to
add all sessions to the hub, run without that option.

To verify, use an agent to query recent activity.
