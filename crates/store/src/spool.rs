//! `spool/`: events the database couldn't take (plan 01, "Two tools writing at once"). When the
//! write lock isn't free in 500 ms, or the store can't be written at all (a newer rondun changed
//! it, a disk error), the hook writes its event here as a whole file and the tool goes on. The
//! next hook that gets the lock, or the core, reads the files back in order.
//!
//! Two kinds of files, both named after the event's number:
//!
//! - `*.json`: an [`Event`];
//! - `*.event`: an [`Unplaced`] one. The hook's time was over before it knew the repository, which
//!   is found when the file is read back. A rondun from before these files leaves them alone.
//!
//! Each file is written whole ([`platform::replace_private_file`]: a temporary file, then a
//! rename), so a reader never sees half an event. A file is deleted only after its event is
//! committed; a crash in between applies it again, which changes nothing, because an event older
//! than the session's last one is dropped (`rules::session::event_applies`) and a repeat key is
//! applied once. A file that isn't an event is renamed `*.bad` and left for `doctor`.
//!
//! Hooks, the core and a commit read the folder at the same time. A file that is gone was taken by
//! another one, and one that can't be read or applied now stays for the next time: neither holds
//! up the files after it, nor the event of the hook that reads.

use crate::sessions::{self, Event, EventAnswer};
use crate::{FILE_NAME, Result, Store, StoreError, repositories};
use rules::session::HookEvent;
use rules::{ClosedList, Millis};
use rusqlite::{Transaction, params};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A temporary file older than this was left by a crash, and is removed.
const STALE_TEMPORARY: Millis = Millis::HOUR;

/// The most files the folder holds. More only come together when nobody can read them back for
/// days; the events after that are lost, as without a spool.
const MOST: usize = if cfg!(test) { 600 } else { 5_000 };

const PLACED: &str = ".json";
const UNPLACED: &str = ".event";

/// An event the hook kept before it knew the repository. It is no [`Event`] for the store until
/// the repository is found: the one its conversation has a session in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unplaced(Event);

impl Unplaced {
    /// `event` without its repository, and without its files, which are named from there. Its
    /// `folder` is the one the tool works in.
    pub fn new(event: Event) -> Unplaced {
        Unplaced(Event {
            root_key: String::new(),
            repository_name: String::new(),
            paths: Vec::new(),
            ..event
        })
    }

    /// The event in its repository: one its conversation has a session in on this machine. Work in
    /// several repositories makes a session in each; then it is the one whose checkout holds the
    /// folder, else the one that was heard from last. `None` without a session: an end or a failed
    /// turn then has nothing to change, and the conversation's next event starts one.
    fn place(self, tx: &Transaction<'_>) -> Result<Option<Event>> {
        let mut event = self.0;
        let machine = crate::machine::id(tx)?;
        let mut stmt = tx.prepare_cached(
            "SELECT r.root_key, r.name, c.folder
               FROM sessions s
               JOIN repositories r ON r.id = s.repository_id
               LEFT JOIN checkouts c ON c.repository_id = r.id
              WHERE s.agent = ?1 AND s.machine_id = ?2 AND s.external_id = ?3
              ORDER BY s.last_event_seq DESC, c.last_seen_at DESC, c.folder",
        )?;
        let found = stmt
            .query_map(
                params![event.agent.0.as_str(), machine, event.external_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?
            .collect::<rusqlite::Result<Vec<(String, String, Option<String>)>>>()?;
        let works_in = event.folder.take().unwrap_or_default();
        let in_checkout = found
            .iter()
            .filter(|(_, _, top)| {
                top.as_ref()
                    .is_some_and(|top| repositories::holds(top, &works_in))
            })
            .max_by_key(|(_, _, top)| top.as_ref().map(String::len));
        event.folder = in_checkout.and_then(|(_, _, top)| top.clone());
        let Some((root_key, name, _)) = in_checkout.or(found.first()) else {
            return Ok(None);
        };
        event.root_key = root_key.clone();
        event.repository_name = name.clone();
        Ok(Some(event))
    }
}

/// Writes one event to the spool folder, whole. Returns the file's path.
pub fn write(dir: &Path, event: &Event) -> io::Result<PathBuf> {
    put(dir, event, PLACED)
}

/// [`write`] for an event whose repository isn't known yet.
pub fn write_unplaced(dir: &Path, event: &Unplaced) -> io::Result<PathBuf> {
    put(dir, &event.0, UNPLACED)
}

/// The one place that writes to the folder.
fn put(dir: &Path, event: &Event, ending: &str) -> io::Result<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    platform::make_private_dir(dir)?;
    if std::fs::read_dir(dir)?.count() >= MOST {
        return Err(io::Error::other("the spool is full"));
    }
    // No tool waits for an answer when the event is read back. What the store has to say once
    // waits for an event whose answer the agent sees, and an edit goes without its files: it can't
    // be warned about or refused any more, and says only that the session works.
    let mut event = event.clone();
    event.carries_context = false;
    if event.event.0 == HookEvent::BeforeEdit {
        event.paths.clear();
    }
    let name = format!(
        "{:020}-{}-{}{ending}",
        event.seq.max(0),
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    );
    let path = dir.join(name);
    let bytes = serde_json::to_vec(&event).map_err(io::Error::other)?;
    platform::replace_private_file(&path, &bytes)?;
    Ok(path)
}

/// What [`Store::drain_spool`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drained {
    /// Files read back and removed: applied, late, repeated or refused for good.
    pub done: usize,
    /// Files left for the next time: the store was busy, or they couldn't be read or applied now.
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
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') && name.ends_with(".tmp") {
            // One that is gone has become a whole file.
            let changed = entry.metadata().and_then(|m| m.modified());
            let age = changed
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| now.0 - d.as_millis() as i64);
            if age > STALE_TEMPORARY.0 {
                let _ = std::fs::remove_file(entry.path());
            }
            continue;
        }
        if name.ends_with(PLACED) || name.ends_with(UNPLACED) {
            files.push(entry.path());
        }
    }
    // The names start with the event's number: oldest first.
    files.sort();
    Ok(files)
}

