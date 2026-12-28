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
