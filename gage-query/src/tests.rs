use std::collections::BTreeSet;

use gage_store::query::Format;
use gage_store::sessions::ChangedSessions;
use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::index::VERSION;

const CLAUDE: &str = r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z","message":{"content":"Find the quokka"}}
{"type":"assistant","message":{"model":"m","content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"grep quokka"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"quokka.rs"}]}}
"#;
const PI: &str = r#"{"type":"session","id":"s"}
{"type":"message","message":{"role":"user","content":"Draw a wombat"}}
"#;

fn user(id: u64) -> User {
    User {
        id,
        login: "ada".to_string(),
    }
}

/// Have the store hold a session, as a push that sends it from
/// its start leaves it. Such a push begins another upload, which is how
/// content that was replaced is told from content that grew.
fn put(data: &TempDir, session_type: &str, content: &str, mtime: i64) {
    let sessions = data.path().join("data/sessions");
    let dir = sessions
        .join(session_type)
        .join(format!("{session_type}-id"));
    let pieces = dir.join("content");
    let _ignored = std::fs::remove_dir_all(&pieces);
    std::fs::create_dir_all(&pieces).unwrap();
    let attrs = json!({
        "session_type": session_type, "content_format": format!("{session_type}-jsonl 1"),
        "site": "box", "source": format!("{session_type}:/x"), "native_id": "native",
        "project": "-home-ada", "native_mtime": mtime, "native_size": content.len(),
        "generation": format!("upload-{mtime}"),
    });
    std::fs::write(dir.join("attrs.json"), attrs.to_string()).unwrap();
    let piece = zstd::encode_all(content.as_bytes(), 0).unwrap();
    let name = format!("{:012}-{:012}.zst", 0, content.len());
    std::fs::write(pieces.join(name), piece).unwrap();
}

/// An engine over a store with a Claude and a Pi session.
fn engine() -> (TempDir, Engine) {
    let data = tempfile::tempdir().unwrap();
    put(&data, "claude", CLAUDE, 1_797_308_809_008);
    put(&data, "pi", PI, 1_797_000_000_000);
    let store = Store::open(data.path()).unwrap();
    let engine = Engine::new(Arc::new(store));
    engine.update();
    (data, engine)
}

fn ask(engine: &Engine, sql: &str, format: Format) -> String {
    let (rows, note, _place) = engine.query(&user(1), sql).unwrap();
    assert_eq!(note, None);
    format::render(format, &rows).unwrap()
}

/// The rows of a result as CSV, without the header.
fn csv(sql: &str) -> String {
    rows(&ask(&engine().1, sql, Format::Csv))
}

/// A result as CSV without its header.
fn rows(csv: &str) -> String {
    let rows = csv.split_once('\n').map_or("", |(_, rows)| rows);
    rows.to_string()
}

fn error(engine: &Engine, sql: &str) -> String {
    match engine.query(&user(1), sql) {
        Err(QueryError::Query(error)) => error,
        result => panic!("{sql}: {result:?}"),
    }
}

#[test]
fn sessions_of_both_kinds_have_what_is_derived() {
    assert_eq!(
        csv(
            "SELECT session_type, title, model, message_count, is_empty, modified FROM session \
             ORDER BY modified"
        ),
        "pi,Draw a wombat,,1,0,2026-12-11T14:40:00.000Z\n\
         claude,Find the quokka,m,3,0,2026-12-15T04:26:49.008Z\n"
    );
    for since in ["2026-12-12", "2026-12-15 04:26:49", "2026-12-15T04:26:49Z"] {
        let sql = format!("SELECT count(*) FROM session WHERE modified > '{since}'");
        assert_eq!(csv(&sql), "1\n", "{since}");
    }
}

#[test]
fn raw_is_the_line_as_the_session_has_it() {
    let (data, engine) = engine();
    let ask = |sql: &str| rows(&ask(&engine, sql, Format::Csv));
    let first = CLAUDE.lines().next().unwrap();
    for (number, line) in (1..).zip(CLAUDE.lines()) {
        let of = format!("WHERE session_id = 'claude-id' AND line = {number}");
        for table in ["entry", "message"] {
            let raw = ask(&format!(
                "SELECT raw->>'type', length(raw) FROM {table} {of}"
            ));
            let kind = if number == 2 { "assistant" } else { "user" };
            assert_eq!(raw, format!("{kind},{}\n", line.len()), "{table} {number}");
        }
    }
    // In any order, and of every session at once
    let all = "SELECT group_concat(raw->>'type') FROM \
               (SELECT raw FROM entry ORDER BY session_id DESC, line DESC)";
    assert_eq!(ask(all), "\"message,session,user,assistant,user\"\n");
    // The database does not have the lines.
    let kept =
        "SELECT count(*), count(raw), sum(length) FROM _entry WHERE session_id = 'claude-id'";
    assert_eq!(ask(kept), format!("3,0,{}\n", CLAUDE.len() - 3));

    // A session that changed and is not read again yet has other lines.
    let other = format!("{{\"type\":\"user\"}}\n{}\n", first);
    put(&data, "claude", &other, 2);
    let raw = "SELECT line, raw FROM entry WHERE session_id = 'claude-id' ORDER BY line";
    assert_eq!(ask(raw), "1,\n2,\n3,\n");
    engine.store().mark_changed(1, ChangedSessions::Any);
    engine.update();
    let raw = "SELECT line, raw->>'type', length(raw) FROM entry \
               WHERE session_id = 'claude-id' ORDER BY line";
    assert_eq!(ask(raw), format!("1,user,15\n2,user,{}\n", first.len()));
}

#[test]
fn a_line_that_is_cut_off_has_what_stands_in_for_it_as_raw() {
    let (data, engine) = engine();
    put(&data, "claude", &format!("{CLAUDE}{{\"type\":\"us"), 2);
    engine.store().mark_changed(1, ChangedSessions::Any);
    engine.update();
    let raw = "SELECT type, raw->>'raw' = '{\"type\":\"us' FROM entry \
               WHERE session_id = 'claude-id' AND line = 4";
    assert_eq!(
        rows(&ask(&engine, raw, Format::Csv)),
        "$gage-invalid-entry,1\n"
    );
}

#[test]
fn messages_entries_and_tool_calls_join_on_session_and_line() {
    assert_eq!(
        csv(
            "SELECT s.session_type, m.type, m.subtype, e.type, m.raw = e.raw FROM session s \
             JOIN message m ON m.session_id = s.id \
             JOIN entry e ON e.session_id = m.session_id AND e.line = m.line \
             ORDER BY 1, m.line"
        ),
        "claude,user,text,user,1\nclaude,assistant,tool_use,assistant,1\n\
         claude,user,tool_result,user,1\npi,user,text,message,1\n"
    );
    assert_eq!(
        csv(
            "SELECT name, json_extract(input_raw, '$.command'), input_raw->>'command', output \
             FROM tool_use WHERE NOT is_error"
        ),
        "Bash,grep quokka,grep quokka,quokka.rs\n"
    );
}

#[test]
fn message_text_finds_marks_and_narrows() {
    assert_eq!(
        csv("SELECT line, snippet FROM message_text('quokka') ORDER BY line"),
        "1,Find the «quokka»\n2,\"Bash:\n  command: grep «quokka»\"\n3,«quokka».rs\n"
    );
    for filter in [
        "subtype = 'tool_result'",
        "subtype IN ('tool_result', 'none')",
        "type = 'user' AND subtype <> 'text'",
    ] {
        let sql = format!("SELECT line FROM message_text('quokka', 50) WHERE {filter} LIMIT 1");
        assert_eq!(csv(&sql), "3\n", "{filter}");
    }
    assert_eq!(
        csv(
            "SELECT s.title, count(*) AS hits, max(t.score) > 0 FROM message_text('quokka') t \
             JOIN session s ON s.id = t.session_id JOIN message m ON m.session_id = t.session_id \
             AND m.line = t.line GROUP BY s.id ORDER BY hits DESC"
        ),
        "Find the quokka,3,1\n"
    );
    let scores = "SELECT score FROM message_text('quokka grep')";
    assert_eq!(csv(scores), csv(&format!("{scores} ORDER BY score DESC")));
    assert_eq!(csv("SELECT line FROM message_text('secret')"), "");
    let (_data, engine) = engine();
    for (bad, why) in [
        ("message_text", "query must be text"),
        ("message_text('a', 0)", "positive integer"),
        ("message_text('\"')", "not closed"),
    ] {
        let error = error(&engine, &format!("SELECT * FROM {bad}"));
        assert!(error.contains(why), "{error}");
    }
}

#[test]
fn a_changed_session_is_read_again_and_a_deleted_one_is_gone() {
    let (data, engine) = engine();
    let count = |word: &str| {
        let sql = format!("SELECT count(*) AS n FROM message_text('{word}')");
        ask(&engine, &sql, Format::Csv)
    };
    assert_eq!((&*count("wombat"), &*count("numbat")), ("n\n1\n", "n\n0\n"));
    put(&data, "pi", &PI.replace("wombat", "numbat"), 5);
    engine.store().mark_changed(1, ChangedSessions::Any);
    engine.update();
    assert_eq!((&*count("wombat"), &*count("numbat")), ("n\n0\n", "n\n1\n"));

    let pi = data.path().join("data/sessions/pi/pi-id");
    std::fs::remove_dir_all(pi).unwrap();
    engine.store().mark_changed(1, ChangedSessions::Any);
    engine.update();
    assert_eq!(count("numbat"), "n\n0\n");
    let sql = "SELECT count(*) AS n FROM message";
    assert_eq!(ask(&engine, sql, Format::Csv), "n\n3\n");

    // The last sessions that go are gone from the index too.
    std::fs::remove_dir_all(data.path().join("data/sessions")).unwrap();
    engine.store().mark_changed(1, ChangedSessions::Any);
    engine.update();
    assert_eq!(ask(&engine, sql, Format::Csv), "n\n0\n");
}

#[test]
fn what_is_added_to_a_session_is_read_without_what_it_had() {
    const MORE: &str = r#"{"type":"assistant","message":{"model":"m","content":[{"type":"tool_use","id":"t2","name":"Bash","input":{"command":"ls"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":"numbat.rs"}]}}
{"type":"assistant","message":{"model":"m","content":[{"type":"text","text":"It is a numbat"}]}}
"#;
    let tables = |engine: &Engine| {
        let queries = [
            "SELECT * FROM session",
            "SELECT session_id, line, uuid, type, subtype, timestamp FROM entry ORDER BY line",
            "SELECT session_id, line, type, subtype, text FROM message ORDER BY line",
            "SELECT * FROM tool_use ORDER BY line",
            "SELECT line FROM message_text('numbat OR quokka') ORDER BY line",
        ];
        queries.map(|sql| ask(engine, sql, Format::Csv))
    };
    let whole = format!("{CLAUDE}{MORE}");
    let at_once = tempfile::tempdir().unwrap();
    put(&at_once, "claude", &whole, 2);
    let expected = Engine::new(Arc::new(Store::open(at_once.path()).unwrap()));
    expected.update();

    let data = tempfile::tempdir().unwrap();
    put(&data, "claude", CLAUDE, 1);
    let engine = Engine::new(Arc::new(Store::open(data.path()).unwrap()));
    engine.update();
    // The session grows by a piece that ends in the middle of a line, and
    // then by the rest. What it had cannot be read again: were it read, the
    // update would fail.
    let dir = data.path().join("data/sessions/claude/claude-id");
    let first = format!("{:012}-{:012}.zst", 0, CLAUDE.len());
    std::fs::write(dir.join("content").join(first), "not what was sent").unwrap();
    let cut = CLAUDE.len() + MORE.len() / 2;
    for (start, end) in [(CLAUDE.len(), cut), (cut, whole.len())] {
        let piece = zstd::encode_all(&whole.as_bytes()[start..end], 0).unwrap();
        let name = format!("{start:012}-{end:012}.zst");
        std::fs::write(dir.join("content").join(name), piece).unwrap();
        let mut attrs: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("attrs.json")).unwrap()).unwrap();
        attrs["native_size"] = json!(end);
        attrs["native_mtime"] = json!(2);
        std::fs::write(dir.join("attrs.json"), attrs.to_string()).unwrap();
        engine.store().mark_changed(1, ChangedSessions::Any);
        engine.update();
    }
    assert_eq!(tables(&engine), tables(&expected));
}

