---
title: gage tray
---

Manage the Gage icon in the system tray, or in the menu bar on macOS.

The icon says how Gage stands, with a menu to stop and start it. Gage runs in
the background with or without it. See [Tray](../topics/tray) for the menu.

## `gage tray install`

Add Gage to your system tray.

```shell
gage tray install
```

```text
Gage is in your system tray
```

This adds Gage to your applications and to what starts when you log in, and
shows the icon. [`gage init`](init) asks the same thing as one of its questions.

On a desktop that has no place for the icon, as on a server, the command says
so and changes nothing.

## `gage tray uninstall`

Remove Gage from your system tray.

```shell
gage tray uninstall
```

This removes the icon, and Gage from your applications and from what starts
when you log in. Gage keeps running in the background.

## `gage tray show`

Show the icon.

```shell
gage tray show [--foreground]
```

Use it to get the icon back after you quit it. Opening **Gage** from your
applications does the same.

| Option               | What it does                              |
| -------------------- | ----------------------------------------- |
| `-f`, `--foreground` | Run in this terminal until it is quit     |

`--foreground` is what your desktop runs when you log in. Run it yourself to
see why an icon does not show.

On macOS, install the tray first.

## `gage tray quit`

Remove the icon.

```shell
gage tray quit
```

```text
Gage is removed from your system tray. It keeps running in the background.
```

It asks nothing, and it does not stop Gage. To stop Gage, use
[`gage hub stop`](hub) or [`gage connector stop`](connector). The icon is back
at your next login, or with `gage tray show`.
