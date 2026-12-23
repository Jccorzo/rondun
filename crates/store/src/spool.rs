//! `spool/`: events the database couldn't take (plan 01, "Two tools writing at once"). When the
//! write lock isn't free in 500 ms, the hook writes its event here as a whole file and the tool
//! goes on. The next hook that gets the lock, or the core, reads the files back in order.
//!
//! Each file is written whole ([`platform::replace_private_file`]: a temporary file, then a
//! rename), so a reader never sees half an event. A file is deleted only after its event is
//! committed; a crash in between applies it again, which changes nothing, because an event older
//! than the session's last one is dropped (`rules::session::event_applies`) and a repeat key is
//! applied once. A file that isn't an event is renamed `*.bad` and left for `doctor`.

use crate::sessions::{self, Event, EventAnswer};
use crate::{FILE_NAME, Result, Store, StoreError};
use rules::Millis;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A temporary file older than this was left by a crash, and is removed.
const STALE_TEMPORARY: Millis = Millis::HOUR;

/// Writes one event to the spool folder, whole. Returns the file's path.
pub fn write(dir: &Path, event: &Event) -> io::Result<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    platform::make_private_dir(dir)?;
    let name = format!(
        "{:020}-{}-{}.json",
        event.seq.max(0),
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    );
    let path = dir.join(name);
    let bytes = serde_json::to_vec(event).map_err(io::Error::other)?;
    platform::replace_private_file(&path, &bytes)?;
    Ok(path)
}

/// What [`Store::drain_spool`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drained {
    /// Files read back and removed: applied, late, repeated or refused for good.
    pub done: usize,
    /// Files left because the store was busy.
    pub left: usize,
    /// Files that weren't events, renamed `*.bad`.
    pub bad: usize,
}

fn spooled_files(dir: &Path, now: Millis) -> io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') && name.ends_with(".tmp") {
            let age = entry
                .metadata()?
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| now.0 - d.as_millis() as i64)
                .unwrap_or(0);
            if age > STALE_TEMPORARY.0 {
                let _ = std::fs::remove_file(entry.path());
            }
            continue;
        }
        if name.ends_with(".json") {
            files.push(entry.path());
        }
    }
    // The names start with the event's number: oldest first.
    files.sort();
    Ok(files)
}

impl Store {
    /// Reads the spooled events back in order, each in its own write, and removes each file
    /// once its event is committed. Stops, leaving the rest, when the store is busy.
    pub fn drain_spool(&mut self, dir: &Path, now: Millis) -> Result<Drained> {
        let files = spooled_files(dir, now)?;
        let mut out = Drained::default();
        for (i, path) in files.iter().enumerate() {
            let bytes = match std::fs::read(path) {
                Ok(b) => b,
                // Another drainer took it.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let event: Event = match serde_json::from_slice(&bytes) {
                Ok(e) => e,
                Err(_) => {
                    let mut bad = path.clone().into_os_string();
                    bad.push(".bad");
                    std::fs::rename(path, bad)?;
                    out.bad += 1;
                    continue;
                }
            };
            match self.write(now, |tx| sessions::apply(tx, &event, now)) {
                Ok(_) | Err(StoreError::Refused(_)) => {}
                Err(StoreError::Busy) => {
                    out.left = files.len() - i;
                    return Ok(out);
                }
                Err(e) => return Err(e),
            }
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            out.done += 1;
        }
        Ok(out)
    }
}

/// What [`record`] did with an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recorded {
    /// Applied to the store; the answer for the tool.
    Applied(Box<EventAnswer>),
    /// The store was busy: the event waits in this file.
    Spooled(PathBuf),
}

/// What a hook does with one event: open the store in `data_dir`, read back what the spool holds,
/// then apply the event, in short writes that each wait at most [`crate::LOCK_WAIT`] for the
/// lock. When the lock isn't free, the event goes to `data_dir/spool/` and the tool goes on.
pub fn record(data_dir: &Path, event: &Event, now: Millis) -> Result<Recorded> {
    let spool = data_dir.join("spool");
    let mut store = match Store::open(&data_dir.join(FILE_NAME)) {
        Ok(s) => s,
        Err(StoreError::Busy) => return Ok(Recorded::Spooled(write(&spool, event)?)),
        Err(e) => return Err(e),
    };
    store.drain_spool(&spool, now)?;
    crate::marks::mark("spool drained");
    let applied = store.apply_event(event, now);
    crate::marks::mark("event applied");
    match applied {
        Ok(answer) => Ok(Recorded::Applied(Box::new(answer))),
        Err(StoreError::Busy) => Ok(Recorded::Spooled(write(&spool, event)?)),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::session::{HookEvent, SessionState};

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("as-spool-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn spooled_events_are_read_back_in_order_and_removed() {
        let d = dir("order");
        let spool = d.join("spool");
        write(&spool, &event(HookEvent::TurnDone, 2)).unwrap();
        write(&spool, &event(HookEvent::Start, 1)).unwrap();
        std::fs::write(spool.join("junk.json"), b"not an event").unwrap();
        let mut s = Store::open(&d.join(FILE_NAME)).unwrap();
        let drained = s.drain_spool(&spool, T0).unwrap();
        assert_eq!(
            drained,
            Drained {
                done: 2,
                left: 0,
                bad: 1
            }
        );
        let r = s.repository_by_key("path:/work/app", T0).unwrap().unwrap();
        let open = s.open_sessions(&r.id, T0).unwrap();
        assert_eq!(open[0].state, SessionState::Idle);
        let names: Vec<_> = std::fs::read_dir(&spool)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["junk.json.bad"]);
        // Windows deletes no file that is open: close the store first.
        drop(s);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_busy_store_spools_and_the_next_hook_reads_it_back() {
        let d = dir("busy");
        let db = d.join(FILE_NAME);
        let holder = Store::open(&db).unwrap();
        // Another writer holds the lock.
        holder.conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let start = std::time::Instant::now();
        let got = record(&d, &event(HookEvent::Start, 1), T0).unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        let Recorded::Spooled(path) = got else {
            panic!("not spooled: {got:?}")
        };
        assert!(path.exists());
        holder.conn.execute_batch("COMMIT").unwrap();
        let Recorded::Applied(answer) = record(&d, &event(HookEvent::Prompt, 2), T0).unwrap()
        else {
            panic!()
        };
        assert!(!path.exists());
        assert_eq!(answer.session.unwrap().state, SessionState::Working);
        drop(holder);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_crash_after_commit_but_before_delete_changes_nothing_on_replay() {
        let d = dir("replay");
        let spool = d.join("spool");
        let mut s = Store::open(&d.join(FILE_NAME)).unwrap();
        let e = event(HookEvent::TurnDone, 5);
        s.apply_event(&event(HookEvent::Start, 1), T0).unwrap();
        s.apply_event(&e, T0).unwrap();
        s.apply_event(&event(HookEvent::Prompt, 6), T0).unwrap();
        // The file of the event already applied is still there.
        write(&spool, &e).unwrap();
        assert_eq!(s.drain_spool(&spool, T0).unwrap().done, 1);
        let r = s.repository_by_key("path:/work/app", T0).unwrap().unwrap();
        assert_eq!(
            s.open_sessions(&r.id, T0).unwrap()[0].state,
            SessionState::Working
        );
        drop(s);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
