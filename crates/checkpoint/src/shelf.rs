//! Checkpoints on this machine: one folder per checkpoint, beside the database (plan 01,
//! section 2, "Storage": 2 GB at most, oldest deleted first, 14 days).
//!
//! `<root>/<session>/<seq>/` holds `facts.json`, `manifest.json` and `code.bundle`. A folder's
//! name is its state, read by one function, [`state_of`]:
//!
//! | Name | `rules::checkpoint::CheckpointState` |
//! |---|---|
//! | `<seq>.partial` | `uploading`: being written |
//! | `<seq>` | `stored` |
//! | `<seq>.deleting` | `deleting` |
//! | gone | `deleted` |
//!
//! A checkpoint is written whole into `<seq>.partial` and then renamed, under the session's
//! lock; that rename is the move to `stored`. A crash leaves a `.partial` folder, which the next
//! checkpoint of the session or [`Shelf::sweep`] removes. Deleting renames to `.deleting` first,
//! so a half-deleted folder is never read as stored.

use crate::capture::{self, BUNDLE_FILE, CaptureError, Captured, CodeFacts};
use crate::facts::{self, Facts, ItemRef};
use crate::redact::Redactor;
use rules::checkpoint::{CheckpointMode, CheckpointState, LOCAL_KEEP, newest_readable};
use rules::session::Agent;
use rules::{ClosedList, Millis};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};

/// How often a running turn is checkpointed after a tool call (plan 01, section 5).
pub const EVERY: Millis = Millis::minutes(3);
/// The most the checkpoints on one machine may take.
pub const LOCAL_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Whether a checkpoint is due after a tool call: none yet, or the last one is [`EVERY`] old.
/// At the end of a turn a checkpoint is always taken.
pub fn due(last_saved_at: Option<Millis>, now: Millis) -> bool {
    last_saved_at.is_none_or(|at| !(at + EVERY).is_after(now))
}

/// A checkpoint folder's state, from its name; `None` for files that aren't checkpoints.
pub fn state_of(name: &str) -> Option<(i64, CheckpointState)> {
    let (seq, state) = match name.split_once('.') {
        None => (name, CheckpointState::Stored),
        Some((seq, "partial")) => (seq, CheckpointState::Uploading),
        Some((seq, "deleting")) => (seq, CheckpointState::Deleting),
        Some(_) => return None,
    };
    let seq: i64 = seq.parse().ok().filter(|s| *s > 0)?;
    Some((seq, state))
}

/// The files of a checkpoint, as uploaded (`api::requests::CheckpointFile`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub files: Vec<api::requests::CheckpointFile>,
    pub mode: String,
    pub base_sha: String,
}

impl Manifest {
    /// SHA-256 of the manifest's JSON, as 64 hexadecimal digits.
    pub fn sha256(&self) -> String {
        use sha2::Digest;
        let text = serde_json::to_string(self).expect("manifest serializes");
        capture::hex(&sha2::Sha256::digest(text.as_bytes()))
    }
}

/// A stored checkpoint.
#[derive(Clone, Debug)]
pub struct Saved {
    pub dir: PathBuf,
    pub facts: Facts,
    pub manifest: Manifest,
}

impl Saved {
    pub fn seq(&self) -> i64 {
        self.facts.seq
    }

    pub fn bundle(&self) -> PathBuf {
        self.dir.join(BUNDLE_FILE)
    }

    /// Past this, every reader treats it as gone.
    pub fn delete_after(&self) -> Millis {
        Millis::from(self.facts.saved_at) + LOCAL_KEEP
    }
}

/// What a checkpoint is taken of.
pub struct Take<'a> {
    pub session: &'a str,
    pub agent: Agent,
    pub item: Option<ItemRef>,
    pub mode: CheckpointMode,
    pub now: Millis,
    pub folder: &'a Path,
    pub transcript_path: Option<&'a Path>,
    pub hook_prompts: Vec<String>,
    /// Values hidden in the facts and handover later; also decides which code files hold secrets.
    pub redactor: &'a Redactor,
}

/// Why a checkpoint wasn't taken.
#[derive(Debug)]
pub enum TakeError {
    /// Another checkpoint of this session is being written now.
    Busy,
    Capture(CaptureError),
    Io(std::io::Error),
}

impl std::fmt::Display for TakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TakeError::Busy => f.write_str("another checkpoint of this session is being saved"),
            TakeError::Capture(e) => write!(f, "{e}"),
            TakeError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for TakeError {}

