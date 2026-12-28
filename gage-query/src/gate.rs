//! Keeps the number of queries that run at once within what the process has
//! the memory for.
//!
//! A query holds its place from before it runs until its result is dropped,
//! since the result is what takes the memory. One that finds no place waits
//! for one, and gives up after a time.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How many queries run at once. A result may hold 64 MB, and is held more
/// than once while it is written, so this bounds the memory that results
/// take.
pub const MAX_QUERIES: usize = 8;

/// How many queries of one user run at once, so that one user cannot keep
/// the others waiting.
pub const MAX_USER_QUERIES: usize = 4;

#[derive(Debug)]
pub struct Gate {
    most: usize,
    most_of_user: usize,
    running: Mutex<Running>,
    /// Told when a query gives up its place.
    left: Condvar,
}

#[derive(Debug, Default)]
struct Running {
    all: usize,
    of_user: HashMap<u64, usize>,
}

/// The place of one query, which is given up when this is dropped.
#[derive(Debug)]
pub struct Place {
    gate: Arc<Gate>,
    user_id: u64,
    /// How long the query waited for the place.
    pub waited: Option<Duration>,
}

/// Why a query found no place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    /// The user runs as many queries as one user may.
    User(usize),
    /// The server runs as many queries as it may.
    Server(usize),
}

impl Gate {
    pub fn new(most: usize, most_of_user: usize) -> Arc<Self> {
        Arc::new(Self {
            most,
            most_of_user,
            running: Mutex::default(),
            left: Condvar::new(),
        })
    }

    /// Take a place for a query of the user, and wait up to `wait` for one.
    ///
    /// This can block, so it is not for a thread that serves requests.
    pub fn enter(self: &Arc<Self>, user_id: u64, wait: Duration) -> Result<Place, Full> {
        let started = Instant::now();
        let mut waited = None;
        let mut running = self.running();
        loop {
            let full = self.full(&running, user_id);
            let Some(full) = full else { break };
            let Some(left) = wait.checked_sub(started.elapsed()).filter(|d| !d.is_zero()) else {
                return Err(full);
            };
            let (guard, _timeout) = self
                .left
                .wait_timeout(running, left)
                .unwrap_or_else(PoisonError::into_inner);
            running = guard;
            waited = Some(started.elapsed());
        }
        running.all += 1;
        *running.of_user.entry(user_id).or_default() += 1;
        Ok(Place {
            gate: Arc::clone(self),
            user_id,
            waited,
        })
    }

    /// How many queries hold a place.
    pub fn running_count(&self) -> usize {
        self.running().all
    }

    fn full(&self, running: &Running, user_id: u64) -> Option<Full> {
        let of_user = running.of_user.get(&user_id).copied().unwrap_or(0);
        if of_user >= self.most_of_user {
            Some(Full::User(self.most_of_user))
        } else if running.all >= self.most {
            Some(Full::Server(self.most))
        } else {
            None
        }
    }

    fn running(&self) -> MutexGuard<'_, Running> {
        // Each change is whole before the lock is given up.
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut running = self.gate.running();
        running.all = running.all.saturating_sub(1);
        if let Some(count) = running.of_user.get_mut(&self.user_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                running.of_user.remove(&self.user_id);
            }
        }
        drop(running);
        self.gate.left.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    const NO_WAIT: Duration = Duration::ZERO;

    #[test]
    fn a_user_has_only_so_many_places_and_the_server_only_so_many() {
        let gate = Gate::new(3, 2);
        let first = gate.enter(1, NO_WAIT).unwrap();
        let _second = gate.enter(1, NO_WAIT).unwrap();
        assert_eq!(gate.enter(1, NO_WAIT).unwrap_err(), Full::User(2));
        let _third = gate.enter(2, NO_WAIT).unwrap();
        assert_eq!(gate.enter(3, NO_WAIT).unwrap_err(), Full::Server(3));
        assert_eq!(gate.running_count(), 3);
        drop(first);
        let place = gate.enter(3, NO_WAIT).unwrap();
        assert_eq!(place.waited, None);
    }

    #[test]
    fn a_query_that_waits_enters_when_another_leaves() {
        let gate = Gate::new(1, 1);
        let first = gate.enter(1, NO_WAIT).unwrap();
        let waiting = {
            let gate = Arc::clone(&gate);
            thread::spawn(move || gate.enter(2, Duration::from_secs(30)).map(|p| p.waited))
        };
        thread::sleep(Duration::from_millis(50));
        drop(first);
        let waited = waiting.join().unwrap().unwrap();
        assert!(waited.is_some());
        assert_eq!(gate.running_count(), 0);
    }

    #[test]
    fn a_query_gives_up_when_no_place_comes() {
        let gate = Gate::new(1, 1);
        let _first = gate.enter(1, NO_WAIT).unwrap();
        let full = gate.enter(2, Duration::from_millis(20)).unwrap_err();
        assert_eq!(full, Full::Server(1));
    }
}
