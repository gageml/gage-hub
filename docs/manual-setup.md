---
title: Manual setup
---

[`gage init`](commands/init) is useful for getting everything setup quickly. It
combines a number of steps to keep things simple.

If you'd like to setup Gage step-by-step, follow the steps below.

## The hub

A [_hub_](topics/hub) is the core of any Gage setup. The hub is where your
sessions are sent by collectors.

Once you've [installed Gage](install), start the hub. Run it in the foreground
so you can see it's output.

```shell
gage hub start --foreground
```

In a separate terminal, check the hub status.

```shell
gage hub status
```

You should see the hub network listen address and store location.
