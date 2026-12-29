---
title: gage status
---

Show how Gage stands on this computer.

```shell
gage status
```

`gage status` shows in one box what [`gage hub status`](hub),
[`gage connector status`](connector), and [`gage mcp status`](mcp) each show.
Use it to check everything at once.

```text
╭─────────────────────────────────────────────╮
│       Gage is running without issues        │
│                                             │
│ ✓  Hub          Running                     │
│ ✓  Service      Installed, starts at login  │
│    Address      http://127.0.0.1:7433       │
│    Store        /home/ada/.gage/hub         │
│    Sessions     2569                        │
│    Disk         1.2 GB                      │
│                                             │
│ ✓  Connector    Running (as Hub)            │
│ ✓  Copying      Up to date (6 sessions)     │
│                                             │
│ ✓  MCP          http://127.0.0.1:7433/mcp   │
│ ✓  Claude Code  Installed                   │
│ ✓  Codex        Installed                   │
│                                             │
│    Site         ada@box                     │
│    Version      0.6.0                       │
╰─────────────────────────────────────────────╯
```

The box has four parts:

- **The hub.** On a computer that [joined](join) a hub, this is that hub.
- **The connector.** `Running (as Hub)` means the hub runs it.
- **MCP.** The address that agents use, and whether each agent has it.
- **This computer.** The name of the site, and the version of Gage.

Each row means what it means in the command it comes from. See those pages for
the values.

When something is wrong, the title is "Gage has a problem", the row says what,
and the command that fixes it is under the row:

```text
│ ✗  Connector    Not running                 │
│                                             │
│    To fix run:                              │
│    gage connector start                     │
```

The command ends with 1 when any part has a problem, so that a script can test
for it.