impl From<std::io::Error> for TakeError {
    fn from(e: std::io::Error) -> Self {
        TakeError::Io(e)
    }
}

impl From<CaptureError> for TakeError {
    fn from(e: CaptureError) -> Self {
        TakeError::Capture(e)
    }
}

/// The checkpoints on this machine, under one root folder.
#[derive(Clone, Debug)]
pub struct Shelf {
    root: PathBuf,
}

/// Session ids become folder names: only letters, digits, `-` and `_`.
fn safe(session: &str) -> String {
    session
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl Shelf {
    pub fn new(root: impl Into<PathBuf>) -> Shelf {
        Shelf { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn session_dir(&self, session: &str) -> PathBuf {
        self.root.join(safe(session))
    }

    /// `(seq, state, folder)` of a session's checkpoints, by `seq`.
    fn entries(&self, session: &str) -> Vec<(i64, CheckpointState, PathBuf)> {
        let mut out: Vec<_> = std::fs::read_dir(self.session_dir(session))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                state_of(&name).map(|(seq, st)| (seq, st, e.path()))
            })
            .collect();
        out.sort_by_key(|(seq, ..)| *seq);
        out
    }

    /// One stored checkpoint.
    pub fn load(&self, session: &str, seq: i64) -> Option<Saved> {
        let dir = self.session_dir(session).join(seq.to_string());
        let facts: Facts =
            serde_json::from_str(&std::fs::read_to_string(dir.join("facts.json")).ok()?).ok()?;
        let manifest: Manifest =
            serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).ok()?).ok()?;
        Some(Saved {
            dir,
            facts,
            manifest,
        })
    }

    /// The newest readable checkpoint of a session.
    pub fn newest(&self, session: &str, now: Millis) -> Option<Saved> {
        let list: Vec<(i64, CheckpointState, Millis)> = self
            .entries(session)
            .into_iter()
            .filter_map(|(seq, st, _)| {
                let saved = if st == CheckpointState::Stored {
                    self.load(session, seq)?.delete_after()
                } else {
                    Millis(0)
                };
                Some((seq, st, saved))
            })
            .collect();
        newest_readable(&list, now).and_then(|seq| self.load(session, seq))
    }

    /// Every session with checkpoints here.
    pub fn sessions(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    /// The newest readable checkpoint of each session, newest first.
    pub fn newest_of_each(&self, now: Millis) -> Vec<Saved> {
        let mut out: Vec<Saved> = self
            .sessions()
            .iter()
            .filter_map(|s| self.newest(s, now))
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.facts.saved_at.0));
        out
    }

    /// Takes a checkpoint of a session: code and facts, written whole, then stored.
    pub fn take(&self, t: Take<'_>) -> Result<Saved, TakeError> {
        let dir = self.session_dir(t.session);
        std::fs::create_dir_all(&dir)?;
        // One checkpoint per session at a time. A second caller (the core's timer while a hook
        // runs) skips: the first one saves the same work.
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(".lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(TakeError::Busy),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        // Whatever a crash left half written goes first.
        for (_, st, path) in self.entries(t.session) {
            if st != CheckpointState::Stored {
                std::fs::remove_dir_all(path)?;
            }
        }
        let prev = self.newest(t.session, t.now);
        // Numbers are never reused, even after the newest was deleted: the server answers 409
        // to the same number with other content.
        let last_used: i64 = std::fs::read_to_string(dir.join(".last-seq"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let newest_here = self
            .entries(t.session)
            .last()
            .map(|(s, ..)| *s)
            .unwrap_or(0);
        let seq = last_used.max(newest_here) + 1;
        let tmp = dir.join(".last-seq.tmp");
        std::fs::write(&tmp, seq.to_string())?;
        std::fs::rename(&tmp, dir.join(".last-seq"))?;
        let partial = dir.join(format!("{seq}.partial"));
        std::fs::create_dir_all(&partial)?;
        let bundle = partial.join(BUNDLE_FILE);
        let captured = capture::capture(
            t.folder,
            &dir.join("scratch"),
            &bundle,
            t.redactor,
            prev.as_ref().map(|p| &p.facts.code),
        )?;
        let (code, same_as): (CodeFacts, Option<i64>) = match captured {
            Captured::New { facts, .. } => (facts, None),
            Captured::Unchanged { facts } => {
                let p = prev
                    .as_ref()
                    .expect("unchanged means a previous checkpoint");
                // A hard link: no second copy on disk, and deleting the old one keeps this one.
                if std::fs::hard_link(p.bundle(), &bundle).is_err() {
                    std::fs::copy(p.bundle(), &bundle)?;
                }
                (facts, Some(p.facts.code_same_as.unwrap_or(p.seq())))
            }
        };
        let top = crate::git::Repo::discover(t.folder)
            .map(|r| r.top)
            .unwrap_or_else(|_| t.folder.to_path_buf());
        let facts = facts::build(facts::Inputs {
            session: t.session,
            seq,
            agent: t.agent,
            item: t.item,
            mode: t.mode,
            now: t.now,
            folder: &top,
            code,
            code_same_as: same_as,
            transcript_path: t.transcript_path,
            hook_prompts: t.hook_prompts,
        });
        let facts_json = facts.to_json();
        std::fs::write(partial.join("facts.json"), &facts_json)?;
        let (size, sha256) = capture::file_sha256(&bundle)?;
        let manifest = Manifest {
            files: vec![api::requests::CheckpointFile {
                name: BUNDLE_FILE.to_owned(),
                size: size as i64,
                sha256,
            }],
            mode: t.mode.as_str().to_owned(),
            base_sha: facts.code.base.clone().unwrap_or_default(),
        };
        std::fs::write(
            partial.join("manifest.json"),
            serde_json::to_string_pretty(&manifest).expect("manifest serializes"),
        )?;
        let stored = dir.join(seq.to_string());
        std::fs::rename(&partial, &stored)?;
        drop(lock);
        Ok(Saved {
            dir: stored,
            facts,
            manifest,
        })
    }

    /// Deletes one checkpoint: `stored → deleting → deleted`.
    pub fn delete(&self, session: &str, seq: i64) -> std::io::Result<bool> {
        let dir = self.session_dir(session);
        let stored = dir.join(seq.to_string());
        let deleting = dir.join(format!("{seq}.deleting"));
        match std::fs::rename(&stored, &deleting) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !deleting.exists() {
                    return Ok(false);
                }
            }
            Err(e) => return Err(e),
        }
        std::fs::remove_dir_all(&deleting)?;
        Ok(true)
    }

    /// Deletes every checkpoint of a session.
    pub fn delete_session(&self, session: &str) -> std::io::Result<usize> {
        let mut n = 0;
        for (seq, st, path) in self.entries(session) {
            if st == CheckpointState::Stored {
                if self.delete(session, seq)? {
                    n += 1;
                }
            } else {
                std::fs::remove_dir_all(path)?;
            }
        }
        Ok(n)
    }

    /// Retention: past [`LOCAL_KEEP`] a checkpoint is deleted, and the oldest go first while the
    /// total is over [`LOCAL_MAX_BYTES`]. Half-written and half-deleted folders of sessions not
    /// being saved now are removed. Returns how many checkpoints were deleted.
    pub fn sweep(&self, now: Millis) -> std::io::Result<usize> {
        let mut deleted = 0;
        let mut kept: Vec<(i64, String, i64, u64)> = Vec::new();
        for session in self.sessions() {
            let dir = self.root.join(&session);
            let Ok(lock) = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(dir.join(".lock"))
            else {
                continue;
            };
            if lock.try_lock().is_err() {
                continue;
            }
            for (seq, st, path) in self.entries(&session) {
                if st != CheckpointState::Stored {
                    std::fs::remove_dir_all(path)?;
                    continue;
                }
                match self.load(&session, seq) {
                    Some(s) if s.delete_after().is_after(now) => {
                        kept.push((
                            s.facts.saved_at.0,
                            session.clone(),
                            seq,
                            folder_size(&s.dir),
                        ));
                    }
                    _ => {
                        self.delete(&session, seq)?;
                        deleted += 1;
                    }
                }
            }
        }
        kept.sort();
        let mut total: u64 = kept.iter().map(|k| k.3).sum();
        for (_, session, seq, size) in kept {
            if total <= LOCAL_MAX_BYTES {
                break;
            }
            self.delete(&session, seq)?;
            deleted += 1;
            total -= size;
        }
        Ok(deleted)
    }
}

