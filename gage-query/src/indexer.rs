//! The indexer: keeps the databases up to date with the sessions in the
//! store.
//!
//! This runs by itself and apart from what receives sessions and what
//! answers queries. Sessions that change often are read once for each pass,
//! however many times they were sent in between.

use std::collections::BTreeSet;
use std::io::{BufReader, Read};
use std::sync::{Arc, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use tracing::{error, info, warn};

use crate::Engine;
use gage_session::Reader;
use gage_store::sessions::{ChangedSessions, Held};

use crate::index::{self, Index};
use crate::log::elapsed_ms;
use crate::tail::{Tail, Tails};

/// How long to gather what clients send before it is read. A client sends a
/// session in more than one request, and one in use is sent often. The time
/// is fixed, so that sending without a pause cannot put off an update. It is
/// short, so that what an agent just wrote can be queried, and reading what
/// was added to a session costs little.
const GATHER: Duration = Duration::from_millis(10);

/// Update the databases now, and again soon after each push. What failed is
/// tried again with the next push, or once `retry_interval` has passed
/// without one. This goes on until the process ends.
pub fn spawn_indexer(engine: Arc<Engine>, retry_interval: Duration) {
    thread::spawn(move || {
        loop {
            engine.update();
            if engine.store.wait_for_push(retry_interval) {
                thread::sleep(GATHER);
            }
        }
    });
}

impl Engine {
    /// Bring the database of each user whose sessions changed up to date. A
    /// failure is logged and tried again by the next update.
    pub fn update(&self) {
        for (user_id, change) in self.store.take_changed() {
            if let Err(error) = self.update_user(user_id, &change) {
                error!(user_id, error, "updating an index failed");
                // What of it was done is not known.
                self.store.mark_changed(user_id, ChangedSessions::Any);
            }
            self.set_pending(user_id, 0);
        }
    }

    /// Only the sessions that `change` names are looked at when it names
    /// them. To look at all takes longer the more there are, and an agent
    /// at work has this run many times a second.
    fn update_user(&self, user_id: u64, change: &ChangedSessions) -> Result<(), String> {
        let named = self.named(user_id, change)?;
        let held = match &named {
            Some(held) => held.clone(),
            None => self
                .store
                .sessions_of(user_id)
                .map_err(|e| format!("{e:?}"))?,
        };
        let user_dir = self.store.cache_dir().to_path_buf();
        // Nothing is made for no sessions. What was made of sessions that
        // are gone since, as those of a site that was removed, is.
        if held.is_empty() {
            let has_index = index::path_to_read(&user_dir).map_err(|e| e.to_string())?;
            if has_index.is_some() {
                let mut index = Index::open(&user_dir)?;
                index.retain(&held).map_err(|e| e.to_string())?;
                self.store.touch_sessions(user_id);
            }
            return Ok(());
        }
        let mut index = Index::open(&user_dir)?;
        // A database that is new, as after a deletion, may lack others.
        if named.is_some() && !index.is_complete()? {
            return self.update_user(user_id, &ChangedSessions::Any);
        }
        if named.is_none() {
            index.retain(&held).map_err(|e| e.to_string())?;
        }
        let mut changed = index.changed(&held)?;
        if !changed.is_empty() {
            let started = Instant::now();
            let bytes: u64 = changed.iter().map(|session| session.size).sum();
            info!(user_id, sessions = changed.len(), bytes, "updating index");
            // The latest are the most likely to be asked about.
            changed.sort_by_key(|session| std::cmp::Reverse(session.attrs.native_mtime));
            for (done, session) in changed.iter().enumerate() {
                self.set_pending(user_id, changed.len() - done);
                self.update_session(&mut index, user_id, session);
            }
            info!(
                user_id,
                sessions = changed.len(),
                elapsed_ms = elapsed_ms(started),
                "updated index"
            );
            // A page that lists the sessions shows their titles, which are
            // read from here.
            self.store.touch_sessions(user_id);
        }
        index.complete()
    }

    /// The sessions that `change` names, or `None` when all are to be
    /// looked at: it names none, or one that is no longer there.
    fn named(&self, user_id: u64, change: &ChangedSessions) -> Result<Option<Vec<Held>>, String> {
        let ChangedSessions::Named(sessions) = change else {
            return Ok(None);
        };
        sessions
            .iter()
            .map(|(session_type, id)| self.store.session_of(user_id, session_type, id))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("{e:?}"))
    }

    /// One session that fails does not keep the others from being read.
    fn update_session(
        &self,
        index: &mut Index,
        user_id: u64,
        session: &gage_store::sessions::Held,
    ) {
        let updated = self.read_session(index, user_id, session);
        self.indexed
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Err(error) = updated {
            warn!(id = session.id, error, "updating a session failed");
            let name = (session.attrs.session_type.clone(), session.id.clone());
            let change = ChangedSessions::Named(BTreeSet::from([name]));
            self.store.mark_changed(user_id, change);
        }
        if let Err(error) = self.store.merge(user_id, session) {
            warn!(
                id = session.id,
                ?error,
                "merging the pieces of a session failed"
            );
        }
    }

    /// Bring what `index` has of `session` up to date: with what was added
    /// to it, when its reader is kept, and else with all of it.
    fn read_session(&self, index: &mut Index, user_id: u64, session: &Held) -> Result<(), String> {
        let tail = self.tails().take(user_id, session);
        if let Some(tail) = tail
            && self.read_added(index, user_id, session, tail)?
        {
            return Ok(());
        }
        let content = self
            .store
            .content(user_id, session)
            // What arrives after the session was listed is for the next pass.
            .map(|content| BufReader::new(content.take(session.size)))
            .map_err(|e| format!("{e:?}"))?;
        let Some(mut reader) = Reader::new(&session.attrs.content_format) else {
            return index.update(session, content).map_err(|e| e.to_string());
        };
        let mut is_read = false;
        let read = || {
            let session = reader.read(content)?.into_session();
            is_read = true;
            Ok(session)
        };
        index
            .update_read(session, read)
            .map_err(|e| e.to_string())?;
        if is_read {
            let tail = Tail::new(reader, session, index::state(session));
            self.tails().put(user_id, &session.id, tail);
        }
        Ok(())
    }

    /// Read what was added to `session` since `tail` read it, and add that
    /// to `index`. Returns whether that was done. It is not when the index
    /// does not have what the tail read, or when what was added cannot be
    /// read by itself. The session is then read whole, which says why.
    fn read_added(
        &self,
        index: &mut Index,
        user_id: u64,
        session: &Held,
        mut tail: Tail,
    ) -> Result<bool, String> {
        let start = tail.reader.position();
        let content = self
            .store
            .content_from(user_id, session, start)
            .map(|content| BufReader::new(content.take(session.size - start)))
            .map_err(|e| format!("{e:?}"))?;
        let Ok(grown) = tail.reader.read(content) else {
            return Ok(false);
        };
        let is_added = index
            .append(session, &tail.state, &grown)
            .map_err(|e| e.to_string())?;
        if is_added {
            tail.state = index::state(session);
            self.tails().put(user_id, &session.id, tail);
        }
        Ok(is_added)
    }

    fn tails(&self) -> MutexGuard<'_, Tails> {
        // A reader is taken out to be used, so a panic left the rest whole.
        self.tails.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
