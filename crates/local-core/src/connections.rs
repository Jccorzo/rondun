//! This process's connections to the store. Callers take turns on one, as with a lock. A caller
//! that keeps it for long (it reads a file, and the open doesn't come back) doesn't stop the
//! others: after a wait, the next one opens another connection to the same file. Two connections
//! are what two processes are (the core and a hook), which the store is made for.

use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;
use store::Store;

/// The least a caller waits between two tries to open another connection.
const TRY_AGAIN: Duration = Duration::from_millis(50);

pub struct Connections {
    /// The store's file; `None` for a store in memory, which has one connection only.
    path: Option<PathBuf>,
    /// The connection nobody uses now: at most one is kept.
    idle: Mutex<Option<Store>>,
    given_back: Condvar,
    /// How long a caller waits for its turn before it opens another connection.
    wait: Duration,
}

impl Connections {
    pub fn new(store: Store, wait: Duration) -> Connections {
        Connections {
            path: store.path().map(PathBuf::from),
            idle: Mutex::new(Some(store)),
            given_back: Condvar::new(),
            wait: wait.max(TRY_AGAIN),
        }
    }

    fn idle(&self) -> MutexGuard<'_, Option<Store>> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A connection for one piece of work, given back when it is dropped.
    pub fn take(&self) -> Lent<'_> {
        let mut idle = self.idle();
        loop {
            if let Some(store) = idle.take() {
                return self.lend(store);
            }
            let (next, waited) = self
                .given_back
                .wait_timeout(idle, self.wait)
                .unwrap_or_else(|e| e.into_inner());
            idle = next;
            if waited.timed_out()
                && idle.is_none()
                && let Some(path) = &self.path
            {
                drop(idle);
                // Not now (the disk is full, too many open files): wait for a turn again.
                if let Ok(store) = Store::open(path) {
                    return self.lend(store);
                }
                idle = self.idle();
            }
        }
    }

    fn lend(&self, store: Store) -> Lent<'_> {
        Lent {
            of: self,
            store: Some(store),
        }
    }
}

/// A connection in use.
pub struct Lent<'a> {
    of: &'a Connections,
    /// `None` only while it is dropped.
    store: Option<Store>,
}

impl Deref for Lent<'_> {
    type Target = Store;
    fn deref(&self) -> &Store {
        self.store.as_ref().expect("held until dropped")
    }
}

impl DerefMut for Lent<'_> {
    fn deref_mut(&mut self) -> &mut Store {
        self.store.as_mut().expect("held until dropped")
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        let store = self.store.take();
        let mut idle = self.of.idle();
        // One is enough again: a second one, opened while this one was kept, is closed.
        if idle.is_none() {
            *idle = store;
            drop(idle);
            self.of.given_back.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn file() -> (PathBuf, Store) {
        let dir = std::env::temp_dir().join(format!("as-connections-{}", store::new_id()));
        let store = Store::open(&dir.join(store::FILE_NAME)).unwrap();
        (dir, store)
    }

    #[test]
    fn a_connection_kept_for_long_does_not_stop_the_next_caller() {
        let (dir, store) = file();
        let all = Connections::new(store, Duration::from_millis(100));
        let kept = all.take();
        let mut other = all.take();
        other
            .create_project(&store::new_id(), "notes", "notes")
            .unwrap();
        drop(other);
        // The next one has its turn at once, and sees what the other wrote.
        let start = Instant::now();
        assert_eq!(all.take().projects().unwrap().len(), 1);
        assert!(start.elapsed() < Duration::from_millis(100));
        drop(kept);
        assert_eq!(all.take().projects().unwrap().len(), 1);
        drop(all);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn callers_take_turns_on_one_connection() {
        let store = Store::open_in_memory().unwrap();
        let all = Connections::new(store, Duration::from_millis(50));
        let held = all.take();
        std::thread::scope(|s| {
            // In memory there is no second one: it waits for as long as the first is kept.
            let next = s.spawn(|| all.take().projects().unwrap().len());
            std::thread::sleep(Duration::from_millis(200));
            assert!(!next.is_finished());
            drop(held);
            assert_eq!(next.join().unwrap(), 0);
        });
    }
}
