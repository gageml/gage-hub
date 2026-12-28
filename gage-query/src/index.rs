//! The database of one user's sessions.
//!
//! All of it is made from the sessions in the store, so it can be deleted
//! at any time and is then made again. Its tables are what a query reads.
//! A name that starts with an underscore is for this crate alone.

use std::cmp::Ordering;
use std::fs;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat};
use gage_session::{Entry, Grown, Raw, Session, Summary, ToolUse};
use gage_store::sessions::Held;
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, Transaction, params};
use serde_json::json;

use crate::help::help_topics;

/// The version of what the database holds, which is in the name of its
/// file. Raise it with any change to [`SCHEMA`] or to what is written, and
/// every database is made again under the new name.
pub const VERSION: u32 = 7;

/// The largest session that is read, in bytes. What is read of a session is
/// held in memory until all of it is written.
const MAX_SESSION: u64 = 128 * 1024 * 1024;

/// How many times reading a session may be cut off before the session is
/// taken to be what ends the process. A restart of the server can cut off
/// one that is good.
const MAX_ATTEMPTS: u32 = 2;

/// How long the end of an attempt waits for SQLite to have memory, which is
/// a little longer than a query may hold it.
const MEMORY_WAIT: Duration = Duration::from_secs(45);

/// Small columns come before large ones, since SQLite reads through a row
/// to reach a column.
const SCHEMA: &str = r#"
CREATE TABLE session (
    id TEXT PRIMARY KEY,
    title TEXT,
    project TEXT NOT NULL,
    modified TEXT COLLATE time,
    site TEXT NOT NULL,
    session_type TEXT NOT NULL,
    content_format TEXT NOT NULL,
    size INTEGER NOT NULL,
    source TEXT NOT NULL,
    model TEXT,
    message_count INTEGER,
    line_count INTEGER,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cached_tokens INTEGER,
    cost_usd REAL,
    is_empty INTEGER,
    summary TEXT NOT NULL
);
-- A line is not copied here. It is read from the session, which has it at
-- start and with length bytes. raw is what stands in for a line that the
-- session does not have as an entry, and is else NULL.
CREATE TABLE _entry (
    session_id TEXT NOT NULL,
    line INTEGER NOT NULL,
    uuid TEXT,
    type TEXT NOT NULL,
    subtype TEXT,
    timestamp TEXT COLLATE time,
    start INTEGER,
    length INTEGER,
    raw TEXT,
    UNIQUE (session_id, line)
);
-- The line is read only when a query names raw.
CREATE VIEW entry AS
    SELECT session_id, line, uuid, type, subtype, timestamp,
        coalesce(raw, _line(session_id, start, length)) AS raw
    FROM _entry;
CREATE TABLE _message (
    id INTEGER PRIMARY KEY,
    session_id TEXT NOT NULL,
    line INTEGER NOT NULL,
    uuid TEXT,
    type TEXT NOT NULL,
    subtype TEXT NOT NULL,
    timestamp TEXT COLLATE time,
    ide_tags TEXT,
    text TEXT NOT NULL,
    UNIQUE (session_id, line)
);
-- The outer join costs nothing when a query does not name raw.
CREATE VIEW message AS
    SELECT m.session_id, m.line, m.uuid, m.type, m.subtype, m.timestamp, m.ide_tags, m.text,
        coalesce(e.raw, _line(e.session_id, e.start, e.length)) AS raw
    FROM _message m LEFT JOIN _entry e ON e.session_id = m.session_id AND e.line = m.line;
