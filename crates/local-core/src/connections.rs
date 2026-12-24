//! This process's connections to the store. Callers take turns on one, as with a lock. A caller
//! that keeps it for long (it reads a file, and the open doesn't come back) doesn't stop the
//! others: after a wait, the next one opens another connection to the same file. Two connections
//! are what two processes are (the core and a hook), which the store is made for.

use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use store::{Store, StoreError};

/// The least a caller waits between two tries to open another connection.
const TRY_AGAIN: Duration = Duration::from_millis(50);

/// How long a caller goes on trying while the store can't be opened for a reason that may pass
/// (the disk is full, too many open files).
const GIVE_UP: Duration = Duration::from_secs(10);

pub struct Connections {
    /// The store's file; `None` for a store in memory, which has one connection only.
    path: Option<PathBuf>,
    /// The connection nobody uses now: at most one is kept.
    idle: Mutex<Option<Store>>,
    given_back: Condvar,
    /// How long a caller waits for its turn before it opens another connection.
    wait: Duration,
    give_up: Duration,
}

impl Connections {
    pub fn new(store: Store, wait: Duration) -> Connections {
        Connections {
            path: store.path().map(PathBuf::from),
            idle: Mutex::new(Some(store)),
            given_back: Condvar::new(),
            wait: wait.max(TRY_AGAIN),
            give_up: GIVE_UP,
        }
    }

    fn idle(&self) -> MutexGuard<'_, Option<Store>> {
        self.idle.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A connection for one piece of work, given back when it is dropped. An error is the store's:
    /// at once for one that stays (a newer rondun wrote the file), else after [`GIVE_UP`]. No
    /// caller waits for ever: the core couldn't stop then, and keep the next one from starting.
    pub fn take(&self) -> Result<Lent<'_>, StoreError> {
        let start = Instant::now();
        let mut idle = self.idle();
        loop {
            if let Some(store) = idle.take() {
                return Ok(self.lend(store));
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
                match Store::open(path) {
                    Ok(store) => return Ok(self.lend(store)),
                    Err(e) if !may_pass(&e) || start.elapsed() >= self.give_up => return Err(e),
                    // Not now: wait for a turn again.
                    Err(_) => {}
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

/// Whether opening the store again in a moment may go through.
fn may_pass(e: &StoreError) -> bool {
    match e {
        StoreError::Busy | StoreError::Io(_) | StoreError::Sql(_) => true,
        StoreError::NewerSchema(_)
        | StoreError::OtherBuild(_)
        | StoreError::Refused(_)
        | StoreError::UnknownWord(_)
        | StoreError::Json(_) => false,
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

    fn file() -> (PathBuf, Store) {
        let dir = std::env::temp_dir().join(format!("as-connections-{}", store::new_id()));
        let store = Store::open(&dir.join(store::FILE_NAME)).unwrap();
        (dir, store)
    }

    #[test]
    fn a_connection_kept_for_long_does_not_stop_the_next_caller() {
        let (dir, store) = file();
        let all = Connections::new(store, Duration::from_millis(100));
        let kept = all.take().unwrap();
        let mut other = all.take().unwrap();
        other
            .create_project(&store::new_id(), "notes", "notes")
            .unwrap();
        drop(other);
        // The next one gets the connection that was given back: none is opened for it.
        assert!(all.idle().is_some());
        let next = all.take().unwrap();
        assert!(all.idle().is_none());
        drop(next);
        assert_eq!(all.take().unwrap().projects().unwrap().len(), 1);
        drop(kept);
        assert_eq!(all.take().unwrap().projects().unwrap().len(), 1);
        drop(all);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// While the only connection is kept (its file doesn't open), a newer rondun writes the store:
    /// this one can't open it any more, and says so instead of waiting for ever.
    #[test]
    fn a_store_this_version_cannot_open_ends_the_wait() {
        let (dir, store) = file();
        let all = Connections::new(store, Duration::from_millis(50));
        let kept = all.take().unwrap();
        let newer = rusqlite::Connection::open(dir.join(store::FILE_NAME)).unwrap();
        newer
            .pragma_update(None, "user_version", 1_000_000)
            .unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                let taken = all.take().map(|_| ());
                let _ = tell.send(taken);
            });
            let taken = told.recv_timeout(GIVE_UP * 2);
            // Given back in any case, or the thread above never ends.
            drop(kept);
            assert!(
                matches!(taken, Ok(Err(StoreError::NewerSchema(1_000_000)))),
                "{taken:?}"
            );
        });
        drop(all);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An error that may pass is tried again, and not for ever.
    #[test]
    fn a_store_that_does_not_open_is_an_error_after_a_while() {
        let (dir, store) = file();
        drop(store);
        // A folder where the file should be, and no connection to wait for. It is inside a folder of
        // this test: opening makes the one around it private, and nobody may do that to `/tmp`.
        let path = dir.join("folder");
        std::fs::create_dir(&path).unwrap();
        let all = Connections {
            path: Some(path),
            idle: Mutex::new(None),
            given_back: Condvar::new(),
            wait: TRY_AGAIN,
            give_up: Duration::from_millis(300),
        };
        assert!(matches!(all.take(), Err(StoreError::Sql(_))));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn callers_take_turns_on_one_connection() {
        let store = Store::open_in_memory().unwrap();
        let all = Connections::new(store, Duration::from_millis(50));
        let held = all.take().unwrap();
        std::thread::scope(|s| {
            // In memory there is no second one: it waits for as long as the first is kept.
            let next = s.spawn(|| all.take().unwrap().projects().unwrap().len());
            std::thread::sleep(Duration::from_millis(200));
            assert!(!next.is_finished());
            drop(held);
            assert_eq!(next.join().unwrap(), 0);
        });
    }
}
