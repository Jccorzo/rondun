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
//! ```text
//! *.event ─── a checkout is known to be its folder's ───────▶ applied there, removed
//!    │  ▲
//!    │  └──── none is: it waits for the next reader
//!    └─────── … no longer than a day ([`WAITS_FOR`]) ────────▶ dropped
//! ```
//!
//! An end waits for nothing: it is applied where its conversation was heard from last. Its file
//! stays only while earlier events of the conversation wait, whose session it ends too.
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
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A temporary file older than this was left by a crash, and is removed.
const STALE_TEMPORARY: Millis = Millis::HOUR;

/// The most files the folder holds. More only come together when nobody can read them back for
/// days; the events after that are lost, as without a spool.
const MOST: usize = if cfg!(test) { 600 } else { 5_000 };

/// How long an [`Unplaced`] event waits for a hook that knows its repository, by the event's own
/// time. After that it is dropped: the person has long gone on, and the file can hold their prompt.
const WAITS_FOR: Millis = Millis::DAY;

const PLACED: &str = ".json";
const UNPLACED: &str = ".event";

/// An event the hook kept before it knew the repository. It is no [`Event`] for the store until
/// the repository is found ([`Unplaced::place`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unplaced(Event);

/// Where an [`Unplaced`] event belongs, as far as it is known now.
enum Place {
    In(Box<Event>),
    /// In a repository nobody has named yet.
    Waits,
    /// Nothing can place it any more, or it has nothing to change.
    Nowhere,
}

/// A checkout and its repository.
struct Checkout {
    root_key: String,
    name: String,
    folder: Option<String>,
}

impl Checkout {
    /// The one `e` names.
    fn of(e: &Event) -> Checkout {
        Checkout {
            root_key: e.root_key.clone(),
            name: e.repository_name.clone(),
            folder: e.folder.clone().filter(|f| !f.is_empty()),
        }
    }

    fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Checkout> {
        Ok(Checkout {
            root_key: r.get(0)?,
            name: r.get(1)?,
            folder: r.get(2)?,
        })
    }

    /// Of the checkouts around one folder, the smallest has the longest path.
    fn depth(&self) -> usize {
        self.folder.as_ref().map_or(0, String::len)
    }

    fn holds(&self, folder: &str) -> bool {
        let top = self.folder.as_deref();
        top.is_some_and(|top| repositories::holds(top, folder))
    }
}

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

    /// The event in its repository, by the folder the tool worked in: that of the smallest
    /// checkout around it that its conversation works in on this machine. Those are the checkouts
    /// its other events name (`named`), and those of the repositories it has a session in. Another
    /// conversation's checkout counts only when it is the very folder: a folder inside it may be
    /// a repository of its own that nobody has seen.
    ///
    /// An end opens no session and keeps no text, so from an unknown folder it ends the session
    /// that was heard from last. Every other event waits.
    fn place(self, tx: &Transaction<'_>, named: &[Event], now: Millis) -> Result<Place> {
        let mut event = self.0;
        let works_in = event.folder.take().unwrap_or_default();
        let ends = event.event.0 == HookEvent::End;
        let mut known: Vec<Checkout> = Vec::new();
        if !ends {
            let own = named
                .iter()
                .filter(|e| conversation(e) == conversation(&event));
            known.extend(own.map(Checkout::of));
        }
        known.extend(checkouts_of_conversation(tx, &event)?);
        if !ends {
            known.extend(checkouts_at(tx, &works_in)?);
        }
        let around = known
            .iter()
            .filter(|c| c.holds(&works_in))
            .reduce(|best, c| if c.depth() > best.depth() { c } else { best });
        let last_heard = known.first().filter(|_| ends);
        let Some(found) = around.or(last_heard) else {
            return Ok(if ends || works_in.is_empty() || waited_out(&event, now) {
                Place::Nowhere
            } else {
                Place::Waits
            });
        };
        event.folder = around.and_then(|c| c.folder.clone());
        event.root_key = found.root_key.clone();
        event.repository_name = found.name.clone();
        Ok(Place::In(Box::new(event)))
    }
}

