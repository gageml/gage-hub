---
title: gage uninstall
---

Take Gage off this computer.

```shell
gage uninstall [--yes]
```

`gage uninstall` says what it is about to do and asks you to confirm. Then it:

1. **Stops Gage.** It stops and removes the background service: the hub, or the
   connector on a computer that joined a hub.
2. **Leaves the hub.** A computer that joined a hub tells the hub, and the hub
   takes it off its list. The sessions it sent stay on the hub.
3. **Removes Gage from your agents.** Each agent that has the `gage` MCP server
   loses it. The agents and their other servers stay as they are.
4. **Removes the tray.** The icon goes, with its entry in your applications
   and in what starts at login.
5. **Removes the program.** On Windows it also takes the program's folder off
   your Path.

It ends with what it did:

```text
◇  Changes
│
│  Stopped copying sessions from this computer
│  Left hub d70a4108da (ada@desktop)
│  Removed Gage from Claude Code, Codex
│  Removed ~/.local/bin/gage
│
└  Gage is uninstalled
```

Your settings and session data in `~/.gage` are not deleted. Delete that folder
yourself if you want them gone. On a computer that ran a hub, it holds every
session the hub kept.

| Option        | What it does      |
| ------------- | ----------------- |
| `-y`, `--yes` | Skip confirmation |

If the hub or a connector runs in a terminal, `gage uninstall` asks you to stop
it there first.

If the hub can't be reached, this computer is uninstalled anyway, and the
command says that the hub still lists it. Run
[`gage hub remove`](hub#gage-hub-remove) on the hub's computer in that case.

To set Gage up again, [install](../install) it and run [`gage init`](init).
