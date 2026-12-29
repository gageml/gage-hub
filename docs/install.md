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
