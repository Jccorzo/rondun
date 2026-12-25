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

mod asides;
mod big_files;
mod board;
mod claims;
mod cloud_projects;
pub mod copies;
mod deliveries;
mod error;
mod items;
#[cfg(test)]
mod kept_tests;
mod launches;
pub mod loops;
mod machine;
mod moves;
mod outbox;
pub mod pilot;
pub mod probes;
mod project_files;
mod project_links;
mod projects;
mod repositories;
mod save_nudge;
pub mod schema;
mod sending;
mod sent;
mod session_links;
mod sessions;
mod settings;
mod setup;
pub mod spool;
mod stops;
mod takeovers;
mod tallies;
mod team;
mod team_cache;
mod team_links;
mod tool_events;
mod tool_process;

pub use asides::AsideRow;
pub use big_files::{FilesSettingsRow, TransferRow, TransferStart};
pub use claims::{ClaimRow, Taken};
pub use cloud_projects::CloudProjects;
pub use deliveries::{DeliveriesDue, TakenMessages};
pub use error::StoreError;
pub use items::ItemRow;
pub use launches::Launch;
pub use loops::ToolDigest;
pub use machine::MachineCheck;
pub use moves::MoveRow;
pub use outbox::{OutboxKind, OutboxRow};
pub use project_files::{
    BigPlaced, DiskChange, DiskStat, FileRow, HeadSeen, PendingWrite, VersionRow, WriteAnswer,
};
pub use project_links::{Former, GoneFolder, IntoTeams};
pub use projects::{ProjectRow, ShortcutRow};
pub use repositories::{RepositoryRow, RepositorySpec};
pub use save_nudge::SaveNudgeFacts;
pub use sent::{QueuedMessage, ReadMessages};
pub use session_links::{LinkCandidate, LinkRow, LinkSaid, LinkedPlan, Near, WorkAfter};
pub use sessions::{Event, EventAnswer, EventOutcome, SessionRow};
pub use setup::SetupChangeRow;
pub use takeovers::{PendingOldStop, Restated, TakeoverRow};
pub use tallies::{LedgerFacts, StopFact};
pub use team::TeamCopy;
pub use team_cache::{BRIEFING, SessionAccessRow, TeamCacheRow};
pub use team_links::{RemoteCandidate, RemoteSession, TeamLinkRow};
pub use tool_process::{RunBy, ToolProcess};

use rules::Millis;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

/// The store's file name inside the data folder.
pub const FILE_NAME: &str = "local.db";

/// How long a write waits for the lock before the event goes to the spool (plan 01, section 2).
pub const LOCK_WAIT: Duration = Duration::from_millis(500);

/// How many prepared statements a connection keeps: more than the core's rounds and the desktop
/// app's questions use on one (85). One that was dropped is prepared again, and that costs more
/// than most reads. So does one with a bound `LIMIT ?`: SQLite prepares it again at each use. A
/// limit is part of the text.
const KEPT_STATEMENTS: usize = 128;

pub type Result<T> = std::result::Result<T, StoreError>;

/// An open store: one connection.
pub struct Store {
    conn: Connection,
}

/// The store's file held open by a program that opens the store several times, as a hook does.
///
/// Whenever a store's last connection closes, SQLite writes its log back into the file, forces both
/// to the disk and deletes the log, and the next one to open it starts a new log. While this is
/// held, that happens once: at its own end, or never when another program has the store open.
/// Each of these is a wait for the disk, and on a busy one they add up to a hook's whole time.
pub struct HeldOpen {
    _conn: Connection,
}