CREATE VIRTUAL TABLE _message_fts USING fts5 (text, content = '_message', content_rowid = 'id');
CREATE TABLE tool_use (
    session_id TEXT NOT NULL,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    line INTEGER NOT NULL,
    uuid TEXT,
    timestamp TEXT COLLATE time,
    result_line INTEGER,
    result_uuid TEXT,
    result_timestamp TEXT COLLATE time,
    is_error INTEGER,
    input_raw TEXT NOT NULL,
    output TEXT,
    result_raw TEXT
);
CREATE INDEX _tool_use_session ON tool_use (session_id, line);
CREATE TABLE help (topic TEXT PRIMARY KEY, short TEXT NOT NULL, full TEXT NOT NULL);
-- What each session was when it was read, which tells whether it changed.
CREATE TABLE _read (session_id TEXT PRIMARY KEY, held TEXT NOT NULL);
-- How many times a read of a session as it was then began and did not end.
CREATE TABLE _attempt (session_id TEXT PRIMARY KEY, held TEXT NOT NULL, count INTEGER NOT NULL);
"#;

/// The directory of a user's databases, under all that is kept for them.
fn index_dir(user_dir: &Path) -> PathBuf {
    user_dir.join("index")
}

/// The database to query. While one of a new version is first made, that is
/// the one of the version before.
pub fn path_to_read(user_dir: &Path) -> io::Result<Option<PathBuf>> {
    let mut found = versions(user_dir)?;
    found.sort();
    let complete = found.iter().rev().find(|(_, path)| is_complete(path));
    Ok(complete.or(found.last()).map(|(_, path)| path.clone()))
}

fn versions(user_dir: &Path) -> io::Result<Vec<(u32, PathBuf)>> {
    let entries = match fs::read_dir(index_dir(user_dir)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let version = path
            .file_name()
            .and_then(|name| name.to_str()?.strip_suffix(".db")?.parse().ok());
        found.extend(version.map(|version| (version, path)));
    }
    Ok(found)
}

/// Whether every session the user had was read into this database once.
fn is_complete(path: &Path) -> bool {
    let flag = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|db| db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0)));
    flag.is_ok_and(|flag| flag == 1)
}

/// Writes the database of one user.
pub struct Index {
    db: Connection,
    user_dir: PathBuf,
}

impl Index {
    /// The user's database, which is created when missing.
    pub fn open(user_dir: &Path) -> Result<Self, String> {
        let dir = index_dir(user_dir);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let open = || {
            let mut db = Connection::open(dir.join(format!("{VERSION}.db")))?;
            add_collation(&db)?;
            // Lets queries read while this writes.
            db.pragma_update(None, "journal_mode", "wal")?;
            db.pragma_update(None, "synchronous", "normal")?;
            let has_schema = db
                .query_row("SELECT 1 FROM sqlite_schema LIMIT 1", [], |_| Ok(()))
                .optional()?
                .is_some();
            if !has_schema {
                let tx = db.transaction()?;
                tx.execute_batch(SCHEMA)?;
                tx.commit()?;
            }
            // The text can change when nothing else does.
            let tx = db.transaction()?;
            tx.execute("DELETE FROM help", [])?;
            for help in help_topics() {
                tx.execute(
                    "INSERT INTO help VALUES (?, ?, ?)",
                    [help.topic, help.short, help.full],
                )?;
            }
            tx.commit()?;
            Ok(db)
        };
        Ok(Self {
            db: open().map_err(|e: rusqlite::Error| e.to_string())?,
            user_dir: user_dir.to_path_buf(),
        })
    }

    /// Whether every session the user had was read into this database once.
    pub fn is_complete(&self) -> Result<bool, String> {
        self.db
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .map(|flag| flag == 1)
            .map_err(|e| e.to_string())
    }

