---
title: gage query
---

Run SQL over the sessions in the hub.

```shell
gage query [OPTIONS] [SQL]...
```

The hub indexes each session when it arrives. You can query a session a moment
after you push it.

## Run a query

Pass the SQL as an argument:

```shell
gage query "select count(*) from session"
```

```text
+----------+
| count(*) |
+----------+
| 5        |
+----------+
```

List your latest sessions:

```shell
gage query "select substr(id, 1, 8) id, session_type, title from session order by modified desc limit 5"
```

Search text:

```shell
gage query "select session_id, line, snippet from message_text('refactor cache') limit 10"
```

The hub has to be running. See [`gage hub start`](hub).

| Option                    | What it does                                              |
| ------------------------- | --------------------------------------------------------- |
| `-f`, `--format <FORMAT>` | Print rows as `table`, `csv`, `json`, `ndjson`, or `yaml` |
| `--timing`                | Show how long each query took                             |

## Use the prompt

Run `gage query` with no SQL to open a prompt:

```text
Type SQL followed by ; or \? for help
gage>
```

End each statement with `;`. These commands also work at the prompt:

| Command             | What it does                |
| ------------------- | --------------------------- |
| `\d`                | List the tables             |
| `\d <table>`        | Show the columns of a table |
| `\format <format>`  | Change the output format    |
| `\timing [on\|off]` | Turn timings on or off      |
| `\?`                | Show help                   |
| `\q`                | Quit                        |

## Tables

| Table      | What it has                                    |
| ---------- | ---------------------------------------------- |
| `session`  | One row for each session                       |
| `message`  | What the user and the agent said, and tool use |
| `entry`    | Every line of every session                    |
| `tool_use` | Each tool call with its input and its result   |
| `help`     | Notes on the tables and on the SQL you can use |

`message_text('words')` searches the text of every message.

The `help` table describes the rest:

```shell
gage query "select topic, short from help"
gage query "select full from help where topic = 'session_tables'"
```

## Limits

- Queries are read only --- sessions cannot be modified
- Queries are capped at 30 seconds
- SQL variant is SQLite