impl HeldOpen {
    /// Holds the store at `path`. The first event on a machine makes the store, and is held up the
    /// most, so a store that isn't there yet is made here. `None` when it can't be opened now: this
    /// only saves time, so for a store that is there it never waits for a lock.
    pub fn of(path: &Path) -> Option<HeldOpen> {
        if !path.exists() {
            let made = Store::open(path).ok()?;
            return Some(HeldOpen { _conn: made.conn });
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        conn.busy_timeout(Duration::ZERO).ok()?;
        // A connection counts from its first read.
        conn.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))
            .ok()?;
        Some(HeldOpen { _conn: conn })
    }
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

    /// The store's file; `None` for a store in memory.
    pub fn path(&self) -> Option<&Path> {
        self.conn.path().filter(|p| !p.is_empty()).map(Path::new)
    }

    /// A store in memory, for tests.
    pub fn open_in_memory() -> Result<Store> {
        Store::setup(Connection::open_in_memory()?)
    }

    fn setup(conn: Connection) -> Result<Store> {
        Store::setup_with(conn, schema::MIGRATIONS, schema::VERSION)
    }

    /// [`Store::setup`] with the migration steps up to `target`: the real ones, or in a test
    /// one that fails on purpose.
    fn setup_with(conn: Connection, steps: &[(i64, schema::Step)], target: i64) -> Result<Store> {
        conn.busy_timeout(LOCK_WAIT)?;
        // WAL: many readers, one writer. FULL: each commit is on disk (plan 01, section 2).
        let mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .map_err(StoreError::from)?;
        let _ = mode; // `memory` for an in-memory store.
        conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")?;
        conn.set_prepared_statement_cache_capacity(KEPT_STATEMENTS);
        let mut store = Store { conn };
        store.migrate(steps, target)?;
        store.conn.execute_batch(&schema::views())?;
        Ok(store)
    }

    fn migrate(&mut self, steps: &[(i64, schema::Step)], target: i64) -> Result<()> {
        // In one read transaction, so the number and the tables are of one moment.
        let read = self.conn.transaction()?;
        let version = schema::version_of(&read, steps, target)?;
        read.commit()?;
        if version == target {
            return Ok(());
        }
        // A step may make a table again (SQLite can't change a column in place): with foreign
        // keys on, dropping the old table would delete every row that refers to it. They can
        // only be turned off outside a transaction; they are checked and turned on again after.
        self.conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
        let migrated = self.migrate_steps(steps, target);
        self.conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        migrated
    }

    fn migrate_steps(&mut self, steps: &[(i64, schema::Step)], target: i64) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another process may have migrated while this one waited for the lock. Of a store that
        // isn't this program's no copy is taken either: it could push out the one from before.
        let version = schema::version_of(&tx, steps, target)?;
        // A store that has data and is about to change is copied first, under this same lock
        // ([`copies`]). A new store, or one another process migrated meanwhile, isn't.
        if version > 0
            && version < target
            && let Some(path) = tx.path().filter(|p| !p.is_empty())
        {
            copies::take(std::path::Path::new(path), version)?;
        }
        for (step, sql) in steps {
            if version < *step {
                tx.execute_batch(&sql())?;
            }
        }
        // Checked before the commit: a step that left a row referring to nothing is undone.
        let broken: Option<String> = tx
            .query_row("PRAGMA foreign_key_check", [], |r| r.get(0))
            .optional()?;
        if let Some(table) = broken {
            return Err(StoreError::Refused(rules::Refusal::with_message(
                rules::Code::WrongState,
                format!("After the migration, {table} has rows that refer to nothing."),
            )));
        }
        schema::set_version(&tx, target)?;
        tx.commit()?;
        Ok(())
    }

    /// Sets the clock the views read. Every read and write calls it first.
    fn set_now(conn: &Connection, now: Millis) -> Result<()> {
        conn.prepare_cached("UPDATE temp.clock SET now = ?1")?
            .execute([now.0])?;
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

    /// While the file is held, closing the store leaves its log; the end of the hold tidies up. A
    /// store that isn't there yet is made and held; one that is there never makes the hold wait.
    #[test]
    fn a_held_store_is_tidied_up_once() {
        let dir = std::env::temp_dir().join(format!("as-store-held-{}", new_id()));
        let path = dir.join(FILE_NAME);
        let log = dir.join(format!("{FILE_NAME}-wal"));
        let write = || {
            let mut s = Store::open(&path).unwrap();
            s.machine_id(Millis(1)).unwrap();
        };
        let first = HeldOpen::of(&path).unwrap();
        write();
        assert!(log.exists(), "the first event on a machine");
        drop(first);
        assert!(!log.exists());
        write();
        assert!(!log.exists(), "tidied up at each close");
        let held = HeldOpen::of(&path).unwrap();
        write();
        write();
        assert!(log.exists());
        // Someone writes: holding goes on without waiting.
        let mut busy = Store::open(&path).unwrap();
        let writing = busy
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let started = std::time::Instant::now();
        assert!(HeldOpen::of(&path).is_some());
        assert!(started.elapsed() < LOCK_WAIT);
        drop(writing);
        drop(busy);
        assert!(log.exists());
        drop(held);
        assert!(!log.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A store at version 2, with a repository and a session, gets the settings changes' table
    /// and keeps its rows.
    #[test]
    fn a_version_2_store_moves_to_the_newest_and_keeps_its_rows() {
        let dir = std::env::temp_dir().join(format!("as-store-v2-{}", new_id()));
        let path = dir.join(FILE_NAME);
        std::fs::create_dir_all(&dir).unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&schema::version_1()).unwrap();
            conn.execute_batch(&schema::version_2()).unwrap();
            conn.execute_batch(
                "INSERT INTO repositories (id, root_key, name) VALUES ('r', 'github:1', 'shop');
                 INSERT INTO sessions (id, repository_id, handle, agent, external_id, machine_id,
                   started_at, last_event_at, last_event_seq, fresh_until)
                 VALUES ('s', 'r', 'brisk-otter', 'claude-code', 'conv-1', 'm', 1, 1, 1, 1);
                 PRAGMA user_version = 2;",
            )
            .unwrap();
        }
        let mut s = Store::open(&path).unwrap();
        let v: i64 = s
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, schema::VERSION);
        assert_eq!(
            s.session("s", Millis(1)).unwrap().handle,
            rules::session::handle("s")
        );
        assert!(s.setup_changes(Millis(1)).unwrap().is_empty());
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

    /// A store at version 2, with realistic rows and two takeovers, keeps them through the
    /// upgrade, as decided on this machine.
    #[test]
    fn version_2_takeovers_are_kept_by_the_upgrade() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute_batch(&schema::version_1()).unwrap();
        conn.execute_batch(&schema::version_2()).unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 2;
             INSERT INTO repositories (id, root_key, name) VALUES ('r-1', 'path:/work/app', 'app');
             INSERT INTO sessions (id, repository_id, handle, agent, external_id, machine_id,
               state, started_at, last_event_at, last_event_seq, fresh_until, ended_at)
               VALUES ('s-old', 'r-1', 'old-1', 'claude-code', 'conv-old', 'm-1', 'taken_over',
                       1, 2, 2, 3, 4),
                      ('s-new', 'r-1', 'new-1', 'codex', 'conv-new', 'm-1', 'working',
                       3, 4, 4, 5, NULL);
             INSERT INTO items (id, repository_id, source, title, created_at, started_by)
               VALUES ('i-1', 'r-1', 'local', 'Add a stats command', 1, 's-old');
             INSERT INTO takeovers (id, item_id, from_session, reason, state, to_session,
               from_seq, restated, offered_at, offered_until)
               VALUES ('t-1', 'i-1', 's-old', 'person', 'confirmed', 's-new', 3,
                       '{\"goal\":\"g\"}', 3, 99),
                      ('t-2', 'i-1', 's-old', 'limit', 'offered', NULL, NULL, NULL, 5, 99);",
        )
        .unwrap();
        let mut s = Store::setup(conn).unwrap();
        let t1 = s.takeover("t-1", Millis(10)).unwrap();
        assert!(!t1.on_server);
        assert_eq!(t1.to_session.as_deref(), Some("s-new"));
        assert_eq!(t1.from_seq, Some(3));
        assert_eq!(t1.restated.as_deref(), Some("{\"goal\":\"g\"}"));
        let t2 = s.takeover("t-2", Millis(10)).unwrap();
        assert_eq!(t2.state, rules::takeover::TakeoverState::Offered);
        // The one-open-offer index came back with the table.
        assert!(
            s.record_team_offer(
                "t-3",
                "i-1",
                "s-old",
                rules::takeover::TakeoverReason::Person,
                Millis(99),
                Millis(10)
            )
            .is_ok(),
            "a new offer cancels the open one"
        );
        assert_eq!(
            s.takeover("t-2", Millis(10)).unwrap().state,
            rules::takeover::TakeoverState::Cancelled
        );
        let v: i64 = s
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, schema::VERSION);
    }

    /// A store with a repository in a temporary folder, at the current schema.
    fn store_with_a_row(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("as-store-{name}-{}", new_id()));
        let path = dir.join(FILE_NAME);
        let s = Store::open(&path).unwrap();
        s.conn()
            .execute(
                "INSERT INTO repositories (id, root_key, name) VALUES ('r', 'github:1', 'shop')",
                [],
            )
            .unwrap();
        drop(s);
        (dir, path)
    }

    /// Opens the store at `path` as a program whose schema goes one step past this one's, with
    /// `step` as that step.
    fn open_as_newer(path: &Path, extra: &[(i64, schema::Step)]) -> Result<Store> {
        let conn = Connection::open(path).unwrap();
        let mut steps = schema::MIGRATIONS.to_vec();
        steps.extend_from_slice(extra);
        let target = steps.last().unwrap().0;
        Store::setup_with(conn, &steps, target)
    }

    fn version_of(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    }

    fn repositories(conn: &Connection) -> i64 {
        conn.query_row("SELECT count(*) FROM repositories", [], |r| r.get(0))
            .unwrap()
    }

    /// A newer program whose migration fails half way: the store is left as it was, and the
    /// copy taken before it opens in the old program with its rows.
    #[test]
    fn a_failed_migration_leaves_the_store_and_a_copy_the_old_program_opens() {
        fn broken() -> String {
            "CREATE TABLE extra (id TEXT); INSERT INTO nowhere VALUES (1);".into()
        }
        let (dir, path) = store_with_a_row("broken");
        assert!(open_as_newer(&path, &[(schema::VERSION + 1, broken)]).is_err());

        // The store: rolled back, and the old program opens it.
        let old = Store::open(&path).unwrap();
        assert_eq!(version_of(old.conn()), schema::VERSION);
        assert_eq!(repositories(old.conn()), 1);
        let extra: i64 = old
            .conn()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'extra'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(extra, 0);
        drop(old);

        // The copy: one file, the old schema, the same rows, and the old program opens it.
        let copies = copies::list(&path).unwrap();
        assert_eq!(copies.len(), 1, "{copies:?}");
        let (copy, held) = &copies[0];
        assert_eq!(*held, schema::VERSION);
        let names: Vec<String> = std::fs::read_dir(copies::folder(&path))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names.len(),
            1,
            "no part or journal file beside it: {names:?}"
        );
        let from_copy = Store::open(copy).unwrap();
        assert_eq!(version_of(from_copy.conn()), schema::VERSION);
        assert_eq!(repositories(from_copy.conn()), 1);
        drop(from_copy);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Two builds that were never released gave one number to different tables. By the number the
    /// store of the one is up to date for the other: its tables say that it isn't.
    #[test]
    fn a_store_at_the_newest_number_with_another_builds_tables_is_refused() {
        fn ours() -> String {
            "CREATE TABLE extra (id TEXT);".into()
        }
        fn theirs() -> String {
            "CREATE TABLE other (id TEXT);".into()
        }
        let (dir, path) = store_with_a_row("other");
        let next = schema::VERSION + 1;
        for _ in 0..2 {
            let own = open_as_newer(&path, &[(next, theirs)]).unwrap();
            assert_eq!(repositories(own.conn()), 1);
        }
        match open_as_newer(&path, &[(next, ours)]) {
            Err(StoreError::OtherBuild(v)) => assert_eq!(v, next),
            other => panic!("{:?}", other.map(|_| "opened")),
        }
        drop(open_as_newer(&path, &[(next, theirs)]).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A newer program moved the store while this one waited for its lock: it is newer then, and
    /// its number stays.
    #[test]
    fn a_store_that_became_newer_while_this_program_waited_is_left_as_it_is() {
        let (dir, path) = store_with_a_row("raced");
        let mut newer = Connection::open(&path).unwrap();
        newer
            .pragma_update(None, "user_version", schema::RELEASED[0])
            .unwrap();
        let tx = newer
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let waits = std::thread::spawn({
            let path = path.clone();
            move || Store::open(&path).map(|_| ())
        });
        std::thread::sleep(LOCK_WAIT / 4);
        tx.pragma_update(None, "user_version", 99).unwrap();
        tx.commit().unwrap();
        let got = waits.join().unwrap();
        assert!(matches!(got, Err(StoreError::NewerSchema(99))), "{got:?}");
        assert_eq!(version_of(&newer), 99);
        drop(newer);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Each migration of a store with data is copied first; the newest three copies stay. A new
    /// store and one already current aren't copied.
    #[test]
    fn the_newest_three_copies_stay() {
        fn nothing() -> String {
            "SELECT 1;".into()
        }
        let (dir, path) = store_with_a_row("keep");
        assert!(copies::list(&path).unwrap().is_empty(), "a new store");
        drop(Store::open(&path).unwrap());
        assert!(copies::list(&path).unwrap().is_empty(), "already current");

        let v = schema::VERSION;
        let mut extra: Vec<(i64, schema::Step)> = Vec::new();
        for n in 1..=5 {
            extra.push((v + n, nothing));
            let s = open_as_newer(&path, &extra).unwrap();
            assert_eq!(version_of(s.conn()), v + n);
        }
        let held: Vec<i64> = copies::list(&path)
            .unwrap()
            .into_iter()
            .map(|(_, h)| h)
            .collect();
        assert_eq!(held, [v + 4, v + 3, v + 2], "newest first");
        // A part file a crash left is deleted by the next copy.
        std::fs::write(copies::folder(&path).join(".local-copy.part"), b"half").unwrap();
        extra.push((v + 6, nothing));
        drop(open_as_newer(&path, &extra).unwrap());
        assert_eq!(
            std::fs::read_dir(copies::folder(&path)).unwrap().count(),
            copies::KEEP
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod stop_tests {
    use crate::{sessions::tests::event, test_support::*};
    use rules::session::{HookEvent, PauseReason};

    #[test]
    fn a_usage_limit_pause_opens_exactly_one_stop() {
        let mut db = store();
        let mut e = event(HookEvent::TurnFailed, 1);
        e.reason = Some(api::Word(PauseReason::RateLimit));
        db.apply_event(&e, T0).unwrap();
        db.apply_event(&e, T0).unwrap();
        let count = || {
            db.conn
                .query_row(
                    "SELECT count(*) FROM stops WHERE kind='limit' AND state='open'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        assert_eq!(count(), 1);
        db.apply_event(&event(HookEvent::Prompt, 2), T0).unwrap();
        assert!(db.open_stops(T0).unwrap().is_empty());
        e.seq = 3;
        db.apply_event(&e, T0).unwrap();
        assert_eq!(db.open_stops(T0).unwrap().len(), 1);
        db.apply_event(&event(HookEvent::End, 4), T0).unwrap();
        let open = db.open_stops(T0).unwrap();
        assert_eq!(open.len(), 1);
        assert!(db.drop_stop(open[0].id.as_str(), T0).unwrap());
        db.apply_event(&event(HookEvent::End, 5), T0).unwrap();
        db.sweep_stops(T0).unwrap();
        assert!(db.open_stops(T0).unwrap().is_empty());
    }
}