#[test]
fn only_the_sessions_that_a_change_names_are_looked_at() {
    let (data, engine) = engine();
    let change = |session_type: &str| {
        let name = (session_type.to_string(), format!("{session_type}-id"));
        ChangedSessions::Named(BTreeSet::from([name]))
    };
    let count = |word: &str| {
        let sql = format!("SELECT count(*) FROM message_text('{word}')");
        rows(&ask(&engine, &sql, Format::Csv))
    };
    put(&data, "pi", &PI.replace("wombat", "numbat"), 5);
    put(&data, "claude", &CLAUDE.replace("quokka", "dugong"), 5);
    engine.store().mark_changed(1, change("pi"));
    engine.update();
    assert_eq!((&*count("numbat"), &*count("dugong")), ("1\n", "0\n"));
    engine.store().mark_changed(1, change("claude"));
    engine.update();
    assert_eq!((&*count("numbat"), &*count("dugong")), ("1\n", "3\n"));

    // One that is gone has all looked at, so it is gone from here too.
    std::fs::remove_dir_all(data.path().join("data/sessions/pi/pi-id")).unwrap();
    engine.store().mark_changed(1, change("pi"));
    engine.update();
    assert_eq!((&*count("numbat"), &*count("dugong")), ("0\n", "3\n"));
}

