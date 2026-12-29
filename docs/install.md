---
title: Install
---

To install Gage and set it up in one step, run:

```shell
curl -fsSL https://gage.io/init.sh | sh
```

This finds the pre-compiled binary for Gage, installs it on your system, and
starts [`gage init`](commands/init), which asks a few questions and gets Gage
running.

To install the program alone, run:

```shell
curl -fsSL https://gage.io/install.sh | sh
```

From there you can run `gage` commands, `gage init` among them.

```shell
gage --version
```

## Upgrade

Run [`gage upgrade`](commands/upgrade):

```shell
gage upgrade
```

It downloads the latest release, checks it, and installs it in place of the
program you ran. You can also run either install command again, which does the
same.

On a computer that is already set up, Gage is still running in the background
as the earlier version.

**The init command** says so and asks before it restarts anything:

```text
┌  Gage 0.6.1 is installed
│
●  This computer is connected to hub d70a4108da (ada@desktop)
│
●  Gage 0.6.0 is running in the background. It keeps running until it is
│  restarted.
│
◆  Restart Gage now to use the new version?
│  ● Yes  / ○ No
```

- **Yes** restarts Gage as the new version.
- **No** changes nothing. Gage keeps running as the earlier version until you
  restart it or log in again.

**The install command** only replaces the program, and asks nothing. Use it in
a script, and restart Gage yourself:

```shell
gage hub restart
```

On a computer that joined a hub, that is `gage connector restart`.