    /// Those of `held` that are not in the database as they are now.
    pub fn changed<'a>(&self, held: &'a [Held]) -> Result<Vec<&'a Held>, String> {
        let mut read = self
            .db
            .prepare("SELECT 1 FROM _read WHERE session_id = ? AND held = ?")
            .map_err(|e| e.to_string())?;
        let mut changed = Vec::new();
        for session in held {
            let is_read = read
                .exists([&session.id, &state(session)])
                .map_err(|e| e.to_string())?;
            if !is_read {
                changed.push(session);
            }
        }
        Ok(changed)
    }

    /// Remove what is in the database of a session that is not in `held`.
    pub fn retain(&mut self, held: &[Held]) -> rusqlite::Result<()> {
        let ids: std::collections::HashSet<&str> = held.iter().map(|h| h.id.as_str()).collect();
        let read: Vec<String> = self
            .db
            .prepare("SELECT session_id FROM _read UNION SELECT session_id FROM _attempt")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for id in read.iter().filter(|id| !ids.contains(id.as_str())) {
            let tx = self.db.transaction()?;
            remove(&tx, id)?;
            tx.commit()?;
        }
        Ok(())
    }

    /// Put a session in the database in place of what it has of it. A
    /// session that cannot be read is listed with the reason.
    ///
    /// A read that runs out of memory ends the process, and nothing can be
    /// noted then. So each attempt is noted before it begins.
    pub fn update(&mut self, session: &Held, content: impl io::Read) -> rusqlite::Result<()> {
        let format = &session.attrs.content_format;
        self.update_read(session, || {
            gage_session::read(format, BufReader::new(content))
        })
    }

    /// As [`Index::update`], with `read` giving what the content of the
    /// session holds. It is not called for a session that is not read.
    pub fn update_read(
        &mut self,
        session: &Held,
        read: impl FnOnce() -> Result<Session, String>,
    ) -> rusqlite::Result<()> {
        let cut_off = self.begin_attempt(session)?;
        let updated = self.read_and_write(session, read, cut_off);
        if updated.is_err() {
            self.end_attempt(&session.id)?;
        }
        updated
    }

    /// Add what a session `grown` by to what the database has of it, which
    /// is the session as `before` says it: what [`state`] gave when the
    /// database was last written for it. Returns whether that is what the
    /// database has. It is left as it is otherwise, and the session is then
    /// to be read whole.
    ///
    /// Nothing is read here, so no attempt is noted.
    pub fn append(
        &mut self,
        session: &Held,
        before: &str,
        grown: &Grown,
    ) -> rusqlite::Result<bool> {
        let tx = self.db.transaction()?;
        let is_before = tx
            .prepare_cached("SELECT 1 FROM _read WHERE session_id = ? AND held = ?")?
            .exists([session.id.as_str(), before])?;
        if !is_before {
            return Ok(false);
        }
        let (id, from) = (&session.id, grown.first_line);
        tx.prepare_cached(
            "INSERT INTO _message_fts (_message_fts, rowid, text) \
             SELECT 'delete', id, text FROM _message WHERE session_id = ? AND line >= ?",
        )?
        .execute(params![id, from])?;
        for sql in [
            "DELETE FROM _message WHERE session_id = ? AND line >= ?",
            "DELETE FROM _entry WHERE session_id = ? AND line >= ?",
            "DELETE FROM tool_use WHERE session_id = ? AND line >= ?",
        ] {
            tx.prepare_cached(sql)?.execute(params![id, from])?;
        }
        remove_whole(&tx, id)?;
        insert_session(&tx, session, Some(&grown.summary), &json!(grown.summary))?;
        insert_rows(&tx, id, &grown.entries, &grown.tool_uses, from)?;
        tx.prepare_cached("INSERT INTO _read VALUES (?, ?)")?
            .execute([id, &state(session)])?;
        tx.commit()?;
        Ok(true)
    }

    /// Note that an attempt ended, so that it does not count.
    ///
    /// SQLite's memory has a limit for the whole server, which a query can
    /// take up for as long as it may run. An attempt that fails for that is
    /// likely to find no memory for this either, and two attempts left as
    /// they are would have a good session not tried again. So this waits
    /// for the memory.
    fn end_attempt(&self, session_id: &str) -> rusqlite::Result<()> {
        let started = Instant::now();
        loop {
            let ended = self.db.execute(
                "UPDATE _attempt SET count = count - 1 WHERE session_id = ?",
                [session_id],
            );
            match ended {
                Err(e)
                    if e.sqlite_error_code() == Some(ErrorCode::OutOfMemory)
                        && started.elapsed() < MEMORY_WAIT =>
                {
                    thread::sleep(Duration::from_secs(1));
                }
                ended => return ended.map(|_| ()),
            }
        }
    }

    /// Note that a read of a session begins. Returns how many reads of it,
    /// as it is now, were cut off before.
    fn begin_attempt(&self, session: &Held) -> rusqlite::Result<u32> {
        let count: u32 = self.db.query_row(
            "INSERT INTO _attempt VALUES (?, ?, 1) ON CONFLICT (session_id) DO UPDATE SET \
             count = iif(held = excluded.held, count + 1, 1), held = excluded.held \
             RETURNING count",
            [&session.id, &state(session)],
            |row| row.get(0),
        )?;
        Ok(count.saturating_sub(1))
    }

    fn read_and_write(
        &mut self,
        session: &Held,
        read: impl FnOnce() -> Result<Session, String>,
        cut_off: u32,
    ) -> rusqlite::Result<()> {
        let read = if session.size > MAX_SESSION {
            Err(format!(
                "the session has {} bytes, and the limit is {MAX_SESSION}",
                session.size
            ))
        } else if cut_off >= MAX_ATTEMPTS {
            Err(format!("session read cut off {cut_off} times; not retried"))
        } else {
            read()
        };
        let tx = self.db.transaction()?;
        match &read {
            Ok(read) => {
                let from = match grown_from(&tx, session)? {
                    Some(line) => {
                        remove_from(&tx, &session.id, line)?;
                        line
                    }
                    None => {
                        remove(&tx, &session.id)?;
                        0
                    }
                };
                insert_session(&tx, session, Some(&read.summary), &json!(read.summary))?;
                insert_rows(&tx, &session.id, &read.entries, &read.tool_uses, from)?;
            }
            Err(why) => {
                remove(&tx, &session.id)?;
                insert_session(&tx, session, None, &json!({ "read_error": why }))?;
            }
        }
        tx.prepare_cached("INSERT INTO _read VALUES (?, ?)")?
            .execute([&session.id, &state(session)])?;
        tx.commit()?;
        if let Err(reason) = read {
            tracing::warn!(id = session.id, reason, "a session cannot be read");
        }
        Ok(())
    }

    /// Note that the database has every session, and remove those of
    /// earlier versions.
    pub fn complete(&self) -> Result<(), String> {
        self.db
            .pragma_update(None, "user_version", 1)
            .map_err(|e| e.to_string())?;
        for (version, path) in versions(&self.user_dir).map_err(|e| e.to_string())? {
            if version != VERSION {
                for suffix in ["", "-wal", "-shm"] {
                    let mut name = path.clone().into_os_string();
                    name.push(suffix);
                    match fs::remove_file(name) {
                        Err(e) if e.kind() != io::ErrorKind::NotFound => {
                            return Err(e.to_string());
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }
}

/// All that says what a session is now, with its size.
pub fn state(session: &Held) -> String {
    let mut state = json!(session);
    if !session.generation.is_empty()
        && let Some(state) = state.as_object_mut()
    {
        state.insert("generation".to_string(), json!(session.generation));
    }
    state.to_string()
}

/// The formats in which a session that grew has every line that it had,
/// and each of those lines says what it said. In `antigravity-jsonl 1`,
/// `gemini-jsonl 1`, and `opencode-jsonl 1` a later line can change what an
/// earlier one says.
const GROWS_BY_LINES: [&str; 6] = [
    "claude-jsonl 1",
    "codex-rollout 1",
    "copilot-events 1",
    "cursor-jsonl 1",
    "grok-updates 1",
    "pi-jsonl 1",
];

/// The last line that the database has of `session`, when the session is
/// what the database has of it with more at the end. Only that line and
/// what follows it are then written, which is what keeps up with a session
/// that an agent is writing. The last line is written again because it can
/// have been cut off where the content ended then.
///
/// `None` is a session that is new, that was sent again from its start, or
/// that could not be read before, and all of it is written.
fn grown_from(tx: &Transaction, session: &Held) -> rusqlite::Result<Option<u32>> {
    if !GROWS_BY_LINES.contains(&session.attrs.content_format.as_str()) {
        return Ok(None);
    }
    let read = tx
        .prepare_cached(
            "SELECT r.held, (SELECT max(line) FROM _entry WHERE session_id = r.session_id) \
             FROM _read r JOIN session s ON s.id = r.session_id \
             WHERE r.session_id = ? AND json_extract(s.summary, '$.read_error') IS NULL",
        )?
        .query_row([&session.id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<u32>>(1)?))
        })
        .optional()?;
    let Some((before, Some(line))) = read else {
        return Ok(None);
    };
    let Ok(before) = serde_json::from_str::<serde_json::Value>(&before) else {
        return Ok(None);
    };
    let text = |key: &str| before.get(key).and_then(serde_json::Value::as_str);
    let is_start = text("generation").unwrap_or_default() == session.generation
        && text("content_format") == Some(session.attrs.content_format.as_str())
        && before
            .get("size")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|size| size <= session.size);
    Ok(is_start.then_some(line))
}

/// Remove what the database has of a session from `line` on, and what it
/// says of the session as a whole. A tool call stays when it is before
/// `line` and so is its result.
fn remove_from(tx: &Transaction, id: &str, line: u32) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT INTO _message_fts (_message_fts, rowid, text) \
         SELECT 'delete', id, text FROM _message WHERE session_id = ? AND line >= ?",
    )?
    .execute(params![id, line])?;
    for sql in [
        "DELETE FROM _message WHERE session_id = ?1 AND line >= ?2",
        "DELETE FROM _entry WHERE session_id = ?1 AND line >= ?2",
        "DELETE FROM tool_use WHERE session_id = ?1 \
         AND (line >= ?2 OR result_line IS NULL OR result_line >= ?2)",
    ] {
        tx.prepare_cached(sql)?.execute(params![id, line])?;
    }
    remove_whole(tx, id)
}

