---
title: Directory layout
---

Gage keeps everything for one user under a single directory, the _Gage home_.
This page shows what is in it.

## Gage home

The Gage home is `~/.gage`.

To use another directory, set `GAGE_HOME`:

```shell
GAGE_HOME=/tmp/gage-test gage hub start --foreground
```

Every command reads `GAGE_HOME`, so give it to each command that is to use that
home. A second home is a second, separate Gage: it is how you try something
without touching your own setup, and how you run two hubs on one computer.

## The hub

Everything that the hub of this computer keeps is under `hub` in the Gage home.
`gage hub start` creates it. A computer that has no hub has no `hub` directory.

What the hub keeps is sorted by what becomes of it:

| Directory  | What is in it                                   | If you lose it                      |
| ---------- | ----------------------------------------------- | ----------------------------------- |
| `config/`  | What you told the hub                           | You tell the hub again              |
| `data/`    | The record, which nothing else has              | It is gone                          |
| `secrets/` | Keys, and the secrets that the hub issued       | Your computers have to join again   |
| `cache/`   | What is made from the data                      | The hub makes it again              |
| `run/`     | What is so only while the hub runs              | Nothing: the hub writes it at start |

To back a hub up, copy `config`, `data`, and `secrets`. You can delete `cache`
at any time.

```text
~/.gage/hub/
├── config/
│   ├── listen.json          the address that the hub listens on
│   ├── app.json             the address of the pages of the hub
│   └── relay.json           the relay that the hub uses
├── data/
│   ├── sessions/<agent>/<session id>/
│   │   ├── attrs.json       what is known of the session
│   │   └── content/         the session, as its agent wrote it
│   ├── sites/               the computers that joined the hub
│   └── hub.db               your to-dos and labels
├── secrets/
│   ├── key                  the key of the hub
│   └── issued/              the secrets of the computers that the hub admitted
├── cache/
│   ├── index/               the index that queries run over
│   └── results/             the results of queries, for reading by the page
└── run/
    ├── listening.json       where the hub listens now
    ├── relayed.json         how the hub stands with its relay
    └── invites/             the tickets that were made and not yet used
```

Gage creates each directory and file when it first needs it.

:::note

So far the hub uses only `config/listen.json`. The rest is where each thing
goes when the hub has it.

:::

## `config/listen.json`

The address that the hub listens on, as in `"127.0.0.1:7433"`.

The hub writes this file once it is listening. It is read in two places:

- `gage hub start` listens at this address again when you give no `--listen`.
  So a hub that you started once with `--listen 127.0.0.1:8000` uses port 8000
  from then on, until you give `--listen` again.
- `gage hub status` asks the hub at this address.

When there is no such file, both use `127.0.0.1:7433`.

To go back to the default address, start the hub with
`--listen 127.0.0.1:7433`, or delete the file while the hub is stopped.
