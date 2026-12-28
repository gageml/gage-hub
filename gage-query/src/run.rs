//! Runs a query that a user, or an agent for a user, wrote.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use gage_session::MAX_LINE;
use gage_store::sessions::Lines;
use rusqlite::config::DbConfig;
use rusqlite::functions::FunctionFlags;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::index::add_collation;
use crate::text::{add_message_text, add_todo_text};

/// How long a query may run. Claude Code gives up on a tool after 60
/// seconds, and this leaves time to say why there is no result.
pub const TIME_LIMIT: Duration = Duration::from_secs(30);

/// The most text a result may hold.
const MAX_RESULT_BYTES: usize = 64 * 1024 * 1024;

/// The longest value that a query may make or read, which is the most that
/// a result may hold. SQLite holds every value of a row at once, so a row
/// can still take many times this. [`limit_sqlite_heap`] is what bounds it.
const MAX_VALUE_BYTES: i32 = 64 * 1024 * 1024;

/// The most memory that SQLite may hold for the whole process.
pub const SQLITE_HEAP_BYTES: i64 = 1024 * 1024 * 1024;

/// What a query may be, beyond what SQLite allows by itself. Each is far
/// more than a query that an agent writes needs.
const LIMITS: [(Limit, i32); 4] = [
    (Limit::SQLITE_LIMIT_SQL_LENGTH, 1_000_000),
    (Limit::SQLITE_LIMIT_COLUMN, 500),
    (Limit::SQLITE_LIMIT_COMPOUND_SELECT, 100),
    // SQLite does not look at the clock while it matches one pattern, and a
    // long pattern with many wildcards is slow to match.
    (Limit::SQLITE_LIMIT_LIKE_PATTERN_LENGTH, 1_000),
];

/// How many steps SQLite takes between looks at the clock.
const STEPS: i32 = 10_000;

/// The result of a query.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Rows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

/// Why a statement has no result, for who wrote it.
#[derive(Debug)]
pub enum Refused {
    /// The statement is wrong, or ran too long.
    Query(String),
    /// The statement needs more than the server allows.
    Limit(String),
}

/// Have SQLite refuse to hold more than `bytes` of memory, over all the
/// connections of the process. A statement that asks for more fails with an
/// error, so that one query cannot take all the memory of the computer.
///
/// SQLite has no such limit for one connection. So while one query holds
/// nearly all of it, any other statement can fail, the indexer's and a
/// write to a user's database among them.
pub fn limit_sqlite_heap(bytes: i64) {
    // SAFETY: the function takes no pointer and may be called at any time.
    let _before = unsafe { rusqlite::ffi::sqlite3_hard_heap_limit64(bytes) };
}

/// The bytes of memory that SQLite holds now, and the most that it held
/// since the last call.
pub fn sqlite_memory() -> (u64, u64) {
    // SAFETY: the functions take no pointer and may be called at any time.
    let (used, peak) = unsafe {
        (
            rusqlite::ffi::sqlite3_memory_used(),
            rusqlite::ffi::sqlite3_memory_highwater(1),
        )
    };
    (
        u64::try_from(used).unwrap_or(0),
        u64::try_from(peak).unwrap_or(0),
    )
}

/// The tables of the database of the hub, as a query sees them. Its times do
/// not have the `time` collation.
const HUB_VIEWS: &str = "
CREATE TEMP VIEW todo AS
    SELECT t.id, t.title, t.description, t.status, t.status_reason, t.project,
        t.created COLLATE time AS created, t.modified COLLATE time AS modified,
        t.added_by, s.name AS stream, t.place, t.working_since COLLATE time AS working_since,
        t.rank, t.rank_reason, t.priority,
        (SELECT group_concat(name, ', ') FROM (SELECT l.name FROM hub.todo_label tl
             JOIN hub.label l ON l.id = tl.label_id
             WHERE tl.todo_id = t.id AND tl.is_on ORDER BY l.id)) AS labels
    FROM hub.todo t LEFT JOIN hub.stream s ON s.id = t.stream_id;
CREATE TEMP VIEW label AS SELECT name, meaning, level FROM hub.label;
CREATE TEMP VIEW todo_label AS
    SELECT tl.todo_id, l.name AS label, tl.by
    FROM hub.todo_label tl JOIN hub.label l ON l.id = tl.label_id WHERE tl.is_on;
CREATE TEMP VIEW todo_event AS
    SELECT id, todo_id, timestamp COLLATE time AS timestamp, event, from_status, to_status,
        reason, message, by, session_id, review_id
    FROM hub.todo_event;
CREATE TEMP VIEW todo_evidence AS
    SELECT todo_id, session_id, line, cited ->> 'mark' AS quote FROM hub.todo_evidence;