#[test]
fn a_database_that_is_new_gets_all_sessions_whatever_the_change_names() {
    let (data, engine) = engine();
    std::fs::remove_dir_all(data.path().join("cache/index")).unwrap();
    let name = ("pi".to_string(), "pi-id".to_string());
    let change = ChangedSessions::Named(BTreeSet::from([name]));
    engine.store().mark_changed(1, change);
    engine.update();
    let sql = "SELECT count(*) FROM session";
    assert_eq!(rows(&ask(&engine, sql, Format::Csv)), "2\n");
}

#[test]
fn a_result_says_when_sessions_are_not_indexed_yet() {
    let data = tempfile::tempdir().unwrap();
    put(&data, "pi", PI, 1);
    let store = Store::open(data.path()).unwrap();
    let engine = Engine::new(Arc::new(store));
    let sql = "SELECT id FROM session";
    let (rows, note, _place) = engine.query(&user(1), sql).unwrap();
    assert_eq!(rows.rows.len(), 0);
    assert!(note.unwrap().contains("1 sessions were still"));
    engine.update();
    let (rows, note, _place) = engine.query(&user(1), sql).unwrap();
    assert_eq!((rows.rows.len(), note), (1, None));
}

#[test]
fn a_session_that_cannot_be_read_is_listed_with_the_reason() {
    let (data, engine) = engine();
    put(&data, "codex", "{}", 1);
    engine.store().mark_changed(1, ChangedSessions::Any);
    engine.update();
    let sql = "SELECT title, json_extract(summary, '$.read_error') AS why FROM session \
               WHERE session_type = 'codex'";
    assert_eq!(
        ask(&engine, sql, Format::Csv),
        "title,why\n,this server cannot index the content format codex-jsonl 1\n"
    );
}