fn is_gone(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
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
                // Another one took it.
                Err(e) if is_gone(&e) => continue,
                Err(_) => {
                    out.left += 1;
                    continue;
                }
            };
            let Ok(event) = serde_json::from_slice::<Event>(&bytes) else {
                let mut bad = path.clone().into_os_string();
                bad.push(".bad");
                match std::fs::rename(path, bad) {
                    Ok(()) => out.bad += 1,
                    Err(e) if is_gone(&e) => {}
                    Err(_) => out.left += 1,
                }
                continue;
            };
            let unplaced = path.to_string_lossy().ends_with(UNPLACED);
            let applied = self.write(now, |tx| {
                let event = if unplaced {
                    Unplaced(event).place(tx)?
                } else {
                    Some(event)
                };
                match event {
                    Some(event) => sessions::apply(tx, &event, now).map(drop),
                    None => Ok(()),
                }
            });
            match applied {
                Ok(()) | Err(StoreError::Refused(_)) => {}
                Err(StoreError::Busy) => {
                    out.left += files.len() - i;
                    return Ok(out);
                }
                Err(_) => {
                    out.left += 1;
                    continue;
                }
            }
            match std::fs::remove_file(path) {
                Ok(()) => out.done += 1,
                Err(e) if is_gone(&e) => out.done += 1,
                Err(_) => out.left += 1,
            }
        }
        Ok(out)
    }
}

/// What [`record`] did with an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recorded {
    /// Applied to the store; the answer for the tool.
    Applied(Box<EventAnswer>),
    /// The store couldn't take it now: the event waits in this file.
    Spooled(PathBuf),
}