CREATE TEMP VIEW stream AS
    SELECT id, name, summary, CASE WHEN is_done THEN 'done' ELSE state END AS state, goal, stands,
        created COLLATE time AS created, modified COLLATE time AS modified,
        checked COLLATE time AS checked
    FROM hub.stream;
CREATE TEMP VIEW review AS
    SELECT id, kind, todo_id, started COLLATE time AS started, seconds, outcome, error, sessions,
        did, agent, model, instructions, used ->> '$.total_cost_usd' AS cost_usd, session_id
    FROM hub.review;
CREATE TEMP VIEW stream_session AS
    SELECT stream_id, session_id FROM hub.stream_session;
CREATE TEMP VIEW todo_link AS
    SELECT id, todo_id, name, target, target_type, target_id, first_line, last_line,
        created COLLATE time AS created
    FROM hub.todo_link;
";

/// Opens connections that can only read the databases of one user, and only
/// until a set time.
#[derive(Debug, Clone)]
pub struct Reader {
    path: PathBuf,
    /// Where the sessions that the index is made from are kept.
    sessions: Option<PathBuf>,
    hub_db: Option<PathBuf>,
    deadline: Instant,
}

impl Reader {
    pub fn new(path: &Path, limit: Duration) -> Self {
        Self {
            path: path.to_path_buf(),
            sessions: None,
            hub_db: None,
            deadline: Instant::now() + limit,
        }
    }

    /// Have a statement also read the database of the hub, at `path`.
    /// The reader, with the lines of the sessions read from `dir`. Without
    /// it, the `raw` of an entry is NULL.
    pub fn of_sessions(self, dir: &Path) -> Self {
        Self {
            sessions: Some(dir.to_path_buf()),
            ..self
        }
    }

    #[allow(dead_code, reason = "the hub has no database of its own yet")]
    pub fn with_hub_db(self, path: PathBuf) -> Self {
        Self {
            hub_db: Some(path),
            ..self
        }
    }

    /// Attached here, the database can only be read, as the main one.
    fn attach_hub_db(&self, db: &Connection) -> rusqlite::Result<()> {
        if let Some(path) = &self.hub_db {
            db.execute("ATTACH ?1 AS hub", [path.to_string_lossy()])?;
            db.execute_batch(HUB_VIEWS)?;
        }
        Ok(())
    }

    pub fn connect(&self) -> rusqlite::Result<Connection> {
        let db = self.open(&self.path)?;
        add_collation(&db)?;
        self.add_line(&db)?;
        Ok(db)
    }

    /// A connection to the database of the hub alone, which the reader must
    /// have.
    pub fn connect_to_hub_db(&self) -> rusqlite::Result<Connection> {
        match &self.hub_db {
            Some(path) => self.open(path),
            None => Err(rusqlite::Error::ModuleError(
                "the to-dos are not open".to_string(),
            )),
        }
    }