#[test]
fn each_format_renders() {
    let sql = "SELECT session_type AS t, 1 AS n, NULL AS none FROM session ORDER BY t";
    let (_data, engine) = engine();
    let text = |format| ask(&engine, sql, format);
    assert_eq!(
        text(Format::Table),
        "+--------+---+------+\n| t      | n | none |\n+--------+---+------+\n\
         | claude | 1 |      |\n| pi     | 1 |      |\n+--------+---+------+\n"
    );
    assert_eq!(
        text(Format::Yaml),
        "t: claude\nn: 1\nnone: null\n---\nt: pi\nn: 1\nnone: null\n"
    );
    assert_eq!(
        text(Format::Json),
        "[{\"t\":\"claude\",\"n\":1,\"none\":null},{\"t\":\"pi\",\"n\":1,\"none\":null}]\n"
    );
    let none = "SELECT id FROM session WHERE id = 'none'";
    assert_eq!(ask(&engine, none, Format::Table), "");
    assert_eq!(ask(&engine, none, Format::Json), "[]\n");
    assert_eq!(csv("SELECT 1 AS a, 2 AS a"), "1,2\n");
}

#[test]
fn help_is_read_by_topic_and_describes_every_session_column() {
    let (_data, engine) = engine();
    for topic in help_topics() {
        let sql = format!("SELECT full FROM help WHERE topic = '{}'", topic.topic);
        let (rows, _, _) = engine.query(&user(1), &sql).unwrap();
        assert_eq!(rows.rows.len(), 1);
    }
    let topic = help_topics()
        .iter()
        .find(|t| t.topic == "session_tables")
        .unwrap();
    let columns = csv("SELECT name FROM pragma_table_info('session')");
    assert!(columns.lines().count() > 10);
    for column in columns.lines() {
        assert!(topic.full.contains(&format!("\n{column} ")), "{column}");
    }
    for table in ["entry", "message", "tool_use"] {
        assert!(topic.full.contains(&format!("\n{table} has one row")));
        let columns = csv(&format!("SELECT name FROM pragma_table_info('{table}')"));
        assert!(columns.lines().count() > 5);
        for column in columns.lines() {
            assert!(topic.full.contains(column), "{table}.{column}");
        }
    }
}