/// What a hook does with one event: open the store in `data_dir`, read back what the spool holds,
/// then apply the event, in short writes that each wait at most [`crate::LOCK_WAIT`] for the
/// lock. When the store can't take the event now, it goes to `data_dir/spool/` and the tool goes
/// on. An error means that it is in neither: refused for good ([`StoreError::Refused`]), or the
/// spool couldn't be written.
pub fn record(data_dir: &Path, event: &Event, now: Millis) -> Result<Recorded> {
    let spool = data_dir.join("spool");
    let Ok(mut store) = Store::open(&data_dir.join(FILE_NAME)) else {
        return Ok(Recorded::Spooled(write(&spool, event)?));
    };
    // What can't be read back waits there, and doesn't hold up this event.
    let _ = store.drain_spool(&spool, now);
    match store.apply_event(event, now) {
        Ok(answer) => Ok(Recorded::Applied(Box::new(answer))),
        Err(e @ StoreError::Refused(_)) => Err(e),
        Err(_) => Ok(Recorded::Spooled(write(&spool, event)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::session::SessionState;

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

    /// A session's one-time warning goes with an answer the agent reads. An event from the spool
    /// has none, and an edit read back puts nothing in its place.
    #[test]
    fn an_event_read_back_leaves_the_session_its_warning() {
        let d = dir("warning");
        let spool = d.join("spool");
        let mut s = Store::open(&d.join(FILE_NAME)).unwrap();
        let mut theirs = event(HookEvent::AfterTools, 1);
        theirs.external_id = "conv-2".into();
        theirs.paths = vec!["src/login.rs".into()];
        s.apply_event(&theirs, T0).unwrap();
        let start = s.apply_event(&event(HookEvent::Start, 2), T0).unwrap();
        let id = start.session.unwrap().id;
        s.settle_save_nudge(&id, None, Some("Save the plan."), T0)
            .unwrap();
        write(&spool, &event(HookEvent::Prompt, 3)).unwrap();
        let mut edit = event(HookEvent::BeforeEdit, 4);
        edit.paths = theirs.paths;
        write(&spool, &edit).unwrap();
        assert_eq!(s.drain_spool(&spool, T0).unwrap().done, 2);
        let next = s.apply_event(&event(HookEvent::Prompt, 5), T0).unwrap();
        assert_eq!(next.context.as_deref(), Some("Save the plan."));
        drop(s);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Hooks write and read back at the same time: what another one took or is still writing is
    /// no error, and every event is applied.
    #[test]
    fn a_file_another_hook_takes_is_no_error() {
        const EACH: i64 = 150;
        /// Tells the readers to stop, also when the writer fails.
        struct Done<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let d = dir("race");
        let spool = d.join("spool");
        platform::make_private_dir(&spool).unwrap();
        drop(Store::open(&d.join(FILE_NAME)).unwrap());
        // The files' own times count here, so the time is the real one.
        let since = std::time::UNIX_EPOCH.elapsed().unwrap();
        let now = Millis(since.as_millis() as i64);
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|t| {
            let read_back = || {
                let mut s = Store::open(&d.join(FILE_NAME)).unwrap();
                loop {
                    let last = done.load(Ordering::SeqCst);
                    s.drain_spool(&spool, now)?;
                    if last {
                        return Result::Ok(());
                    }
                }
            };
            let readers: Vec<_> = (0..3).map(|_| t.spawn(read_back)).collect();
            let stop = Done(&done);
            for n in 0..EACH {
                let mut e = event(HookEvent::Start, n + 1);
                e.external_id = format!("conv-{n}");
                write(&spool, &e).unwrap();
                std::fs::write(spool.join(format!("junk-{n}.json")), b"no").unwrap();
            }
            drop(stop);
            for r in readers {
                r.join().unwrap().unwrap();
            }
        });
        let mut s = Store::open(&d.join(FILE_NAME)).unwrap();
        while s.drain_spool(&spool, now).unwrap().left > 0 {}
        let r = s.repository_by_key("path:/work/app", T0).unwrap().unwrap();
        assert_eq!(s.open_sessions(&r.id, T0).unwrap().len(), EACH as usize);
        drop(s);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The hook's own event doesn't depend on what else is in the spool.
    #[test]
    fn a_hook_records_its_event_whatever_the_spool_holds() {
        // No folder that can be listed.
        let d = dir("no-folder");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("spool"), b"a file").unwrap();
        let got = record(&d, &event(HookEvent::Start, 1), T0);
        assert!(matches!(got, Ok(Recorded::Applied(_))), "{got:?}");
        std::fs::remove_dir_all(&d).unwrap();

        // An entry that can't be read: it stays, and those after it are read back.
        let d = dir("unreadable");
        let spool = d.join("spool");
        std::fs::create_dir_all(spool.join("0-folder.json")).unwrap();
        let waited = write(&spool, &event(HookEvent::Start, 1)).unwrap();
        let got = record(&d, &event(HookEvent::Prompt, 2), T0);
        assert!(matches!(got, Ok(Recorded::Applied(_))), "{got:?}");
        assert!(!waited.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// A store this version can't write (a newer rondun changed it) loses no event: it waits in
    /// the spool for a version that can.
    #[test]
    fn an_event_the_store_cant_take_is_spooled() {
        let d = dir("newer");
        let version = |v: i64| {
            let conn = rusqlite::Connection::open(d.join(FILE_NAME)).unwrap();
            conn.pragma_update(None, "user_version", v).unwrap();
        };
        let start = record(&d, &event(HookEvent::Start, 1), T0).unwrap();
        assert!(matches!(start, Recorded::Applied(_)));
        version(crate::schema::VERSION + 1);
        let got = record(&d, &event(HookEvent::End, 2), T0);
        assert!(matches!(got, Ok(Recorded::Spooled(_))), "{got:?}");
        version(crate::schema::VERSION);
        let mut s = Store::open(&d.join(FILE_NAME)).unwrap();
        assert_eq!(s.drain_spool(&d.join("spool"), T0).unwrap().done, 1);
        let r = s.repository_by_key("path:/work/app", T0).unwrap().unwrap();
        assert!(s.open_sessions(&r.id, T0).unwrap().is_empty());
        drop(s);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// An event kept before its repository was known goes to the one its conversation works in,
    /// in its turn among the others.
    #[test]
    fn an_event_without_its_repository_finds_the_conversations_own() {
        let d = dir("unplaced");
        let spool = d.join("spool");
        let mut s = Store::open(&d.join(FILE_NAME)).unwrap();
        let at = |kind, seq, top: &str, folder: &str| {
            let mut e = event(kind, seq);
            e.root_key = format!("path:{top}");
            e.folder = Some(folder.into());
            e
        };
        let state = |s: &mut Store, top: &str| {
            let r = s.repository_by_key(&format!("path:{top}"), T0).unwrap();
            let r = r.unwrap();
            assert_eq!(s.checkouts(&r.id, T0).unwrap(), [top], "no other checkout");
            s.open_sessions(&r.id, T0).unwrap().pop().map(|x| x.state)
        };
        // One conversation that works in two repositories.
        let starts = [
            at(HookEvent::Start, 1, "/work/app", "/work/app"),
            at(HookEvent::Start, 2, "/work/site", "/work/site"),
        ];
        for e in &starts {
            s.apply_event(e, T0).unwrap();
        }
        let unplaced = |kind, seq, folder: &str| {
            let e = Unplaced::new(at(kind, seq, "", folder));
            write_unplaced(&spool, &e).unwrap()
        };
        // In a folder of the first one; an older event with its repository comes first.
        unplaced(HookEvent::TurnDone, 4, "/work/app/src");
        write(&spool, &at(HookEvent::Prompt, 3, "/work/app", "/work/app")).unwrap();
        assert_eq!(s.drain_spool(&spool, T0).unwrap().done, 2);
        assert_eq!(state(&mut s, "/work/app"), Some(SessionState::Idle));
        assert_eq!(state(&mut s, "/work/site"), Some(SessionState::Working));
        // In the folder above both: the one heard from last.
        let end = unplaced(HookEvent::End, 5, "/work");
        assert_eq!(s.drain_spool(&spool, T0).unwrap().done, 1);
        assert_eq!(state(&mut s, "/work/app"), None);
        assert_eq!(state(&mut s, "/work/site"), Some(SessionState::Working));
        assert!(!end.exists());
        // A conversation without a session: nothing changes, and nothing waits for ever.
        let mut unknown = at(HookEvent::End, 6, "", "/work/app");
        unknown.external_id = "conv-9".into();
        write_unplaced(&spool, &Unplaced::new(unknown)).unwrap();
        assert_eq!(s.drain_spool(&spool, T0).unwrap().done, 1);
        assert_eq!(s.repositories(T0).unwrap().len(), 2);
        drop(s);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_spool_nobody_reads_stops_growing() {
        let d = dir("full");
        let spool = d.join("spool");
        platform::make_private_dir(&spool).unwrap();
        for n in 0..MOST {
            std::fs::File::create(spool.join(format!("{n}.bad"))).unwrap();
        }
        assert!(write(&spool, &event(HookEvent::Start, 1)).is_err());
        std::fs::remove_file(spool.join("0.bad")).unwrap();
        assert!(write(&spool, &event(HookEvent::Start, 1)).is_ok());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