/// Remove what the database says of a session as a whole, which is
/// written again with each change to it.
fn remove_whole(tx: &Transaction, id: &str) -> rusqlite::Result<()> {
    for sql in [
        "DELETE FROM session WHERE id = ?",
        "DELETE FROM _read WHERE session_id = ?",
        "DELETE FROM _attempt WHERE session_id = ?",
    ] {
        tx.prepare_cached(sql)?.execute([id])?;
    }
    Ok(())
}

fn remove(tx: &Transaction, id: &str) -> rusqlite::Result<()> {
    // The text index has no text of its own, so it is told what to remove.
    tx.prepare_cached(
        "INSERT INTO _message_fts (_message_fts, rowid, text) \
         SELECT 'delete', id, text FROM _message WHERE session_id = ?",
    )?
    .execute([id])?;
    for sql in [
        "DELETE FROM _message WHERE session_id = ?",
        "DELETE FROM _entry WHERE session_id = ?",
        "DELETE FROM tool_use WHERE session_id = ?",
        "DELETE FROM session WHERE id = ?",
        "DELETE FROM _read WHERE session_id = ?",
        "DELETE FROM _attempt WHERE session_id = ?",
    ] {
        tx.prepare_cached(sql)?.execute([id])?;
    }
    Ok(())
}