#[test]
fn nothing_but_reading_the_tables_is_allowed() {
    let (data, engine) = engine();
    let other = data.path().join(format!("cache/index/{VERSION}.db"));
    assert!(other.exists());
    for sql in [
        "CREATE TABLE t AS SELECT * FROM session",
        "CREATE TEMP TABLE t (a)",
        "DROP TABLE session",
        "INSERT INTO session SELECT * FROM session",
        "DELETE FROM session",
        &format!("ATTACH '{}' AS other", other.display()),
        "VACUUM INTO '/tmp/gage-query-should-not-exist'",
        "PRAGMA journal_mode = delete",
        "SELECT load_extension('x')",
        "BEGIN",
    ] {
        let error = error(&engine, sql);
        assert!(error.contains("only reading"), "{sql}: {error}");
    }
    assert!(error(&engine, "SELECT 1; SELECT 2").contains("one statement"));
    assert!(error(&engine, "SELECT nope FROM session").contains("no such column: nope"));
}

#[test]
fn a_query_that_runs_too_long_is_stopped() {
    let (data, _engine) = engine();
    let path = data.path().join(format!("cache/index/{VERSION}.db"));
    let limit = std::time::Duration::from_millis(100);
    let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) \
                   SELECT count(*) FROM n";
    match Reader::new(&path, limit).run(endless) {
        Err(Refused::Query(error)) => assert!(error.contains("ran too long"), "{error}"),
        result => panic!("{result:?}"),
    }
}

fn refused(engine: &Engine, user_id: u64, sql: &str) -> String {
    match engine.query(&user(user_id), sql) {
        Err(QueryError::Limit(error)) => error,
        result => panic!("{sql}: {result:?}"),
    }
}

