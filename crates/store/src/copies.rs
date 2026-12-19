//! Copies of the store taken before a newer program migrates it (plan 01, "Start, update,
//! uninstall": "Copy the database", then "The new version upgrades the database in one
//! transaction").
//!
//! The copy is taken by the program that is about to migrate, while it holds the migration's
//! write transaction (`BEGIN IMMEDIATE`, the store's lock) and after it has read the version
//! again under that lock: so the copy is the exact database the migration starts from, no writer
//! can come between the two, and a second process that waited for the lock finds the store
//! migrated and takes no copy. It uses SQLite's backup API, never a file copy, so a WAL file's
//! pages are in it. SQLite refuses a backup from a connection in a write transaction, so the
//! copy reads through a second, read-only connection: in WAL mode a reader goes on beside the
//! writer, and sees the store as the last commit left it. A migration that fails rolls back and leaves the store as it was; the copy is there in
//! case one that succeeded turns out wrong, and an older program opens it as it is.
//!
//! Copies live in `backups/` beside the store, as `local-<n>-v<version>.db`: `n` counts up, and
//! `version` is the schema the copy holds. Each is written to a part file first and renamed
//! into place whole; the newest [`KEEP`] stay. A part file a crash left is deleted the next
//! time a copy is taken.

use crate::Result;
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

/// How many copies stay (plan 01 names no number).
pub const KEEP: usize = 3;

/// The folder beside the store that holds the copies (`platform::Folders::backups`).
pub const FOLDER: &str = "backups";

const PREFIX: &str = "local-";
const PART: &str = ".local-copy.part";

/// The folder of the copies of the store at `db`.
pub fn folder(db: &Path) -> PathBuf {
    db.parent().unwrap_or(Path::new(".")).join(FOLDER)
}

/// The copy's number and schema version, from its name.
fn parse(name: &str) -> Option<(u64, i64)> {
    let rest = name.strip_prefix(PREFIX)?.strip_suffix(".db")?;
    let (n, v) = rest.split_once("-v")?;
    Some((n.parse().ok()?, v.parse().ok()?))
}

/// The copies of the store at `db`, newest first, with the schema version each holds.
pub fn list(db: &Path) -> Result<Vec<(PathBuf, i64)>> {
    let dir = folder(db);
    let mut found = Vec::new();
    match std::fs::read_dir(&dir) {
        Ok(entries) => {
            for e in entries {
                let e = e?;
                if let Some((n, v)) = parse(&e.file_name().to_string_lossy()) {
                    found.push((n, e.path(), v));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    found.sort_by_key(|c| std::cmp::Reverse(c.0));
    Ok(found.into_iter().map(|(_, p, v)| (p, v)).collect())
}

/// Copies the store at `db`, at schema `version`, into a new copy, then deletes all but the
/// newest [`KEEP`]. The caller holds the store's write lock and has written nothing yet.
pub(crate) fn take(db: &Path, version: i64) -> Result<PathBuf> {
    let conn = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let read: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if read != version {
        return Err(crate::StoreError::Io(std::io::Error::other(format!(
            "the store changed under its lock: version {read}, not {version}"
        ))));
    }
    let dir = folder(db);
    platform::make_private_dir(&dir)?;
    let part = dir.join(PART);
    // A part file is only ever one a crash left: the lock is held.
    for leftover in [part.clone(), dir.join(format!("{PART}-journal"))] {
        match std::fs::remove_file(&leftover) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let next = list(db)?
        .first()
        .and_then(|(p, _)| parse(&p.file_name()?.to_string_lossy()))
        .map_or(1, |(n, _)| n + 1);
    {
        let mut copy = Connection::open(&part)?;
        {
            let backup = Backup::new(&conn, &mut copy)?;
            // All pages in one step: the lock is ours, nothing changes under it.
            match backup.step(-1)? {
                StepResult::Done => {}
                other => {
                    return Err(crate::StoreError::Io(std::io::Error::other(format!(
                        "the copy of the store didn't finish: {other:?}"
                    ))));
                }
            }
        }
        // One file that stands alone, whatever the store's journal.
        let _: String = copy.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
    }
    // Windows flushes only a file opened for writing: a read-only handle is refused.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&part)?
        .sync_all()?;
    let path = dir.join(format!("{PREFIX}{next:06}-v{version}.db"));
    std::fs::rename(&part, &path)?;
    for (old, _) in list(db)?.into_iter().skip(KEEP) {
        std::fs::remove_file(old)?;
    }
    Ok(path)
}