fn insert_session(
    tx: &Transaction,
    session: &Held,
    summary: Option<&Summary>,
    json: &serde_json::Value,
) -> rusqlite::Result<()> {
    let attrs = &session.attrs;
    tx.prepare_cached(
        "INSERT INTO session VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )?
    .execute(params![
        session.id,
        summary.and_then(|s| s.title.as_deref()),
        attrs.project,
        time(Some(attrs.native_mtime)),
        attrs.site,
        attrs.session_type,
        attrs.content_format,
        session.size as i64,
        attrs.source,
        summary.and_then(|s| s.model.as_deref()),
        summary.map(|s| s.message_count),
        summary.map(|s| s.line_count),
        summary.map(|s| s.input_tokens),
        summary.map(|s| s.output_tokens),
        summary.map(|s| s.cached_tokens),
        summary.and_then(|s| s.cost_usd),
        summary.map(|s| s.is_empty),
        json.to_string(),
    ])?;
    Ok(())
}

/// Write those of `entries` that are from the line `from` on, and those of
/// `tool_uses` that are there or whose result is, or that have none yet.
/// These are what [`remove_from`] removes.
fn insert_rows(
    tx: &Transaction,
    id: &str,
    entries: &[Entry],
    tool_uses: &[ToolUse],
    from: u32,
) -> rusqlite::Result<()> {
    let mut entry = tx.prepare_cached("INSERT INTO _entry VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)")?;
    let mut message =
        tx.prepare_cached("INSERT INTO _message VALUES (NULL, ?, ?, ?, ?, ?, ?, ?, ?)")?;
    let mut text = tx.prepare_cached("INSERT INTO _message_fts (rowid, text) VALUES (?, ?)")?;
    let mut tool_use =
        tx.prepare_cached("INSERT INTO tool_use VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")?;
    let mut replaced =
        tx.prepare_cached("DELETE FROM tool_use WHERE session_id = ? AND id = ? AND line = ?")?;
    for e in entries.iter().filter(|e| e.line >= from) {
        let at = time(e.timestamp);
        let (start, length, raw) = match &e.raw {
            Raw::Line { start, length } => (Some(*start as i64), Some(*length), None),
            Raw::Invalid(raw) => (None, None, Some(raw)),
        };
        entry.execute(params![
            id,
            e.line,
            e.uuid,
            e.entry_type,
            e.subtype,
            at,
            start,
            length,
            raw
        ])?;
        if let Some(m) = &e.message {
            let row = message.insert(params![
                id,
                e.line,
                e.uuid,
                m.message_type,
                m.subtype,
                at,
                m.ide_tags,
                m.text
            ])?;
            text.execute(params![row, m.text])?;
        }
    }
    for t in tool_uses {
        let result = t.result.as_ref();
        if t.line < from && result.is_some_and(|r| r.line < from) {
            continue;
        }
        // A later line can give a call another result than it had.
        if t.line < from {
            replaced.execute(params![id, t.id, t.line])?;
        }
        tool_use.execute(params![
            id,
            t.id,
            t.name,
            t.line,
            t.uuid,
            time(t.timestamp),
            result.map(|r| r.line),
            result.and_then(|r| r.uuid.as_deref()),
            time(result.and_then(|r| r.timestamp)),
            result.map(|r| r.is_error),
            t.input_raw,
            result.map(|r| r.output.as_str()),
            result.and_then(|r| r.raw.as_deref()),
        ])?;
    }
    Ok(())
}

/// UNIX milliseconds as the text that SQLite's date functions read.
fn time(millis: Option<i64>) -> Option<String> {
    DateTime::from_timestamp_millis(millis?).map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Add the `time` collation, which every connection to the database needs.
///
/// SQLite compares times as text. Its own functions put a space where ISO
/// 8601 has a `T`, and a query can leave out the `Z`. Compared as they are,
/// two times of one day would then be in the wrong order.
pub fn add_collation(db: &Connection) -> rusqlite::Result<()> {
    db.create_collation("time", compare_times)
}

fn compare_times(a: &str, b: &str) -> Ordering {
    let plain = |time: &'_ str| -> Vec<u8> {
        let time = time.trim_end_matches('Z');
        time.bytes()
            .map(|b| if b == b'T' { b' ' } else { b })
            .collect()
    };
    plain(a).cmp(&plain(b))
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use gage_store::sessions::Attrs;

    use super::*;

    const LINE: &str = r#"{"type":"user","message":{"content":"Find the quokka"}}"#;

    fn held(size: u64) -> Held {
        Held {
            generation: String::new(),
            id: "x".to_string(),
            size,
            attrs: Attrs {
                session_type: "claude".to_string(),
                content_format: "claude-jsonl 1".to_string(),
                site: "box".to_string(),
                site_id: String::new(),
                source: "claude:/x".to_string(),
                native_id: "x".to_string(),
                project: "p".to_string(),
                native_mtime: 1,
                native_size: size,
                cursor: None,
            },
        }
    }

    /// Content whose reading never returns, as when the process ends.
    struct Fatal;

    impl io::Read for Fatal {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("the process ends");
        }
    }

    /// The title of the one session, and why it cannot be read.
    fn listed(index: &Index) -> (Option<String>, Option<String>) {
        let sql = "SELECT title, json_extract(summary, '$.read_error') FROM session";
        let row = |row: &rusqlite::Row| Ok((row.get(0)?, row.get(1)?));
        index.db.query_row(sql, [], row).unwrap()
    }

    fn cut_off(user: &Path, session: &Held) {
        let mut index = Index::open(user).unwrap();
        let read = AssertUnwindSafe(|| index.update(session, Fatal));
        assert!(catch_unwind(read).is_err());
        let index = Index::open(user).unwrap();
        let all = std::slice::from_ref(session);
        assert_eq!(index.changed(all).unwrap().len(), 1);
    }

    #[test]
    fn a_session_whose_reading_ends_the_process_is_given_up_until_it_changes() {
        let user = tempfile::tempdir().unwrap();
        let session = held(LINE.len() as u64);
        for _ in 0..MAX_ATTEMPTS {
            cut_off(user.path(), &session);
        }
        // It is not read now, or this would panic.
        let mut index = Index::open(user.path()).unwrap();
        index.update(&session, Fatal).unwrap();
        let (_, error) = listed(&index);
        assert!(error.unwrap().contains("cut off 2 times"));
        assert!(index.changed(&[session]).unwrap().is_empty());

        let changed = held(LINE.len() as u64 + 1);
        index.update(&changed, LINE.as_bytes()).unwrap();
        assert_eq!(listed(&index), (Some("Find the quokka".to_string()), None));
    }

    #[test]
    fn a_session_cut_off_once_is_read_again() {
        let user = tempfile::tempdir().unwrap();
        let session = held(LINE.len() as u64);
        cut_off(user.path(), &session);
        let mut index = Index::open(user.path()).unwrap();
        index.update(&session, LINE.as_bytes()).unwrap();
        assert_eq!(listed(&index), (Some("Find the quokka".to_string()), None));
        // Nothing is left of the attempt, so it does not count later.
        assert_eq!(index.begin_attempt(&session).unwrap(), 0);
    }

    /// A session in which a tool is called, with the bytes at which each
    /// of its four lines ends.
    fn talk() -> (String, Vec<usize>) {
        let lines = [
            LINE,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"burrow"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"It is a wombat"}]}}"#,
        ];
        let mut content = String::new();
        let mut ends = Vec::new();
        for line in lines {
            content.push_str(line);
            content.push('\n');
            ends.push(content.len());
        }
        (content, ends)
    }

    /// All that the database has of its sessions, but the ids of rows.
    fn rows(index: &Index) -> Vec<String> {
        let tables = [
            "SELECT * FROM session",
            "SELECT * FROM _entry",
            "SELECT session_id, line, uuid, type, subtype, timestamp, ide_tags, text FROM _message",
            "SELECT * FROM tool_use",
            "SELECT * FROM _read",
            "SELECT * FROM _attempt",
            "SELECT m.session_id, m.line FROM _message_fts f JOIN _message m ON m.id = f.rowid \
             WHERE _message_fts MATCH 'quokka OR burrow OR wombat OR ls'",
        ];
        let mut rows = Vec::new();
        for sql in tables {
            let mut statement = index.db.prepare(sql).unwrap();
            let columns = statement.column_count();
            let mut of_table = statement
                .query_map([], |row| {
                    let values: Vec<String> = (0..columns)
                        .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
                        .collect();
                    Ok(format!("{sql}: {}", values.join(" | ")))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            of_table.sort();
            rows.extend(of_table);
        }
        rows
    }

    /// The id of the row of the first message of the session `x`.
    fn first_message(index: &Index) -> i64 {
        let sql = "SELECT id FROM _message WHERE session_id = 'x' AND line = 1";
        index.db.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn a_session_that_grew_has_what_one_read_at_once_has() {
        let (content, ends) = talk();
        let whole = held(content.len() as u64);
        let at_once = tempfile::tempdir().unwrap();
        let mut index = Index::open(at_once.path()).unwrap();
        index.update(&whole, content.as_bytes()).unwrap();
        let expected = rows(&index);
        assert_eq!(expected.len(), 1 + 4 + 4 + 1 + 1 + 4);

        // Every place at which the content can have ended before, among
        // them the middle of a line and before the result of the tool.
        let mut cuts = vec![1, ends[0] - 1, ends[1] + 20, ends[2] - 1];
        cuts.extend(&ends);
        for cut in cuts {
            let grown = tempfile::tempdir().unwrap();
            let mut index = Index::open(grown.path()).unwrap();
            index
                .update(&held(cut as u64), &content.as_bytes()[..cut])
                .unwrap();
            index.update(&whole, content.as_bytes()).unwrap();
            assert_eq!(rows(&index), expected, "from {cut} bytes");
        }
    }

    #[test]
    fn only_what_was_added_to_a_session_is_written() {
        let (content, ends) = talk();
        let user = tempfile::tempdir().unwrap();
        let mut index = Index::open(user.path()).unwrap();
        let start = held(ends[1] as u64);
        index
            .update(&start, &content.as_bytes()[..ends[1]])
            .unwrap();
        // Another session takes the next rows, so one that is written again
        // from its start has other rows than it had.
        let mut other = held(LINE.len() as u64);
        other.id = "y".to_string();
        index.update(&other, LINE.as_bytes()).unwrap();
        let first = first_message(&index);

        let whole = held(content.len() as u64);
        index.update(&whole, content.as_bytes()).unwrap();
        assert_eq!(first_message(&index), first);
        assert!(
            index
                .changed(std::slice::from_ref(&whole))
                .unwrap()
                .is_empty()
        );

        // An upload that began again can hold other lines.
        let mut again = whole;
        again.generation = "second".to_string();
        index.update(&again, content.as_bytes()).unwrap();
        assert_ne!(first_message(&index), first);
    }

    #[test]
    fn a_session_that_is_too_large_is_listed_without_being_read() {
        let user = tempfile::tempdir().unwrap();
        let mut index = Index::open(user.path()).unwrap();
        index.update(&held(MAX_SESSION + 1), Fatal).unwrap();
        let (title, error) = listed(&index);
        assert_eq!(title, None);
        assert!(error.unwrap().contains("the limit is 134217728"));
    }

    #[test]
    fn times_compare_however_they_are_written() {
        let noon = "2026-12-15T12:00:00.000Z";
        for before in ["2026-12-15", "2026-12-15 11:59:59", "2026-12-15T12:00:00Z"] {
            assert_eq!(compare_times(before, noon), Ordering::Less, "{before}");
        }
        for after in ["2026-12-15 12:00:01", "2026-12-15T12:00:00.001Z"] {
            assert_eq!(compare_times(after, noon), Ordering::Greater, "{after}");
        }
    }

    #[test]
    fn the_version_before_is_read_until_the_new_one_is_complete() {
        let user = tempfile::tempdir().unwrap();
        assert_eq!(path_to_read(user.path()).unwrap(), None);
        let dir = index_dir(user.path());
        fs::create_dir_all(&dir).unwrap();
        let before = dir.join("0.db");
        let db = Connection::open(&before).unwrap();
        db.pragma_update(None, "user_version", 1).unwrap();

        let index = Index::open(user.path()).unwrap();
        assert_eq!(path_to_read(user.path()).unwrap(), Some(before.clone()));
        index.complete().unwrap();
        let now = dir.join(format!("{VERSION}.db"));
        assert_eq!(path_to_read(user.path()).unwrap(), Some(now));
        assert!(!before.exists());
    }
}
