//! What reading the sessions that are being written holds, so that what is
//! added to one is read without reading what it had.
//!
//! A session that an agent writes grows by a line at a time, and each line
//! is sent as it is written. Reading the whole session for each would take
//! longer the longer the session is. So the reader of a session is kept
//! here once it has read to the end, and the next part is read with it.
//!
//! Nothing depends on a reader being here. One that is not, or that is not
//! at what the database has of the session, is passed over, and the session
//! is read whole. So a reader is dropped once its session has been left
//! alone for a day, and all are gone when the process ends.

use std::collections::HashMap;
use std::fmt::{self, Debug, Formatter};
use std::time::{Duration, Instant};

use gage_session::Reader;
use gage_store::sessions::Held;

/// How long a session is left alone before its reader is dropped.
const IDLE: Duration = Duration::from_secs(24 * 60 * 60);

/// The most content, in bytes, that the sessions with a reader may have
/// together. A reader holds the tool uses of its session, which can be
/// most of the content.
const MAX_BYTES: u64 = 512 * 1024 * 1024;

/// The reader of a session, at the end of what was read of it.
pub struct Tail {
    pub reader: Reader,
    /// What the database has of the session, as `index::state` gives it.
    pub state: String,
    generation: String,
    content_format: String,
    used: Instant,
}

impl Tail {
    /// The reader of `session`, which read all that the session has now
    /// and whose database was written with `state`.
    pub fn new(reader: Reader, session: &Held, state: String) -> Self {
        Self {
            reader,
            state,
            generation: session.generation.clone(),
            content_format: session.attrs.content_format.clone(),
            used: Instant::now(),
        }
    }

    /// Whether `session` is what was read with more at its end.
    fn is_start_of(&self, session: &Held) -> bool {
        self.generation == session.generation
            && self.content_format == session.attrs.content_format
            && self.reader.position() <= session.size
    }
}

/// The readers that are kept, by the user and the id of the session.
#[derive(Default)]
pub struct Tails {
    kept: HashMap<(u64, String), Tail>,
}

impl Debug for Tails {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "Tails({})", self.kept.len())
    }
}

impl Tails {
    /// Take the reader of `session`, when there is one and the session is
    /// what it read with more at its end. It is put back once the rest is
    /// read. One of a session that was sent again from its start is
    /// dropped.
    pub fn take(&mut self, user_id: u64, session: &Held) -> Option<Tail> {
        let tail = self.kept.remove(&(user_id, session.id.clone()))?;
        tail.is_start_of(session).then_some(tail)
    }

    /// Keep `tail` for the session with `id`, and drop those that were
    /// left alone for long, and then the longest left alone while they
    /// hold too much together.
    pub fn put(&mut self, user_id: u64, id: &str, mut tail: Tail) {
        tail.used = Instant::now();
        self.kept.insert((user_id, id.to_string()), tail);
        self.drop_idle(IDLE, MAX_BYTES);
    }

    fn drop_idle(&mut self, idle: Duration, max_bytes: u64) {
        self.kept.retain(|_, tail| tail.used.elapsed() < idle);
        let mut bytes: u64 = self.kept.values().map(|tail| tail.reader.position()).sum();
        while bytes > max_bytes {
            let longest = self.kept.iter().min_by_key(|(_, tail)| tail.used);
            let Some(key) = longest.map(|(key, _)| key.clone()) else {
                break;
            };
            if let Some(tail) = self.kept.remove(&key) {
                bytes -= tail.reader.position();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gage_store::sessions::Attrs;

    use super::*;

    const LINE: &str = "{\"type\":\"user\",\"message\":{\"content\":\"Find the quokka\"}}\n";

    fn held(id: &str, generation: &str) -> Held {
        Held {
            generation: generation.to_string(),
            id: id.to_string(),
            size: LINE.len() as u64,
            attrs: Attrs {
                session_type: "claude".to_string(),
                content_format: "claude-jsonl 1".to_string(),
                site: "box".to_string(),
                site_id: String::new(),
                source: "claude:/x".to_string(),
                native_id: id.to_string(),
                project: "p".to_string(),
                native_mtime: 1,
                native_size: LINE.len() as u64,
                cursor: None,
            },
        }
    }

    fn tail(session: &Held) -> Tail {
        let mut reader = Reader::new(&session.attrs.content_format).unwrap();
        reader.read(LINE.as_bytes()).unwrap();
        Tail::new(reader, session, String::new())
    }

    #[test]
    fn a_reader_is_for_the_session_it_read_with_more_at_its_end() {
        let mut tails = Tails::default();
        let session = held("x", "first");
        tails.put(1, "x", tail(&session));
        // Another user's session of the same id is another session.
        assert!(tails.take(2, &session).is_none());
        let mut grown = session.clone();
        grown.size += 10;
        assert!(tails.take(1, &grown).is_some());
        // It was taken, and is not there until it is put back.
        assert!(tails.take(1, &grown).is_none());

        tails.put(1, "x", tail(&session));
        assert!(tails.take(1, &held("x", "second")).is_none());
        tails.put(1, "x", tail(&session));
        let mut shorter = session.clone();
        shorter.size -= 1;
        assert!(tails.take(1, &shorter).is_none());
    }

    #[test]
    fn readers_left_alone_or_too_many_are_dropped() {
        let mut tails = Tails::default();
        for id in ["a", "b", "c"] {
            tails.put(1, id, tail(&held(id, "")));
        }
        assert_eq!(tails.kept.len(), 3);
        // Room for two, so the one put first goes.
        tails.drop_idle(IDLE, 2 * LINE.len() as u64);
        let mut left: Vec<&str> = tails.kept.keys().map(|(_, id)| id.as_str()).collect();
        left.sort();
        assert_eq!(left, ["b", "c"]);
        tails.drop_idle(Duration::ZERO, MAX_BYTES);
        assert!(tails.kept.is_empty());
    }
}