fn folder_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{TempDir, clone_with_work, write};

    fn take<'a>(folder: &'a Path, now: Millis, r: &'a Redactor) -> Take<'a> {
        Take {
            session: "sess-1",
            agent: Agent::ClaudeCode,
            item: None,
            mode: CheckpointMode::Code,
            now,
            folder,
            transcript_path: None,
            hook_prompts: vec!["Make it work.".into()],
            redactor: r,
        }
    }

    #[test]
    fn folder_names_are_states() {
        assert_eq!(state_of("3"), Some((3, CheckpointState::Stored)));
        assert_eq!(state_of("3.partial"), Some((3, CheckpointState::Uploading)));
        assert_eq!(state_of("3.deleting"), Some((3, CheckpointState::Deleting)));
        assert_eq!(state_of(".lock"), None);
        assert_eq!(state_of("scratch"), None);
        assert_eq!(state_of("0"), None);
    }

    #[test]
    fn a_checkpoint_is_due_every_three_minutes() {
        assert!(due(None, Millis(0)));
        assert!(!due(Some(Millis(0)), Millis::minutes(2)));
        assert!(due(Some(Millis(0)), Millis::minutes(3)));
    }

    #[test]
    fn checkpoints_are_numbered_and_unchanged_code_is_linked() {
        let t = TempDir::new("shelf");
        let work = clone_with_work(t.path());
        write(&work, "src/a.rs", "1\n");
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let r = Redactor::new();
        let one = shelf.take(take(&work, Millis(1_000), &r)).unwrap();
        assert_eq!(one.seq(), 1);
        assert_eq!(one.facts.user_messages, ["Make it work."]);
        let two = shelf.take(take(&work, Millis(2_000), &r)).unwrap();
        assert_eq!(two.seq(), 2);
        assert_eq!(two.facts.code_same_as, Some(1));
        assert_eq!(two.manifest.files, one.manifest.files);
        write(&work, "src/a.rs", "2\n");
        let three = shelf.take(take(&work, Millis(3_000), &r)).unwrap();
        assert_eq!(three.facts.code_same_as, None);
        assert_ne!(three.manifest.sha256(), one.manifest.sha256());
        // Deleting the first keeps the second's linked bundle.
        assert!(shelf.delete("sess-1", 1).unwrap());
        assert!(shelf.load("sess-1", 2).unwrap().bundle().exists());
        assert_eq!(shelf.newest("sess-1", Millis(3_000)).unwrap().seq(), 3);
        // The newest deleted: its number isn't used again.
        assert!(shelf.delete("sess-1", 3).unwrap());
        let four = shelf.take(take(&work, Millis(4_000), &r)).unwrap();
        assert_eq!(four.seq(), 4);
    }

    #[test]
    fn a_crash_while_writing_leaves_nothing_readable_and_the_next_one_cleans_up() {
        let t = TempDir::new("crash");
        let work = clone_with_work(t.path());
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let r = Redactor::new();
        shelf.take(take(&work, Millis(1_000), &r)).unwrap();
        // A crash: half a checkpoint 2.
        let half = t.path().join("checkpoints/sess-1/2.partial");
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join("facts.json"), "{").unwrap();
        assert_eq!(shelf.newest("sess-1", Millis(1_500)).unwrap().seq(), 1);
        let next = shelf.take(take(&work, Millis(2_000), &r)).unwrap();
        assert_eq!(next.seq(), 2);
        assert!(!half.exists());
    }

    #[test]
    fn a_second_capture_of_the_same_session_waits_its_turn() {
        let t = TempDir::new("busy");
        let work = clone_with_work(t.path());
        let shelf = Shelf::new(t.path().join("checkpoints"));
        std::fs::create_dir_all(t.path().join("checkpoints/sess-1")).unwrap();
        let held = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(t.path().join("checkpoints/sess-1/.lock"))
            .unwrap();
        held.lock().unwrap();
        let r = Redactor::new();
        assert!(matches!(
            shelf.take(take(&work, Millis(1), &r)),
            Err(TakeError::Busy)
        ));
        drop(held);
        assert!(shelf.take(take(&work, Millis(1), &r)).is_ok());
    }

    #[test]
    fn old_checkpoints_are_swept_and_unreadable_before_the_sweep() {
        let t = TempDir::new("sweep");
        let work = clone_with_work(t.path());
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let r = Redactor::new();
        shelf.take(take(&work, Millis(0), &r)).unwrap();
        let later = Millis(0) + LOCAL_KEEP;
        assert!(shelf.newest("sess-1", later).is_none(), "gone on read");
        assert_eq!(shelf.sweep(later).unwrap(), 1);
        assert!(shelf.load("sess-1", 1).is_none());
    }
}
