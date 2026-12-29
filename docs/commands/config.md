---
title: gage config
---

Show or change the Gage config.

The config file is `~/.gage/config.toml`, or `config.toml` in the directory that
`GAGE_HOME` names. Gage works without one.

The hub and the connector read the config when they start. After a change, run
`gage hub restart`, or `gage connector restart` on a computer that joined a hub.

## `gage config list`

List every setting that has a value.

```shell
gage config list
```

```text
connect.sources = "all"
hub.connector = true
hub.direct = true
site.name = "ada@box"
```

A setting that the file doesn't set shows its default.

## `gage config get`

Show one value.

```shell
gage config get site.name
```

```text
ada@box
```

The name is dotted, as `gage config list` prints it. A string prints without
quotes. Any other value prints as it is in the file.

## `gage config set`

Set one value.

```shell
gage config set site.name ada@laptop
```

Gage writes the value and prints it. The rest of the file stays as it is,
comments included.

The settings are:

| Setting                   | What it is                                                     |
| ------------------------- | -------------------------------------------------------------- |
| `site.name`               | What this site is called. Default: your user and computer name |
| `hub.connector`           | Whether the hub runs a connector: `true` or `false`            |
| `hub.direct`              | Whether the hub opens a port for other computers. Default: `true` |
| `connect.sources`         | The sources to copy: `all`, or a list of names                 |
| `connect.since`           | Only copy sessions that changed since this time                |
| `connect.include`         | Only copy sessions that ran in these directories, or below one |
| `connect.exclude`         | Don't copy sessions that ran in these directories, or below one |
| `connect.projects`        | Only copy sessions that ran in exactly these directories       |
| `source.<name>`           | A source that you name, as `claude:~/work/.claude`             |

Give a list as it is written in the file, or give its one member:

```shell
gage config set connect.sources '["claude", "codex"]'
gage config set connect.exclude ~/scratch
```

Gage checks the value before it writes. If the name is not a setting, or the
value doesn't fit, it says so and changes nothing.

## `gage config edit`

Open the config file in your editor.

```shell
gage config edit
```

Gage creates the file if it isn't there.

Gage uses the editor that `VISUAL` names, or `EDITOR` when `VISUAL` isn't set. If
neither is set it uses `vi`. To use an editor that needs an option to wait for
you, include the option:

```shell
EDITOR="code --wait" gage config edit
```

When you close the editor, Gage reads the file. If it can't, it says what is
wrong, so that you find out now and not when the hub starts.

See [Directory layout](../reference/directory-layout) for where the file is.
