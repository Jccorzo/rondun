//! The local store: one SQLite file per person and machine (plan 01, section 2 "Storage").
//!
//! Tables mirror the server's, with whole numbers for times and without people and teams. The
//! derived states are SQLite views built from `rules::sql`, never written twice ([`schema`]).
//! Each hook event is one short transaction that takes the write lock first
//! (`BEGIN IMMEDIATE`); if the lock isn't free in 500 ms, the event goes to `spool/`
//! ([`spool`]) and the tool goes on.
//!
//! Every write takes `now` from its caller: the machine's clock for a repository whose home is
//! this machine, the server's for a team one. Every move is decided by `rules`; the store reads
//! the facts and runs the statements, with the old state in each `WHERE`.

mod board;
mod claims;
mod error;
mod items;
mod machine;
mod outbox;
mod repositories;
pub mod schema;
mod sessions;
pub mod spool;
mod takeovers;
mod team;
mod tool_process;

pub use claims::{ClaimRow, Taken};
pub use error::StoreError;
pub use items::ItemRow;
pub use machine::MachineCheck;
pub use outbox::{OutboxKind, OutboxRow};
pub use repositories::{RepositoryRow, RepositorySpec};
pub use sessions::{Event, EventAnswer, EventOutcome, SessionRow};
pub use takeovers::{OFFER_FOR, Restated, TakeoverRow};
pub use team::TeamCopy;
pub use tool_process::ToolProcess;

use rules::Millis;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

/// The store's file name inside the data folder.
pub const FILE_NAME: &str = "local.db";

/// How long a write waits for the lock before the event goes to the spool (plan 01, section 2).
pub const LOCK_WAIT: Duration = Duration::from_millis(500);

pub type Result<T> = std::result::Result<T, StoreError>;

/// An open store: one connection.
pub struct Store {
    conn: Connection,
}

/// A new id for a record made on this machine: a UUID (plan 01, "Every record gets its final id
/// on the machine, when it is made").
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl Store {
    /// Opens the store at `path`, creating it and its private folder if needed, and brings its
    /// schema up to date. Waits at most [`LOCK_WAIT`] for another writer.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            platform::make_private_dir(parent)?;
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Store::setup(conn)
    }

    /// A store in memory, for tests.
    pub fn open_in_memory() -> Result<Store> {
        Store::setup(Connection::open_in_memory()?)
    }

    fn setup(conn: Connection) -> Result<Store> {
        conn.busy_timeout(LOCK_WAIT)?;
        // WAL: many readers, one writer. FULL: each commit is on disk (plan 01, section 2).
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .map_err(StoreError::from)?;
        let _ = mode; // `memory` for an in-memory store.
        conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")?;
        let mut store = Store { conn };
        store.migrate()?;
        store.conn.execute_batch(&schema::views())?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == schema::VERSION {
            return Ok(());
        }
        if version > schema::VERSION {
            return Err(StoreError::NewerSchema(version));
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another process may have migrated while this one waited for the lock.
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 1 {
            tx.execute_batch(&schema::version_1())?;
        }
        if version < 2 {
            tx.execute_batch(&schema::version_2())?;
        }
        if version < 3 {
            tx.execute_batch(&schema::version_tool_process())?;
        }
        tx.execute_batch(&format!("PRAGMA user_version = {}", schema::VERSION))?;
        tx.commit()?;
        Ok(())
    }

    /// Sets the clock the views read. Every read and write calls it first.
    fn set_now(conn: &Connection, now: Millis) -> Result<()> {
        conn.execute("UPDATE temp.clock SET now = ?1", [now.0])?;
        Ok(())
    }

    /// Runs `f` in one write transaction that takes the write lock first (`BEGIN IMMEDIATE`),
    /// with the views' clock at `now`. A lock not free within [`LOCK_WAIT`] is [`StoreError::Busy`].
    pub(crate) fn write<T>(
        &mut self,
        now: Millis,
        f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        Store::set_now(&self.conn, now)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// Runs `f` in one read transaction, with the views' clock at `now`.
    pub(crate) fn read<T>(
        &mut self,
        now: Millis,
        f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        Store::set_now(&self.conn, now)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Deferred)?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// The connection, for tests of this crate.
    #[cfg(test)]
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    pub const T0: Millis = Millis(1_800_000_000_000);

    pub fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    pub fn repo(store: &mut Store) -> RepositoryRow {
        store
            .ensure_repository(
                &RepositorySpec {
                    root_key: "path:/work/app".into(),
                    name: "app".into(),
                },
                T0,
            )
            .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_is_bundled() {
        assert!(rusqlite::version_number() >= 3_045_000);
    }

    #[test]
    fn a_file_store_is_wal_and_reopens_without_migrating_again() {
        let dir = std::env::temp_dir().join(format!("as-store-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("data").join(FILE_NAME);
        {
            let s = Store::open(&path).unwrap();
            let mode: String = s
                .conn()
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode, "wal");
        }
        let s = Store::open(&path).unwrap();
        let v: i64 = s
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, schema::VERSION);
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let s = Store::open_in_memory().unwrap();
        s.conn().execute_batch("PRAGMA user_version = 99").unwrap();
        let Store { conn } = s;
        assert!(matches!(
            Store::setup(conn),
            Err(StoreError::NewerSchema(99))
        ));
    }
}
