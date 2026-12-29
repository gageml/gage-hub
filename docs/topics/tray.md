---
title: Tray
---

The tray is an icon that shows how Gage stands, with a menu to stop and start
it. It is in the system tray on Linux and Windows, and in the menu bar on macOS.

You don't need it. Gage runs in the background without it. It is there so that
you can see that Gage is running, and manage it, without opening a terminal.

## Turn it on

[`gage init`](../commands/init) asks:

```text
◆  Add Gage to your system tray?
│  ● Yes  / ○ No
```

On a computer that is already set up, run `gage init` and choose **Change
settings**. The Settings block shows the current answer as `Tray  On` or
`Tray  Off`.

The question is left out on a desktop that has no place for the icon, as on a
server.

You can also turn it on and off without `gage init`:

```shell
gage tray install
gage tray uninstall
```

See [`gage tray`](../commands/tray).

## The menu

```text
  Gage is running without issues
  Connected to hub d70a4108da (ada@desktop)
  Up to date (2566 sessions)
  ─────────────────────────────
  Stop Gage
  Restart Gage
  ─────────────────────────────
  Help
  Quit
```

The first lines say how Gage stands. They are not items to choose, and they
update by themselves.

- **Stop Gage** stops Gage in the background. The icon stays and says "Gage is
  stopped", with **Start Gage** in its place.
- **Restart Gage** stops Gage and starts it again.
- **Help** opens the docs in your browser.
- **Quit** removes the icon. See below.

While a command runs, the first line says so, as in "Stopping Gage…". If it
fails, the first line says why.

## Quit

The icon and Gage are separate. Quitting the tray does not have to stop Gage, so
**Quit** asks:

- **Quit** removes the icon. Gage keeps running.
- **Stop Gage and Quit** stops Gage, then removes the icon.
- **Cancel** does neither.

When Gage is already stopped, **Quit** asks nothing.

On a Linux desktop that has neither `zenity` nor `kdialog`, Gage can't show the
question. **Quit** then removes the icon and leaves Gage running.

## Get it back

The tray is in your applications as **Gage**. Open it to show the icon again, or
run `gage tray show`. It also starts when you log in.

## What it adds to your computer

| System  | What                                                                  |
| ------- | --------------------------------------------------------------------- |
| Linux   | `gage.desktop` in your applications and in autostart, and two icons   |
| macOS   | `Gage.app` in `~/Applications`, and a launchd agent                   |
| Windows | A **Gage** shortcut in the Start menu, and an entry in Startup        |

`gage tray uninstall`, turning the tray off in `gage init`, and
[`gage uninstall`](../commands/uninstall) each remove them.
