//! The log lines of a query, shared by everything that runs one.

use std::fmt::Display;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use gage_store::User;
use tracing::{info, warn};

/// Logs the start of a query and then how it ended, once.
///
/// The two lines have the same `query` number, which tells apart the
/// queries that run at the same time. A server numbers its queries from 1.
#[derive(Debug)]
pub struct QueryLog {
    query: u64,
    started: Instant,
    is_ended: bool,
}

impl QueryLog {
    pub fn start(user: &User, sql: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let query = NEXT.fetch_add(1, Ordering::Relaxed);
        info!(query, user = user.login, sql, "query");
        Self {
            query,
            started: Instant::now(),
            is_ended: false,
        }
    }

    pub fn finished(&mut self, rows: usize) {
        self.is_ended = true;
        info!(
            query = self.query,
            rows,
            elapsed_ms = self.elapsed_ms(),
            "query finished"
        );
    }

    pub fn failed(&mut self, error: impl Display) {
        self.is_ended = true;
        info!(
            query = self.query,
            %error,
            elapsed_ms = self.elapsed_ms(),
            "query failed"
        );
    }

    /// The query needed more than the server allows, or found the server
    /// with no place for it. This is a warning, since many of them say that
    /// a limit is wrong or that someone tries the server.
    pub fn refused(&mut self, error: impl Display) {
        self.is_ended = true;
        warn!(
            query = self.query,
            %error,
            elapsed_ms = self.elapsed_ms(),
            "query refused"
        );
    }

    fn elapsed_ms(&self) -> u64 {
        elapsed_ms(self.started)
    }
}

/// A request is dropped before its query ends when the client stops waiting.
impl Drop for QueryLog {
    fn drop(&mut self) {
        if !self.is_ended {
            info!(
                query = self.query,
                elapsed_ms = self.elapsed_ms(),
                "query abandoned"
            );
        }
    }
}

pub(crate) fn elapsed_ms(started: Instant) -> u64 {
    elapsed(started.elapsed())
}

pub(crate) fn elapsed(time: std::time::Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}