    fn open(&self, path: &Path) -> rusqlite::Result<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut db = Connection::open_with_flags(path, flags)?;
        db.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE_BYTES)?;
        for (limit, most) in LIMITS {
            db.set_limit(limit, most)?;
        }
        // What SQLite asks for where the SQL is not trusted: no statement
        // changes how the file is read, and a view calls only functions
        // that are safe in one.
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
        let deadline = self.deadline;
        db.progress_handler(STEPS, Some(move || Instant::now() > deadline))?;
        Ok(db)
    }

    /// Add `_line(session_id, start, length)`, which the views of the
    /// database call for the `raw` of an entry: the line of a session of
    /// this user that is at `start` of its content and has `length` bytes.
    /// It is NULL when the session has no such line now.
    ///
    /// A statement can call it too, with any place. It gives a whole line
    /// of one of the user's sessions or nothing, and a statement can read
    /// every line as `raw`.
    fn add_line(&self, db: &Connection) -> rusqlite::Result<()> {
        let Some(user_dir) = self.sessions.as_deref() else {
            return Ok(());
        };
        // One statement runs at a time on a connection.
        let lines = Mutex::new(Lines::new(user_dir));
        // A view may call only a function that is marked as safe in one.
        let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS;
        db.create_scalar_function("_line", 3, flags, move |call| {
            let place = (
                call.get::<Option<String>>(0)?,
                call.get::<Option<i64>>(1)?,
                call.get::<Option<i64>>(2)?,
            );
            let (Some(id), Some(start), Some(length)) = place else {
                return Ok(None);
            };
            let (Ok(start), Ok(length)) = (u64::try_from(start), usize::try_from(length)) else {
                return Ok(None);
            };
            if length > MAX_LINE {
                return Ok(None);
            }
            let mut lines = lines.lock().unwrap_or_else(PoisonError::into_inner);
            let line = lines.line(&id, start, length);
            line.map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))
        })
    }

    /// Run one statement that only reads. The error is for who wrote it.
    pub fn run(&self, sql: &str) -> Result<Rows, Refused> {
        self.connect()
            .and_then(|mut db| {
                add_message_text(&db, self.clone())?;
                if self.hub_db.is_some() {
                    add_todo_text(&db, self.clone())?;
                }
                self.attach_hub_db(&db)?;
                db.authorizer(Some(authorize))?;
                Ok(db)
            })
            .map_err(|e| self.explain(&e))
            .and_then(|db| self.collect(&db, sql))
    }

    fn collect(&self, db: &Connection, sql: &str) -> Result<Rows, Refused> {
        let explain = |e: rusqlite::Error| self.explain(&e);
        let mut statement = db.prepare(sql).map_err(explain)?;
        let columns = distinct(statement.column_names().collect());
        let mut rows = statement.query([]).map_err(explain)?;
        let mut result = Rows::default();
        let mut bytes = 0;
        while let Some(row) = rows.next().map_err(explain)? {
            let mut values = Vec::with_capacity(columns.len());
            for column in 0..columns.len() {
                let value = row.get_ref(column).map_err(explain)?;
                bytes += size_of::<Value>();
                if let ValueRef::Text(text) = value {
                    bytes += text.len();
                }
                // Before the value is copied, since the copy is what the
                // limit is for.
                if bytes > MAX_RESULT_BYTES {
                    return Err(Refused::Limit(format!(
                        "the result is over {} MB. Select fewer rows, or substr(column, 1, \
                         800) of a wide column",
                        MAX_RESULT_BYTES / 1024 / 1024
                    )));
                }
                values.push(match value {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => n.into(),
                    ValueRef::Real(n) => n.into(),
                    ValueRef::Text(text) => String::from_utf8_lossy(text).into(),
                    ValueRef::Blob(blob) => format!("<{} bytes>", blob.len()).into(),
                });
            }
            result.rows.push(values);
        }
        result.columns = columns;
        Ok(result)
    }

    fn explain(&self, error: &rusqlite::Error) -> Refused {
        match error.sqlite_error_code() {
            Some(ErrorCode::TooBig) => Refused::Limit(format!(
                "a value of the query is over {} MB. Take substr(column, 1, 800) of a wide \
                 column, and do not join long values into one",
                MAX_VALUE_BYTES / 1024 / 1024
            )),
            // Another query can be what holds the memory.
            Some(ErrorCode::OutOfMemory) => Refused::Limit(
                "the server did not have the memory for the query. Select fewer rows, or \
                 substr(column, 1, 800) of a wide column. If the query is small, send it again"
                    .to_string(),
            ),
            _ => Refused::Query(self.explain_query(error)),
        }
    }

    fn explain_query(&self, error: &rusqlite::Error) -> String {
        // A search that message_text runs is stopped by an error of its own.
        let is_stopped = error.sqlite_error_code() == Some(ErrorCode::OperationInterrupted)
            || Instant::now() > self.deadline;
        if is_stopped {
            return "the query ran too long and was stopped. To find where something was said, \
                    use message_text('words'), and todo_text('words') for the to-dos. To read \
                    messages, entries, or tool calls, name sessions with session_id = '...' \
                    or narrow them by joining session"
                .to_string();
        }
        // SQLite gives a function that is refused as an error in the SQL.
        let is_refused = error.sqlite_error_code()
            == Some(ErrorCode::AuthorizationForStatementDenied)
            || error.to_string().starts_with("not authorized");
        if is_refused {
            return "only reading the user's sessions and to-dos is allowed".to_string();
        }
        match error {
            rusqlite::Error::SqlInputError { msg, .. } => msg.clone(),
            rusqlite::Error::MultipleStatement => "send one statement at a time".to_string(),
            error => error.to_string(),
        }
    }
}

/// Allow only what reads the databases that are open. A statement could
/// otherwise attach another file, such as another user's database.
fn authorize(context: AuthContext) -> Authorization {
    match context.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
        AuthAction::Function { function_name } if function_name != "load_extension" => {
            Authorization::Allow
        }
        AuthAction::Pragma { pragma_name, .. }
            if ["table_info", "table_xinfo", "table_list", "data_version"]
                .contains(&pragma_name) =>
        {
            Authorization::Allow
        }
        _ => Authorization::Deny,
    }
}

/// The names of the columns, with a number after one that came before.
fn distinct(names: Vec<&str>) -> Vec<String> {
    let mut columns: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        let mut column = name.to_string();
        let mut n = 2;
        while columns.contains(&column) {
            column = format!("{name}_{n}");
            n += 1;
        }
        columns.push(column);
    }
    columns
}
