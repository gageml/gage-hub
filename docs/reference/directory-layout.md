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

## Layout

```text
~/.gage/
├── config.toml    what you chose: your sources, and the name of this site
├── hub/           what the hub of this computer keeps
└── connector/     what Gage keeps to read and send the sessions of this computer
```

Gage creates each directory and file when it first needs it. You write
`config.toml` yourself, and Gage works without one.

What the hub and the connector keep is sorted by what becomes of it:

| Directory  | What is in it                             | If you lose it                      |
| ---------- | ----------------------------------------- | ----------------------------------- |
| `config/`  | What you told Gage                        | You tell it again                   |
| `data/`    | The record, which nothing else has        | It is gone                          |
| `secrets/` | Keys and tokens                           | Restart the hub to issue a new token |
| `cache/`   | What is made from the data                | Gage makes it again                 |
| `run/`     | What is so only while the hub runs        | Nothing: the hub writes it at start |

To back a hub up, copy `config`, `data`, and `secrets`. You can delete a `cache`
at any time.

Only your user account can read `hub` and `connector`.

## The hub

Everything that the hub of this computer keeps is under `hub`. `gage hub start`
creates it. A computer that has no hub has no `hub` directory.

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
│   ├── own-site.json        the hub's own computer as a site, when the hub runs a connector
│   └── hub.db               your to-dos and labels
├── secrets/
│   ├── key                  the key of the hub
│   ├── account.json         the login of the hub at gage.io, for the relay
│   └── issued/              a hash of each token that the hub issued
├── cache/
│   ├── index/               the index that queries run over
│   └── results/             the results of queries, for reading by the page
└── run/
    ├── hub.log              what a hub that runs as a service logs (macOS, Windows)
    ├── hub.pid              the process id of a hub that runs as a service (Windows)
    ├── listening.json       where the hub listens now
    ├── relayed.json         how the hub stands with its relay
    ├── reports/             what the connector of each site last said
    └── invites/             the tickets that were made and not yet used
```

:::note

So far the hub uses `config/listen.json`, `data/sessions/`, `secrets/issued/`,
`cache/index/`, `cache/results/`, and `run/hub.log`. For the computers that
[join](../commands/join) it uses `secrets/key`, `data/sites/`,
`run/listening.json`, and `run/invites/`. With a relay it also uses
`config/relay.json`, `run/relayed.json`, and `secrets/account.json`.
The rest is where each thing goes when the hub has it.

:::

## The connector

The connector is the part of Gage that reads the sessions of this computer and
sends them to the hub. What it keeps is under `connector`. A command that reads
or sends sessions creates it.

```text
~/.gage/connector/
├── config/
│   └── hub.json             the hub on another computer that this one joined
├── data/
│   ├── site-id              what this site is known by, whatever it is called
│   └── query-history        what you typed at the `gage query` prompt
├── secrets/
│   ├── key                  the key of this computer, for a hub that it joined
│   └── credential.json      the token that the hub issued to this computer
├── cache/
│   └── summaries/           the title and the size of each session that was listed
└── run/
    ├── lock                 held by the connector while it runs
    ├── connector.log        what a connector that runs as a service logs (macOS, Windows)
    ├── connector.pid        the process id of a connector that runs as a service (Windows)
    ├── tray.lock            held by the tray while it is shown
    ├── tray.pid             the process id of the tray
    └── activity.json        what the connector is doing, for `gage connector status`
```

The hub knows a computer by its `site-id`, which is made once. So you can give
the site another name, under `[site]` in `config.toml`, and its sessions on the
hub stay its own.

## `data/sessions/`

A session is kept in a directory named for its id, under the agent that it is
of, as in `data/sessions/claude/13e88f4f-4334-470c-872e-ccecfbc1de3a/`.

`attrs.json` has what the connector said of the session: the site and the source
that it came from, its project, its size, and when it last changed.

`content/` has the session in pieces, each compressed, and named for the bytes
of the session that it holds, as in `000000000000-000000457124.zst`. The pieces
in order are the session exactly as its agent wrote it.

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