#[test]
fn a_query_that_needs_more_than_is_allowed_is_refused() {
    let (_data, engine) = engine();
    // A query that would take far more memory than is allowed: eight values
    // of 250 MB.
    let long = "printf('%.*c', 250000000, 'x')";
    let sql = format!("SELECT {}", [long; 8].join(", "));
    assert!(refused(&engine, 1, &sql).contains("a value of the query is over 64 MB"));
    let sql =
        "SELECT group_concat(printf('%.*c', 40000000, 'x')) FROM (SELECT 1 UNION ALL SELECT 2)";
    assert!(refused(&engine, 1, sql).contains("a value of the query is over 64 MB"));
    // Each value is allowed, and the three together are not.
    let sql = format!("SELECT {}", ["printf('%.*c', 30000000, 'x')"; 3].join(", "));
    assert!(refused(&engine, 1, &sql).contains("the result is over 64 MB"));

    let pattern = "%a".repeat(600);
    let sql = format!("SELECT count(*) FROM session WHERE title LIKE '{pattern}'");
    assert!(error(&engine, &sql).contains("LIKE or GLOB pattern too complex"));
    let sql = format!("SELECT {}", ["1"; 600].join(", "));
    assert!(error(&engine, &sql).contains("too many columns"));
}

#[test]
fn only_so_many_queries_run_at_once() {
    let (_data, mut engine) = engine();
    engine.start_wait = std::time::Duration::ZERO;
    let held: Vec<_> = (0..gate::MAX_USER_QUERIES)
        .map(|_| engine.query(&user(1), "SELECT 1").unwrap())
        .collect();
    // A place is kept for as long as the result is.
    assert_eq!(engine.queries(), gate::MAX_USER_QUERIES);
    let error = refused(&engine, 1, "SELECT 1");
    assert!(error.contains("4 of your queries are running"), "{error}");

    let others: Vec<_> = (0..gate::MAX_QUERIES - gate::MAX_USER_QUERIES)
        .map(|_| engine.query(&user(2), "SELECT 1").unwrap())
        .collect();
    let error = refused(&engine, 3, "SELECT 1");
    assert!(error.contains("the server is running 8 queries"), "{error}");

    drop(held);
    drop(others);
    assert_eq!(engine.queries(), 0);
    engine.query(&user(1), "SELECT 1").unwrap();
}

#[test]
fn titles_are_of_the_sessions_asked_for() {
    let (_data, engine) = engine();
    let ids = ["claude-id", "none"];
    let titles = engine.titles(1, &ids).unwrap();
    assert_eq!(titles.len(), 1);
    assert_eq!(titles.get("claude-id").unwrap(), "Find the quokka");
}

#[test]
fn sessions_match_by_title_and_by_the_words_said() {
    let (_data, engine, id) = talk();
    for text in [
        "QUOKKA",
        "find the",
        "rottn isl",
        "island rottnest",
        "  quokka  ",
    ] {
        let found = engine.matching(1, text).unwrap();
        assert!(found.contains(&id), "{text}");
    }
    // Every word must be there, from its start, and marks are not words.
    for text in [
        "rottnest numbat",
        "ottnest",
        "numbat",
        "%",
        "\"",
        "-",
        "quokka AND",
    ] {
        let found = engine.matching(1, text).unwrap();
        assert!(found.is_empty(), "{text}");
    }
}

/// A session where each of the two says something, with thinking, a tool
/// call that failed, and a note between.
const TALK: &str = r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z","message":{"content":"Find the Quokka"}}
{"type":"assistant","message":{"model":"m","content":[{"type":"thinking","thinking":"Where do quokkas live?"}]}}
{"type":"assistant","message":{"model":"m","content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"grep 100%\n  here","description":"Look for it"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","is_error":true,"content":"no wombat.rs"}]}}
{"type":"system","subtype":"api_error","content":"The API was busy"}
{"type":"assistant","message":{"model":"m","content":[{"type":"text","text":"It is on Rottnest Island."}]}}
"#;

