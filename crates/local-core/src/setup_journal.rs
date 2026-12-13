//! The settings writer's journal in the local store, shared by `agent-sync connect` and the
//! core's settings routes ([`crate::local_routes`]), so both see one list of changes.

use rules::Millis;
use settings_writer::{Change, Journal};
use std::path::{Path, PathBuf};

/// The settings changes in the local store's `setup_changes` table. Each call opens the store and
/// does its load, change and save in one write that holds the store's lock.
pub struct StoreJournal {
    pub path: PathBuf,
}

/// How long `connect` keeps trying a busy store (hooks hold its lock for milliseconds).
const JOURNAL_TRIES: u32 = 10;

fn to_row(c: &Change) -> store::SetupChangeRow {
    store::SetupChangeRow {
        id: c.id.clone(),
        tool: c.tool.clone(),
        file: c.file.clone(),
        sha_before: c.sha_before.clone(),
        pieces: c.pieces.clone(),
        created: c.created.clone(),
        created_file: c.created_file,
        backup: c.backup.clone(),
        state: c.state,
        changed_ms: c.changed_ms,
    }
}

fn from_row(r: &store::SetupChangeRow) -> Change {
    Change {
        id: r.id.clone(),
        tool: r.tool.clone(),
        file: r.file.clone(),
        sha_before: r.sha_before.clone(),
        pieces: r.pieces.clone(),
        created: r.created.clone(),
        created_file: r.created_file,
        backup: r.backup.clone(),
        state: r.state,
        changed_ms: r.changed_ms,
    }
}

impl Journal for StoreJournal {
    fn update(&self, f: &mut dyn FnMut(&mut Vec<Change>)) -> std::io::Result<()> {
        let mut store = store::Store::open(&self.path).map_err(std::io::Error::other)?;
        let mut tries = 0;
        loop {
            let result = store.update_setup_changes(now(), &mut |rows| {
                let mut changes: Vec<Change> = rows.iter().map(from_row).collect();
                f(&mut changes);
                *rows = changes.iter().map(to_row).collect();
            });
            match result {
                Err(store::StoreError::Busy) if tries < JOURNAL_TRIES => tries += 1,
                other => return other.map_err(std::io::Error::other),
            }
        }
    }
}

/// Moves the rows of the settings writer's old file, `<data>/setup-changes.json`, into the
/// store, once. Under the file's old lock: read it, add its rows in one write (a row already in
/// the store is left as it is), and only after that write commits, rename the file to
/// `setup-changes.imported-<ms>.json`. A crash before the rename imports the same rows again
/// next time, which adds nothing. Returns how many rows were added.
pub fn import_old_journal(
    folders: &platform::Folders,
    store_path: &Path,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<usize> {
    let file = folders.data().join(OLD_JOURNAL);
    if !file.exists() {
        return Ok(0);
    }
    let _held = platform::FileLock::acquire(
        &folders.locks().join("setup-changes.lock"),
        std::time::Duration::from_secs(5),
    )?;
    let bytes = match std::fs::read(&file) {
        Ok(b) => b,
        // Another process imported it while this one waited for the lock.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let rows: Vec<store::SetupChangeRow> = settings_writer::journal::decode(&bytes)?
        .iter()
        .map(to_row)
        .collect();
    let added = store::Store::open(store_path)
        .and_then(|mut s| s.import_setup_changes(&rows, now()))
        .map_err(std::io::Error::other)?;
    let done = folders
        .data()
        .join(format!("setup-changes.imported-{}.json", now().0));
    rename(&file, &done)?;
    Ok(added)
}

/// The settings writer's old journal file, read once by [`import_old_journal`].
pub const OLD_JOURNAL: &str = "setup-changes.json";

fn now() -> Millis {
    crate::daemon::system_now()
}
