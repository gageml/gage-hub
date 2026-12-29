//! SQL over the sessions in the store.
//!
//! Each user has an SQLite database of their own, which is made from their
//! sessions. [`spawn_indexer`] keeps it up to date. A query opens the one
//! database of the user who asks, only to read it, so no statement can
//! reach another user's sessions.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use gage_store::Store;
use gage_store::User;
use gage_store::query::{Answer, Query};
use tracing::{error, warn};

use crate::gate::{Full, Gate, MAX_QUERIES, MAX_USER_QUERIES};
use crate::index::Index;
pub use crate::log::QueryLog;
use crate::run::{Reader, Refused, TIME_LIMIT};

mod format;
mod gate;
mod help;
mod index;
mod indexer;
mod log;
mod run;
mod tail;
mod text;
mod view;

pub use format::write_yaml_capped;
pub use gate::Place;
pub use help::{HelpTopic, help_topics};
pub use indexer::spawn_indexer;
pub use run::{Rows, SQLITE_HEAP_BYTES, limit_sqlite_heap, sqlite_memory};
pub use view::{Ask, Item, Part, Tool, ToolCall};

/// How long a query waits for a place to run in. With the time that it may
/// run, this is under the 60 seconds that Claude Code waits for a tool.
const START_WAIT: Duration = Duration::from_secs(10);

/// What answers queries over a store.
#[derive(Debug)]
pub struct Engine {
    store: Arc<Store>,
    /// How many sessions of a user are still to be read by the update that
    /// is under way.
    pending: Mutex<HashMap<u64, usize>>,
    /// The readers of the sessions that are being written.
    tails: Mutex<tail::Tails>,
    /// Where each query that runs has a place.
    gate: Arc<Gate>,
    start_wait: Duration,
    /// How many queries were begun, and how many sessions the indexer read,
    /// since the start.
    queried: AtomicU64,
    indexed: AtomicU64,
}

/// Why a query has no result.
#[derive(Debug)]
pub enum QueryError {
    /// What is wrong with the query, for who wrote it.
    Query(String),
    /// What the query needed that the server does not allow, or that the
    /// server had no place for it, for who wrote it.
    Limit(String),
    /// What went wrong on the server.
    Server(String),
}