fn talk() -> (TempDir, Engine, String) {
    let data = tempfile::tempdir().unwrap();
    put(&data, "claude", TALK, 1);
    let store = Store::open(data.path()).unwrap();
    let engine = Engine::new(Arc::new(store));
    engine.update();
    (data, engine, "claude-id".to_string())
}

/// The kinds of the items of a part, with a `+` when another part follows.
fn kinds(part: &Part) -> String {
    let kinds: Vec<&str> = part.items.iter().map(|item| item.kind.as_str()).collect();
    kinds.join(" ") + if part.next.is_some() { " +" } else { "" }
}

#[test]
fn a_conversation_is_what_was_said_and_more_when_asked_for() {
    let (_data, engine, id) = talk();
    let all = Ask {
        session_id: &id,
        tools: true,
        thinking: true,
        notes: true,
        limit: 10,
        ..Ask::default()
    };
    let read = |ask: &Ask| engine.conversation(1, ask).unwrap().unwrap();

    let part = read(&Ask {
        session_id: &id,
        limit: 10,
        ..Ask::default()
    });
    assert_eq!(kinds(&part), "user assistant");
    assert_eq!(part.total, Some(2));
    let first = part.items.first().unwrap();
    assert_eq!(first.text, "Find the Quokka");
    assert_eq!(first.timestamp.as_deref(), Some("2026-01-01T00:00:00.000Z"));

    let part = read(&all);
    assert_eq!(kinds(&part), "user thinking tool note assistant");
    let labels: String = part.items.iter().map(|item| item.label.as_str()).collect();
    assert_eq!(labels, "system api error");
    let tool = part
        .items
        .iter()
        .find_map(|item| item.tools.first())
        .unwrap();
    assert_eq!(
        (tool.name.as_str(), tool.summary.as_str()),
        ("Bash", "Look for it")
    );
    assert!(tool.is_error && tool.has_result);

    // A part at a time, from either end.
    let part = read(&Ask { limit: 2, ..all });
    assert_eq!(kinds(&part), "user thinking +");
    assert_eq!(part.total, Some(5));
    let part = read(&Ask {
        limit: 2,
        after: part.next,
        ..all
    });
    assert_eq!((kinds(&part).as_str(), part.total), ("tool note +", None));
    let part = read(&Ask {
        limit: 2,
        newest_first: true,
        ..all
    });
    assert_eq!(kinds(&part), "assistant note +");
    let part = read(&Ask {
        limit: 9,
        newest_first: true,
        after: part.next,
        ..all
    });
    assert_eq!(kinds(&part), "tool thinking user");

    // Text is found whatever its case, in a message or in what a tool gave,
    // and the marks of a pattern are text.
    for (query, found) in [
        ("quokka", "user thinking"),
        ("WOMBAT", "tool"),
        ("100%", "tool"),
        ("10_%", ""),
        ("numbat", ""),
    ] {
        let part = read(&Ask { query, ..all });
        assert_eq!(kinds(&part), found, "{query}");
        assert_eq!(part.total, Some(part.items.len() as i64), "{query}");
    }

    assert!(
        engine
            .conversation(
                1,
                &Ask {
                    session_id: "none",
                    ..all
                }
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_tool_call_has_its_arguments_and_its_output() {
    let (_data, engine, id) = talk();
    let call = engine.tool_call(1, &id, "t").unwrap().unwrap();
    assert_eq!(call.name, "Bash");
    let command = ("command".to_string(), "grep 100%\n  here".to_string());
    assert!(call.input.contains(&command), "{:?}", call.input);
    assert_eq!(call.output.as_deref(), Some("no wombat.rs"));
    assert!(call.is_error);
    assert_eq!(call.cut, 0);
    assert!(engine.tool_call(1, &id, "none").unwrap().is_none());
}