/// Whose event it is, on this machine.
fn conversation(e: &Event) -> (&'static str, &str) {
    (e.agent.0.as_str(), &e.external_id)
}

/// Whether an event that waits has waited long enough. Its time and `now` are of one clock, which
/// can be set back in between: that makes no wait longer.
fn waited_out(e: &Event, now: Millis) -> bool {
    now.0.saturating_sub(e.at).saturating_abs() >= WAITS_FOR.0
}

/// The checkouts of the repositories in which the conversation of `e` has a session, the one heard
/// from last first.
fn checkouts_of_conversation(tx: &Transaction<'_>, e: &Event) -> Result<Vec<Checkout>> {
    let machine = crate::machine::id(tx)?;
    let mut stmt = tx.prepare_cached(
        "SELECT r.root_key, r.name, c.folder
           FROM sessions s
           JOIN repositories r ON r.id = s.repository_id
           LEFT JOIN checkouts c ON c.repository_id = r.id
          WHERE s.agent = ?1 AND s.machine_id = ?2 AND s.external_id = ?3
          ORDER BY s.last_event_seq DESC, c.last_seen_at DESC, c.folder",
    )?;
    let (agent, external_id) = conversation(e);
    let rows = stmt.query_map(params![agent, machine, external_id], Checkout::from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The checkouts whose top is `folder`, the one seen last first.
fn checkouts_at(tx: &Transaction<'_>, folder: &str) -> Result<Vec<Checkout>> {
    let mut stmt = tx.prepare_cached(
        "SELECT r.root_key, r.name, c.folder
           FROM checkouts c JOIN repositories r ON r.id = c.repository_id
          WHERE c.folder = ?1
          ORDER BY c.last_seen_at DESC, r.id",
    )?;
    let rows = stmt.query_map([folder], Checkout::from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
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
    event.takes_waiting = false;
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
    /// Files left for the next time: the store was busy, they couldn't be read or applied now, or
    /// their repository isn't known yet.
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

fn is_unplaced(path: &Path) -> bool {
    path.to_string_lossy().ends_with(UNPLACED)
}

/// The events that name their repository, for those in `files` that don't: the hook's `own` one
/// and the spooled ones, the newest first. None when every file names its own.
fn naming(files: &[PathBuf], own: Option<&Event>) -> Vec<Event> {
    if !files.iter().any(|f| is_unplaced(f)) {
        return Vec::new();
    }
    let placed = files.iter().rev().filter(|f| !is_unplaced(f));
    let spooled = placed.filter_map(|f| serde_json::from_slice(&std::fs::read(f).ok()?).ok());
    own.cloned().into_iter().chain(spooled).collect()
}

impl Store {
    /// Reads the spooled events back in order, each in its own write, and removes each file
    /// once its event is committed. Stops, leaving the rest, when the store is busy.
    pub fn drain_spool(&mut self, dir: &Path, now: Millis) -> Result<Drained> {
        self.drain(dir, None, now)
    }

    /// [`Store::drain_spool`] for a hook, whose `own` event comes after these.
    fn drain(&mut self, dir: &Path, own: Option<&Event>, now: Millis) -> Result<Drained> {
        let files = spooled_files(dir, now)?;
        let named = naming(&files, own);
        // The conversations with an event that waits for its repository.
        let mut waiting: HashSet<(&'static str, String)> = HashSet::new();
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
            let unplaced = is_unplaced(path);
            let (agent, external_id) = conversation(&event);
            let whose = (agent, external_id.to_owned());
            // What waits can still open a session, and this is the end of that one too: it is
            // read back again after it. A second time it changes nothing where it was applied.
            let ends_later = unplaced
                && event.event.0 == HookEvent::End
                && waiting.contains(&whose)
                && !waited_out(&event, now);
            let applied = self.write(now, |tx| {
                let event = match unplaced {
                    false => event,
                    true => match Unplaced(event).place(tx, &named, now)? {
                        Place::In(event) => *event,
                        Place::Waits => return Ok(false),
                        Place::Nowhere => return Ok(true),
                    },
                };
                sessions::apply(tx, &event, now).map(|_| true)
            });
            match applied {
                Ok(true) | Err(StoreError::Refused(_)) if !ends_later => {}
                Ok(_) | Err(StoreError::Refused(_)) => {
                    waiting.insert(whose);
                    out.left += 1;
                    continue;
                }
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
    let _ = store.drain(&spool, Some(event), now);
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

    /// A store in which `conv-1` works in `/work/app`, and a spool beside it.
    struct Waiting {
        d: PathBuf,
        spool: PathBuf,
        s: Store,
    }

    impl Waiting {
        fn new(name: &str) -> Waiting {
            let d = dir(name);
            let mut s = Store::open(&d.join(FILE_NAME)).unwrap();
            s.apply_event(&Waiting::at("conv-1", HookEvent::Start, 1, "/work/app"), T0)
                .unwrap();
            let spool = d.join("spool");
            Waiting { d, spool, s }
        }

        /// An event in the checkout `top`, with its text when it is a prompt.
        fn at(who: &str, kind: HookEvent, seq: i64, top: &str) -> Event {
            let mut e = event(kind, seq);
            e.external_id = who.into();
            e.root_key = format!("path:{top}");
            e.folder = Some(top.into());
            e.prompt = (kind == HookEvent::Prompt).then(|| format!("prompt {seq}"));
            e
        }

        fn unplaced(&self, who: &str, kind: HookEvent, seq: i64, folder: &str) -> PathBuf {
            let e = Unplaced::new(Waiting::at(who, kind, seq, folder));
            write_unplaced(&self.spool, &e).unwrap()
        }

        fn drain(&mut self, now: Millis) -> (usize, usize) {
            let drained = self.s.drain_spool(&self.spool, now).unwrap();
            (drained.done, drained.left)
        }

        /// The sessions of `top`, open or not: whose, and in which state.
        fn sessions(&self, top: &str) -> Vec<(String, String)> {
            let sql = "SELECT s.external_id, s.state FROM sessions s
                       JOIN repositories r ON r.id = s.repository_id
                       WHERE r.root_key = ?1 ORDER BY s.last_event_seq";
            let mut stmt = self.s.conn.prepare(sql).unwrap();
            stmt.query_map([format!("path:{top}")], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        }

        fn state(&self, top: &str, who: &str) -> Option<String> {
            let all = self.sessions(top);
            all.into_iter().rfind(|(w, _)| w == who).map(|(_, s)| s)
        }

        /// Every prompt kept, with the repository it is kept in.
        fn prompts(&self) -> Vec<(String, String)> {
            let sql = "SELECT r.root_key, p.text FROM prompts p
                       JOIN sessions s ON s.id = p.session_id
                       JOIN repositories r ON r.id = s.repository_id ORDER BY p.seq";
            let mut stmt = self.s.conn.prepare(sql).unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        }
    }

    impl Drop for Waiting {
        fn drop(&mut self) {
            // Windows deletes no file that is open.
            self.s = Store::open_in_memory().unwrap();
            let _ = std::fs::remove_dir_all(&self.d);
        }
    }

    /// The conversation goes on in a repository nobody has seen: nothing of it reaches the one it
    /// worked in before. The next hook there knows the repository, and the events that waited come
    /// first.
    #[test]
    fn events_from_an_unknown_folder_wait_for_their_own_repository() {
        for ended in [false, true] {
            let mut w = Waiting::new(&format!("unknown-{ended}"));
            if ended {
                let end = Waiting::at("conv-1", HookEvent::End, 2, "/work/app");
                w.s.apply_event(&end, T0).unwrap();
            }
            let before = w.sessions("/work/app");
            w.unplaced("conv-1", HookEvent::Start, 3, "/work/new");
            w.unplaced("conv-1", HookEvent::Prompt, 4, "/work/new/src");
            w.unplaced("conv-1", HookEvent::TurnDone, 5, "/work/new");
            assert_eq!(w.drain(T0), (0, 3), "ended: {ended}");
            assert_eq!(w.sessions("/work/app"), before, "ended: {ended}");
            assert_eq!(w.prompts(), [], "ended: {ended}");
            assert_eq!(w.s.repositories(T0).unwrap().len(), 1);

            let next = Waiting::at("conv-1", HookEvent::Prompt, 6, "/work/new");
            let got = record(&w.d, &next, T0).unwrap();
            assert!(matches!(got, Recorded::Applied(_)), "{got:?}");
            assert_eq!(w.drain(T0), (0, 0), "nothing waits any more");
            assert_eq!(w.sessions("/work/app"), before);
            assert_eq!(w.state("/work/new", "conv-1").as_deref(), Some("working"));
            let new = "path:/work/new".to_owned();
            assert_eq!(
                w.prompts(),
                [(new.clone(), "prompt 4".into()), (new, "prompt 6".into())]
            );
        }
    }

    /// The same when the event that names the repository waits in the spool itself.
    #[test]
    fn a_spooled_event_names_the_repository_for_those_before_it() {
        let mut w = Waiting::new("spooled-name");
        w.unplaced("conv-1", HookEvent::Prompt, 3, "/work/new");
        write(
            &w.spool,
            &Waiting::at("conv-1", HookEvent::TurnDone, 4, "/work/new"),
        )
        .unwrap();
        assert_eq!(w.drain(T0), (2, 0));
        assert_eq!(w.state("/work/new", "conv-1").as_deref(), Some("idle"));
        assert_eq!(w.prompts(), [("path:/work/new".into(), "prompt 3".into())]);
    }

    /// Another conversation's checkout takes an event only when it is the event's very folder: a
    /// folder inside it may hold a repository of its own that nobody has seen.
    #[test]
    fn a_new_conversation_goes_to_the_checkout_it_names() {
        let mut w = Waiting::new("other-checkout");
        w.unplaced("conv-2", HookEvent::Start, 2, "/work/app/vendor/lib");
        assert_eq!(w.drain(T0), (0, 1));
        assert_eq!(w.state("/work/app", "conv-2"), None);
        w.unplaced("conv-3", HookEvent::Start, 3, "/work/app");
        assert_eq!(w.drain(T0), (1, 1));
        assert_eq!(w.state("/work/app", "conv-3").as_deref(), Some("working"));
    }

    /// An end goes to the session heard from last. It also ends the one its conversation's
    /// waiting events make later.
    #[test]
    fn an_end_from_an_unknown_folder_ends_what_waits_too() {
        let mut w = Waiting::new("end-waits");
        w.unplaced("conv-1", HookEvent::Start, 2, "/work/new");
        w.unplaced("conv-1", HookEvent::End, 3, "/work/new");
        assert_eq!(w.drain(T0), (0, 2));
        assert_eq!(w.state("/work/app", "conv-1").as_deref(), Some("ended"));
        // Someone else begins to work in that folder.
        w.s.apply_event(&Waiting::at("conv-2", HookEvent::Start, 4, "/work/new"), T0)
            .unwrap();
        assert_eq!(w.drain(T0), (2, 0));
        assert_eq!(w.state("/work/new", "conv-1").as_deref(), Some("ended"));
        assert_eq!(w.state("/work/new", "conv-2").as_deref(), Some("working"));
    }

    /// Nothing waits for ever: what no hook could place in a day is dropped, also when the clock
    /// was set back in between, and what names no folder is dropped at once.
    #[test]
    fn an_event_nothing_can_place_is_dropped() {
        for later in [Millis::DAY, Millis(-Millis::DAY.0)] {
            let mut w = Waiting::new("dropped");
            let file = w.unplaced("conv-1", HookEvent::Prompt, 2, "/work/new");
            assert_eq!(w.drain(T0 + Millis::HOUR), (0, 1));
            assert!(file.exists());
            assert_eq!(w.drain(T0 + later + later), (1, 0), "{later:?}");
            assert!(!file.exists());
            assert_eq!(w.prompts(), []);
        }
        let mut w = Waiting::new("no-folder-named");
        w.unplaced("conv-1", HookEvent::Prompt, 2, "");
        assert_eq!(w.drain(T0), (1, 0));
        assert_eq!(w.prompts(), []);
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