impl Engine {
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            pending: Mutex::default(),
            tails: Mutex::default(),
            gate: Gate::new(MAX_QUERIES, MAX_USER_QUERIES),
            start_wait: START_WAIT,
            queried: AtomicU64::new(0),
            indexed: AtomicU64::new(0),
        }
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// Run a query over the sessions and to-dos of `user`, and say what the reader must
    /// know of the result, if anything.
    ///
    /// Only so many queries run at once, and the query waits for its place.
    /// Keep the place for as long as the rows are held, since the place is
    /// what keeps the memory of all the results within bounds.
    ///
    /// This reads files and can wait, so it is not for a thread that serves
    /// requests.
    pub fn query(
        &self,
        user: &User,
        sql: &str,
    ) -> Result<(Rows, Option<String>, Place), QueryError> {
        self.queried.fetch_add(1, Ordering::Relaxed);
        let place = self.enter(user)?;
        let server = |e: String| QueryError::Server(e);
        let user_dir = self.store.cache_dir().to_path_buf();
        let find = || index::path_to_read(&user_dir).map_err(|e| server(e.to_string()));
        // Before the query, since a session read during it may be missed.
        let mut pending = self.pending().get(&user.id).copied().unwrap_or(0);
        let path = match find()? {
            Some(path) => path,
            None => {
                // The first update is yet to come.
                let held = self.store.sessions(user);
                pending = held.map_err(|e| server(format!("{e:?}")))?.len();
                Index::open(&user_dir).map_err(server)?;
                find()?.ok_or_else(|| server("a new index is missing".to_string()))?
            }
        };
        let rows = Reader::new(&path, TIME_LIMIT)
            .of_sessions(&self.store.user_dir(user.id))
            .run(sql)
            .map_err(|refused| match refused {
                Refused::Query(error) => QueryError::Query(error),
                Refused::Limit(error) => QueryError::Limit(error),
            })?;
        let note = (pending > 0).then(|| {
            format!(
                "Note: {pending} sessions were still to be indexed, oldest last, so this result \
                 may be incomplete. Run the query again later."
            )
        });
        Ok((rows, note, place))
    }

    fn enter(&self, user: &User) -> Result<Place, QueryError> {
        let place = self.gate.enter(user.id, self.start_wait).map_err(|full| {
            let seconds = self.start_wait.as_secs();
            QueryError::Limit(match full {
                Full::User(most) => format!(
                    "{most} of your queries are running, which is the most at once, and none \
                     ended in {seconds} seconds. Send the query again, and send fewer at once"
                ),
                Full::Server(most) => format!(
                    "the server is running {most} queries, which is the most at once, and \
                     none ended in {seconds} seconds. Send the query again"
                ),
            })
        })?;
        if let Some(waited) = place.waited {
            let waited_ms = log::elapsed(waited);
            warn!(user = user.login, waited_ms, "a query waited to start");
        }
        Ok(place)
    }

    /// The titles of those of these sessions that have one. A session that
    /// is not indexed yet has none.
    ///
    /// This reads files, so it is not for a thread that serves requests.
    pub fn titles(&self, _user_id: u64, ids: &[&str]) -> Result<HashMap<String, String>, String> {
        let user_dir = self.store.cache_dir();
        let Some(path) = index::path_to_read(user_dir).map_err(|e| e.to_string())? else {
            return Ok(HashMap::new());
        };
        let read = || {
            let db = Reader::new(&path, TIME_LIMIT).connect()?;
            let mut statement = db.prepare(
                "SELECT id, title FROM session
                 WHERE title IS NOT NULL AND id IN (SELECT value FROM json_each(?1))",
            )?;
            let ids = serde_json::json!(ids).to_string();
            let titles = statement.query_map([ids], |row| Ok((row.get(0)?, row.get(1)?)))?;
            titles.collect::<rusqlite::Result<_>>()
        };
        read().map_err(|e| e.to_string())
    }

    /// The sessions with `text` in the title, or with every word of it in
    /// what was said, where the last letters of a word can be left off. A
    /// session that is not indexed yet is not among them.
    ///
    /// The words are found by the full-text index, since reading the text of
    /// every message is too slow for a field that asks at each key.
    ///
    /// This reads files, so it is not for a thread that serves requests.
    pub fn matching(&self, _user_id: u64, text: &str) -> Result<HashSet<String>, String> {
        let user_dir = self.store.cache_dir();
        let Some(path) = index::path_to_read(user_dir).map_err(|e| e.to_string())? else {
            return Ok(HashSet::new());
        };
        let title = view::like_pattern(text.trim());
        let words = words_query(text);
        let read = || {
            let db = Reader::new(&path, TIME_LIMIT).connect()?;
            let mut statement = db.prepare(
                "SELECT id FROM session WHERE title LIKE ?1 ESCAPE '\\'
                 UNION
                 SELECT session_id FROM _message
                 WHERE ?2 IS NOT NULL
                   AND id IN (SELECT rowid FROM _message_fts WHERE _message_fts MATCH ?2)",
            )?;
            let ids = statement.query_map(rusqlite::params![title, words], |row| row.get(0))?;
            ids.collect::<rusqlite::Result<_>>()
        };
        read().map_err(|e| e.to_string())
    }

    /// How many queries are running, or have a result that is still held.
    pub fn queries(&self) -> usize {
        self.gate.running_count()
    }

    /// How many queries were begun since the server started.
    pub fn queried(&self) -> u64 {
        self.queried.load(Ordering::Relaxed)
    }

    /// How many sessions the indexer has read since the server started. One
    /// that changed and was read again counts again.
    pub fn indexed(&self) -> u64 {
        self.indexed.load(Ordering::Relaxed)
    }

    /// How many sessions the update that is under way has still to read.
    pub fn backlog(&self) -> usize {
        self.pending().values().sum()
    }

    fn set_pending(&self, user_id: u64, sessions: usize) {
        self.pending().insert(user_id, sessions);
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<u64, usize>> {
        // Each change is one insert, so a panic elsewhere left the map whole.
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The service that answers queries with `engine`.
pub fn service(engine: Arc<Engine>) -> Router {
    let store = Arc::clone(engine.store());
    Router::new()
        .route("/query", post(query))
        .route_layer(middleware::from_fn_with_state(
            store,
            gage_store::require_user,
        ))
        .with_state(engine)
}

async fn query(
    State(engine): State<Arc<Engine>>,
    Extension(user): Extension<User>,
    Json(query): Json<Query>,
) -> Result<Json<Answer>, Response> {
    let mut log = QueryLog::start(&user, &query.sql);
    let answer = tokio::task::spawn_blocking(move || {
        let (rows, note, _place) = engine.query(&user, &query.sql)?;
        let text = format::render(query.format, &rows);
        Ok(Answer {
            text: text.map_err(|e| QueryError::Server(e.to_string()))?,
            rows: rows.rows.len(),
            note,
        })
    })
    .await
    .unwrap_or_else(|e| Err(QueryError::Server(e.to_string())));
    match answer {
        Ok(answer) => {
            log.finished(answer.rows);
            Ok(Json(answer))
        }
        Err(QueryError::Query(error)) => {
            log.failed(&error);
            Err((StatusCode::BAD_REQUEST, error).into_response())
        }
        Err(QueryError::Limit(error)) => {
            log.refused(&error);
            Err((StatusCode::BAD_REQUEST, error).into_response())
        }
        Err(QueryError::Server(error)) => {
            log.failed(&error);
            error!(error, "answering a query failed");
            Err(StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    }
}

#[cfg(test)]
mod tests;

/// What the full-text index is asked for to find every word of `text`, each
/// as the start of a word. `None` when the text has no letter or digit, which
/// the index has no word for.
fn words_query(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}
