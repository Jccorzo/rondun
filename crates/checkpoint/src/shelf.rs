//! Checkpoints on this machine: one folder per checkpoint, beside the database (plan 01,
//! section 2, "Storage": 2 GB at most, oldest deleted first, 14 days).
//!
//! `<root>/<session>/<seq>/` holds `facts.json`, `manifest.json`, `code.bundle`, and `plan.md`
//! when the session had a plan ([`PLAN_FILE`]). A folder's name is its state, read by one
//! function, [`state_of`]:
//!
//! | Name | `rules::checkpoint::CheckpointState` |
//! |---|---|
//! | `<seq>.partial` | `uploading`: being written |
//! | `<seq>` | `stored` |
//! | `<seq>.deleting` | `deleting` |
//! | gone | `deleted` |
//!
//! A checkpoint is written whole into `<seq>.partial` and then renamed, under the session's
//! lock; that rename is the move to `stored`. Its `upload.json` ([`UploadRecord`]) says whether
//! it reached the team server (`rules::checkpoint::CheckpointUpload`): written `waiting` with
//! the checkpoint, moved only by [`Shelf::settle_upload`] and [`Shelf::skip_superseded`], under
//! the same lock, written whole.
//! The core's upload pass (`local_core::transfer`) reads it. A crash leaves a `.partial` folder, which the next
//! checkpoint of the session or [`Shelf::sweep`] removes. Deleting renames to `.deleting` first,
//! so a half-deleted folder is never read as stored.

use crate::capture::{self, BUNDLE_FILE, CaptureError, Captured, CodeFacts};
use crate::facts::{self, Facts, ItemRef};
use crate::redact::Redactor;
use rules::checkpoint::{
    CheckpointMode, CheckpointState, CheckpointUpload, LOCAL_KEEP, UploadMove, UploadSkip,
    checkpoint_upload_step, readable,
};
use rules::session::Agent;
use rules::{ClosedList, Millis};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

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

    /// The session's plan as it was at this checkpoint, if it had one.
    pub fn plan(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join(PLAN_FILE)).ok()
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
    /// The text of `plan.md` (`session_plan::render`), when the session has a plan.
    pub plan: Option<&'a str>,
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
    /// See [`Shelf::opened`].
    opened: Arc<AtomicU64>,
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
        Shelf {
            root: root.into(),
            opened: Arc::default(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// How many `facts.json`, `manifest.json` and `upload.json` this shelf and its clones have
    /// opened to read. A machine keeps thousands of checkpoints and is asked about them every few
    /// seconds, so tests say how many files a question may open.
    pub fn opened(&self) -> u64 {
        self.opened.load(Ordering::Relaxed)
    }

    /// Every read of those three files, counted in [`Shelf::opened`].
    fn read(&self, file: &Path) -> std::io::Result<Vec<u8>> {
        self.opened.fetch_add(1, Ordering::Relaxed);
        std::fs::read(file)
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
            serde_json::from_slice(&self.read(&dir.join("facts.json")).ok()?).ok()?;
        let manifest: Manifest =
            serde_json::from_slice(&self.read(&dir.join("manifest.json")).ok()?).ok()?;
        Some(Saved {
            dir,
            facts,
            manifest,
        })
    }

    /// [`Shelf::load`], unless the checkpoint is past its date (`rules::checkpoint::readable`).
    fn load_readable(&self, session: &str, seq: i64, now: Millis) -> Option<Saved> {
        self.load(session, seq)
            .filter(|s| readable(CheckpointState::Stored, s.delete_after(), now))
    }

    /// The newest readable checkpoint of a session: the first one, from the newest down, that can
    /// be read and isn't past its date. The hooks ask after each tool, so the ones under it are
    /// not opened.
    pub fn newest(&self, session: &str, now: Millis) -> Option<Saved> {
        self.entries(session)
            .into_iter()
            .rev()
            .filter(|(_, st, _)| *st == CheckpointState::Stored)
            .find_map(|(seq, ..)| self.load_readable(session, seq, now))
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

    /// Takes a checkpoint of a session: code, facts and plan, written whole, then stored.
    pub fn take(&self, t: Take<'_>) -> Result<Saved, TakeError> {
        self.take_with(t, |_| Ok(()))
    }

    /// [`Shelf::take`], calling `before_store` with the `.partial` folder once every file is in
    /// it and before it is renamed. Tests look at the folder there.
    fn take_with(
        &self,
        t: Take<'_>,
        before_store: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<Saved, TakeError> {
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
                platform::remove_tree(path)?;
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
        std::fs::write(
            partial.join(UPLOAD_FILE),
            serde_json::to_vec(&UploadRecord::waiting(t.now)).expect("record serializes"),
        )?;
        // Inside the partial folder: a checkpoint has its plan or doesn't exist.
        if let Some(plan) = t.plan {
            std::fs::write(partial.join(PLAN_FILE), plan)?;
        }
        before_store(&partial)?;
        let stored = dir.join(seq.to_string());
        std::fs::rename(&partial, &stored)?;
        drop(lock);
        Ok(Saved {
            dir: stored,
            facts,
            manifest,
        })
    }

    /// How long a print waits for another save of the same session: longer than one export may take.
    const PRINT_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

    /// Has `print` write the session's conversation into a scratch file beside its checkpoints,
    /// then keeps it as [`TOOL_CONVERSATION_FILE`], replacing the previous one whole, under the
    /// session's lock. Its path, for the checkpoint taken next. A failed print keeps nothing new:
    /// the reason comes back, and the previous file is left as it was.
    pub fn keep_tool_conversation(
        &self,
        session: &str,
        print: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<PathBuf, String> {
        let dir = self.session_dir(session);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // Another save of this session may be printing: the hook's save after tools and the one
        // at the turn's end can overlap. This one waits, so it doesn't go on without the file.
        let waited = std::time::Instant::now();
        let _lock = loop {
            match self.lock_session(session) {
                Ok(lock) => break lock,
                Err(SettleError::Busy) if waited.elapsed() < Self::PRINT_WAIT => {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                Err(e) => return Err(e.to_string()),
            }
        };
        let scratch = dir.join(".tool-conversation.printing");
        let printed = print(&scratch).and_then(|()| {
            let bytes = std::fs::read(&scratch).map_err(|e| e.to_string())?;
            let file = dir.join(TOOL_CONVERSATION_FILE);
            platform::replace_private_file(&file, &bytes).map_err(|e| e.to_string())?;
            Ok(file)
        });
        let _ = std::fs::remove_file(&scratch);
        printed
    }

    /// Has `print` write the session's conversation into a file of its own beside the session's
    /// checkpoints, gives that file to `read`, then removes it. For a reading between checkpoints
    /// (the takeover gate): it doesn't wait for the session's lock and leaves
    /// [`TOOL_CONVERSATION_FILE`] alone. A reading file left by a process that was killed is
    /// removed by the next reading, once it is older than [`STALE_READING`].
    pub fn read_tool_conversation<T>(
        &self,
        session: &str,
        print: impl FnOnce(&Path) -> Result<(), String>,
        read: impl FnOnce(&Path) -> T,
    ) -> Result<T, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = self.session_dir(session);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for (path, modified) in Self::readings(&dir) {
            if modified.elapsed().is_ok_and(|age| age > STALE_READING) {
                let _ = std::fs::remove_file(path);
            }
        }
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let file = dir.join(format!(
            "{READING_PREFIX}{}-{n}{READING_SUFFIX}",
            std::process::id()
        ));
        let out = print(&file).map(|()| read(&file));
        let _ = std::fs::remove_file(&file);
        out
    }

    /// The reading files in a session's folder, with when each was last written.
    fn readings(dir: &Path) -> Vec<(PathBuf, std::time::SystemTime)> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.starts_with(READING_PREFIX) && name.ends_with(READING_SUFFIX)
            })
            .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
            .collect()
    }

    /// Removes the session's [`TOOL_CONVERSATION_FILE`] once it has no checkpoint left, and any
    /// reading file. The caller holds the session's lock or has just deleted its checkpoints.
    fn forget_tool_conversation(&self, session: &str) -> std::io::Result<()> {
        if self.entries(session).is_empty() {
            let dir = self.session_dir(session);
            let readings = Self::readings(&dir).into_iter().map(|(p, _)| p);
            for path in [TOOL_CONVERSATION_FILE, ".tool-conversation.printing"]
                .map(|name| dir.join(name))
                .into_iter()
                .chain(readings)
            {
                match std::fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Takes the session's lock without waiting: `Busy` while a checkpoint is being saved.
    fn lock_session(&self, session: &str) -> Result<File, SettleError> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.session_dir(session).join(".lock"))?;
        match lock.try_lock() {
            Ok(()) => Ok(lock),
            Err(std::fs::TryLockError::WouldBlock) => Err(SettleError::Busy),
            Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// A stored checkpoint's upload record. One saved before uploads existed has none and reads
    /// as waiting; `None`: no such stored checkpoint, or a record that can't be read.
    pub fn upload_record(&self, session: &str, seq: i64) -> Option<UploadRecord> {
        let dir = self.session_dir(session).join(seq.to_string());
        if !dir.join("facts.json").exists() {
            return None;
        }
        self.record_in(&dir)
    }

    /// The upload record in a checkpoint's folder, whether or not the rest of it can be read.
    fn record_in(&self, dir: &Path) -> Option<UploadRecord> {
        match self.read(&dir.join(UPLOAD_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Some(UploadRecord::waiting(Millis(0)))
            }
            Err(_) => None,
        }
    }

    /// `(seq, upload)` of a session's checkpoints, oldest first, as far back as
    /// `rules::checkpoint::upload_plan` needs them: the newest settled one and the waiting ones
    /// after it. It looks from the newest down and stops at the first settled one, because
    /// everything under that is settled too ([`Shelf::skip_superseded`] goes first, whole, before
    /// a newer one is sent) and no move leads back to waiting. So a session with nothing to send
    /// costs one small file, however many checkpoints it has.
    ///
    /// A record that can't be read is left out. The newest waiting one is the one to send: it is
    /// left out when it can't be read or is past its date, and the next one under it is looked at.
    /// The waiting ones under it will only be skipped, so they aren't loaded.
    pub fn uploads(&self, session: &str, now: Millis) -> Vec<(i64, CheckpointUpload)> {
        let mut out: Vec<(i64, CheckpointUpload)> = Vec::new();
        for (seq, st, dir) in self.entries(session).into_iter().rev() {
            if st != CheckpointState::Stored {
                continue;
            }
            let Some(upload) = self.record_in(&dir).and_then(|r| r.upload()) else {
                continue;
            };
            let waiting = upload == CheckpointUpload::Waiting;
            if waiting && out.is_empty() && self.load_readable(session, seq, now).is_none() {
                continue;
            }
            out.push((seq, upload));
            if !waiting {
                break;
            }
        }
        out.reverse();
        out
    }

    /// Moves a checkpoint's upload (`rules::checkpoint::checkpoint_upload_step`) under the
    /// session's lock, and writes the record whole. A repeat of the move that settled it
    /// answers the same state and writes nothing.
    pub fn settle_upload(
        &self,
        session: &str,
        seq: i64,
        mv: UploadMove,
        answer: Option<String>,
        now: Millis,
    ) -> Result<CheckpointUpload, SettleError> {
        let _lock = self.lock_session(session)?;
        self.settle_locked(session, seq, mv, answer, now)
    }

    /// Skips the waiting checkpoints a newer one replaces (`rules::checkpoint::UploadPlan`'s
    /// `superseded`), and says which it skipped. All under one lock, oldest first: `Busy` skips
    /// none of them, and a crash half way leaves the newer ones waiting, so a waiting checkpoint
    /// never lies under a settled one, where [`Shelf::uploads`] doesn't look. One that is gone,
    /// or lost its facts, can never be sent and holds nothing back.
    pub fn skip_superseded(
        &self,
        session: &str,
        oldest_first: &[i64],
        now: Millis,
    ) -> Result<Vec<i64>, SettleError> {
        let mut skipped = Vec::new();
        if oldest_first.is_empty() {
            return Ok(skipped);
        }
        let _lock = self.lock_session(session)?;
        for &seq in oldest_first {
            let skip = UploadMove::Skip(UploadSkip::Superseded);
            match self.settle_locked(session, seq, skip, None, now) {
                Ok(_) => skipped.push(seq),
                Err(SettleError::Gone) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(skipped)
    }

    /// The move of [`Shelf::settle_upload`]. The caller holds the session's lock.
    fn settle_locked(
        &self,
        session: &str,
        seq: i64,
        mv: UploadMove,
        answer: Option<String>,
        now: Millis,
    ) -> Result<CheckpointUpload, SettleError> {
        let record = self.upload_record(session, seq).ok_or(SettleError::Gone)?;
        let from = record.upload().ok_or(SettleError::Gone)?;
        let to = checkpoint_upload_step(from, mv).map_err(SettleError::Refused)?;
        if to != from {
            let next = UploadRecord {
                state: to.as_str().to_owned(),
                skip: match mv {
                    UploadMove::Skip(why) => Some(why.as_str().to_owned()),
                    _ => None,
                },
                answer: if to == CheckpointUpload::Refused {
                    Some(answer.unwrap_or_default())
                } else {
                    None
                },
                at: now.into(),
            };
            let dir = self.session_dir(session).join(seq.to_string());
            platform::replace_file(
                &dir.join(UPLOAD_FILE),
                &serde_json::to_vec(&next).expect("record serializes"),
            )?;
        }
        Ok(to)
    }

    /// A file an upload sends, made once under the session's lock: an existing one is read
    /// back, so a retry sends the same bytes and the server answers the same.
    pub fn prepare(
        &self,
        session: &str,
        seq: i64,
        name: &str,
        make: impl FnOnce() -> Vec<u8>,
    ) -> Result<Vec<u8>, SettleError> {
        let lock = self.lock_session(session)?;
        let dir = self.session_dir(session).join(seq.to_string());
        if !dir.join("facts.json").exists() {
            return Err(SettleError::Gone);
        }
        let path = dir.join(name);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let b = make();
                platform::replace_file(&path, &b)?;
                b
            }
            Err(e) => return Err(e.into()),
        };
        drop(lock);
        Ok(bytes)
    }

    /// The person deletes a checkpoint (`rondun checkpoint delete`): here at once, and on
    /// the team server through the core's next pass when it may be there
    /// (`rules::checkpoint::UploadMove::Withdraw`). Under the session's lock (waiting for a save
    /// to finish), the upload record is first written whole beside the folder as
    /// `<seq>.withdraw.json`, then the folder is deleted, so a crash between the two leaves the
    /// server delete still to do, and a repeat finishes the local one.
    pub fn withdraw(&self, session: &str, seq: i64, now: Millis) -> Result<Deleted, SettleError> {
        let dir = self.session_dir(session);
        if !dir.exists() {
            return Ok(Deleted::No);
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(".lock"))?;
        lock.lock()?;
        let pending = dir.join(withdraw_file(seq));
        let from = match self.upload_record(session, seq) {
            Some(r) => r.upload().ok_or(SettleError::Gone)?,
            // Not stored here (any more): only a withdrawal left half done may remain.
            None => {
                let deleted = self.delete(session, seq)?;
                drop(lock);
                return Ok(match (pending.exists(), deleted) {
                    (true, _) => Deleted::ServerToo,
                    (false, true) => Deleted::Here,
                    (false, false) => Deleted::No,
                });
            }
        };
        let to =
            checkpoint_upload_step(from, UploadMove::Withdraw).map_err(SettleError::Refused)?;
        if to == CheckpointUpload::Withdrawing {
            let record = UploadRecord {
                state: to.as_str().to_owned(),
                skip: None,
                answer: None,
                at: now.into(),
            };
            platform::replace_file(
                &pending,
                &serde_json::to_vec(&record).expect("record serializes"),
            )?;
        }
        self.delete(session, seq)?;
        drop(lock);
        Ok(if to == CheckpointUpload::Withdrawing {
            Deleted::ServerToo
        } else {
            Deleted::Here
        })
    }

    /// [`Shelf::withdraw`] for every checkpoint of a session.
    pub fn withdraw_session(
        &self,
        session: &str,
        now: Millis,
    ) -> Result<Vec<Deleted>, SettleError> {
        let mut out = Vec::new();
        for (seq, st, path) in self.entries(session) {
            if st == CheckpointState::Stored {
                out.push(self.withdraw(session, seq, now)?);
            } else {
                platform::remove_tree(path)?;
            }
        }
        self.forget_tool_conversation(session)?;
        Ok(out)
    }

    /// `(session, seq)` of every checkpoint deleted here and still to delete on the server.
    pub fn withdrawals(&self) -> Vec<(String, i64)> {
        let mut out = Vec::new();
        for session in self.sessions() {
            for e in std::fs::read_dir(self.session_dir(&session))
                .into_iter()
                .flatten()
                .flatten()
            {
                let name = e.file_name().to_string_lossy().into_owned();
                if let Some(seq) = name
                    .strip_suffix(WITHDRAW_SUFFIX)
                    .and_then(|s| s.parse::<i64>().ok())
                {
                    out.push((session.clone(), seq));
                }
            }
        }
        out.sort();
        out
    }

    /// The server answered the delete: `withdrawing → withdrawn`, and the record goes, under the
    /// session's lock. Repeated, it does nothing.
    pub fn settle_withdrawal(&self, session: &str, seq: i64) -> Result<(), SettleError> {
        let lock = self.lock_session(session)?;
        let path = self.session_dir(session).join(withdraw_file(seq));
        let record: UploadRecord = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| SettleError::Io(e.into()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let from = record.upload().ok_or(SettleError::Gone)?;
        checkpoint_upload_step(from, UploadMove::Withdrawn).map_err(SettleError::Refused)?;
        std::fs::remove_file(&path)?;
        drop(lock);
        Ok(())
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
        platform::remove_tree(&deleting)?;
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
                platform::remove_tree(path)?;
            }
        }
        self.forget_tool_conversation(session)?;
        Ok(n)
    }

    /// Retention: past [`LOCAL_KEEP`] a checkpoint is deleted, and the oldest go first while the
    /// total is over [`LOCAL_MAX_BYTES`]. Half-written and half-deleted folders of sessions not
    /// being saved now are removed. Returns how many checkpoints were deleted.
    pub fn sweep(&self, now: Millis) -> std::io::Result<usize> {
        let mut deleted = 0;
        let mut emptied: Vec<String> = Vec::new();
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
                    platform::remove_tree(path)?;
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
                        emptied.push(session.clone());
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
            emptied.push(session);
        }
        // Only where this sweep deleted the last checkpoint: a conversation printed for the
        // checkpoint being taken now has none yet.
        emptied.sort();
        emptied.dedup();
        for session in emptied {
            if let Ok(lock) = self.lock_session(&session) {
                self.forget_tool_conversation(&session)?;
                drop(lock);
            }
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

// ---- Uploads to the team server ----

/// The session's plan, written by [`Shelf::take`] beside `facts.json`. Not part of the
/// manifest, which describes the code. Sent in every sharing mode: it is the agent's summary,
/// not the conversation.
pub const PLAN_FILE: &str = "plan.md";
/// The file in a checkpoint's folder that says whether it reached the team server.
pub const UPLOAD_FILE: &str = "upload.json";
/// The facts as they leave the machine in `mode`, written once at the first try in that mode, so
/// a retry sends the same.
pub fn team_facts_file(mode: CheckpointMode) -> String {
    format!("team-facts-{}.json", mode.as_str())
}
/// The redacted conversation as it leaves the machine, written once at the first try. Its name
/// is one `rules::checkpoint::is_conversation_file` says is a conversation.
pub const CONVERSATION_FILE: &str = "conversation.json";

/// A conversation its tool keeps only in its own database (OpenCode's), as the tool printed it
/// at the newest checkpoint ([`Shelf::keep_tool_conversation`]): one per session, beside its
/// checkpoints, replaced whole, read as their transcript. Never uploaded; it goes with the
/// session's last checkpoint. Its name isn't one `rules::checkpoint::is_conversation_file` names.
pub const TOOL_CONVERSATION_FILE: &str = "tool-conversation.json";

/// A reading file of [`Shelf::read_tool_conversation`]: the prefix, then the process and a
/// count, then the suffix.
const READING_PREFIX: &str = ".tool-conversation.";
const READING_SUFFIX: &str = ".reading";

/// How old a reading file must be before another reading removes it: longer than a reading
/// takes.
const STALE_READING: std::time::Duration = std::time::Duration::from_secs(120);

const WITHDRAW_SUFFIX: &str = ".withdraw.json";

/// Where a checkpoint deleted here waits for the server's delete: `<seq>.withdraw.json`.
fn withdraw_file(seq: i64) -> String {
    format!("{seq}{WITHDRAW_SUFFIX}")
}

/// What [`Shelf::withdraw`] deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deleted {
    /// There was no such checkpoint.
    No,
    /// Deleted here; nothing of it is on the team server.
    Here,
    /// Deleted here; deleting on the team server waits for the core.
    ServerToo,
}

/// A checkpoint's upload: its state and, once settled, why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadRecord {
    /// `rules::checkpoint::CheckpointUpload`'s word.
    pub state: String,
    /// Set exactly when skipped: `rules::checkpoint::UploadSkip`'s word.
    pub skip: Option<String>,
    /// Set exactly when refused: the server's answer, as JSON text.
    pub answer: Option<String>,
    /// When it last moved, by this machine's clock.
    pub at: api::Time,
}

impl UploadRecord {
    fn waiting(now: Millis) -> UploadRecord {
        UploadRecord {
            state: CheckpointUpload::Waiting.as_str().to_owned(),
            skip: None,
            answer: None,
            at: now.into(),
        }
    }

    /// The state. A record that can't be read is a broken file, said as `None`.
    pub fn upload(&self) -> Option<CheckpointUpload> {
        CheckpointUpload::parse(&self.state)
    }
}

/// Why an upload's state couldn't be moved.
#[derive(Debug)]
pub enum SettleError {
    /// Another process holds the session's lock (a checkpoint being saved): try again later.
    Busy,
    /// No such stored checkpoint.
    Gone,
    /// The move isn't allowed from the state on disk (`rules`' refusal).
    Refused(rules::Refusal),
    Io(std::io::Error),
}

impl std::fmt::Display for SettleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SettleError::Busy => f.write_str("a checkpoint of this session is being saved"),
            SettleError::Gone => f.write_str("the checkpoint is no longer stored"),
            SettleError::Refused(r) => write!(f, "{r:?}"),
            SettleError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SettleError {}

impl From<std::io::Error> for SettleError {
    fn from(e: std::io::Error) -> Self {
        SettleError::Io(e)
    }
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
            plan: None,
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

    /// OpenCode's printed conversation is kept once per session and read as the transcript of
    /// each checkpoint. A failed print leaves the last one; deleting the session's checkpoints
    /// deletes it too.
    #[test]
    fn a_printed_conversation_is_kept_per_session_and_goes_with_its_checkpoints() {
        let t = TempDir::new("shelf-printed");
        let work = clone_with_work(t.path());
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let r = Redactor::new();
        let export = testkit::hooks::folder().join("opencode/1.19.6/export-basic.json");
        let kept = shelf
            .keep_tool_conversation("sess-1", |out| {
                std::fs::copy(&export, out)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .unwrap();
        assert!(kept.ends_with(format!("sess-1/{TOOL_CONVERSATION_FILE}")));
        let saved = shelf
            .take(Take {
                agent: Agent::OpenCode,
                transcript_path: Some(&kept),
                hook_prompts: Vec::new(),
                ..take(&work, Millis(1_000), &r)
            })
            .unwrap();
        assert_eq!(saved.facts.user_messages.len(), 5);
        assert_eq!(saved.facts.commands.len(), 2);
        assert_eq!(saved.facts.transcript.as_deref(), kept.to_str());
        let before = std::fs::read(&kept).unwrap();
        let failed = shelf.keep_tool_conversation("sess-1", |out| {
            std::fs::write(out, "{").unwrap();
            Err("OpenCode no longer has this conversation".into())
        });
        assert_eq!(
            failed.unwrap_err(),
            "OpenCode no longer has this conversation"
        );
        assert_eq!(std::fs::read(&kept).unwrap(), before);
        assert!(!kept.with_file_name(".tool-conversation.printing").exists());
        assert!(saved.manifest.files.iter().all(|f| f.name == BUNDLE_FILE));
        shelf.delete_session("sess-1").unwrap();
        assert!(!kept.exists());
    }

    /// The takeover gate's reading has a file of its own, removed after the reading, after a
    /// failed print too. One left by a killed process goes once it is stale, or with the
    /// session's checkpoints; the kept conversation is left alone.
    #[test]
    fn a_reading_of_the_conversation_leaves_no_file_behind() {
        let t = TempDir::new("shelf-reading");
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let kept = shelf
            .keep_tool_conversation("sess-1", |out| {
                std::fs::write(out, "kept").map_err(|e| e.to_string())
            })
            .unwrap();
        let dir = kept.parent().unwrap().to_path_buf();
        let left = dir.join(format!("{READING_PREFIX}1-0{READING_SUFFIX}"));
        let fresh = dir.join(format!("{READING_PREFIX}2-0{READING_SUFFIX}"));
        std::fs::write(&left, "{").unwrap();
        std::fs::write(&fresh, "{").unwrap();
        let old = std::time::SystemTime::now() - STALE_READING * 2;
        std::fs::File::options()
            .write(true)
            .open(&left)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let mut seen = None;
        let read = shelf
            .read_tool_conversation(
                "sess-1",
                |out| std::fs::write(out, "now").map_err(|e| e.to_string()),
                |p| {
                    seen = Some(p.to_path_buf());
                    std::fs::read_to_string(p).unwrap()
                },
            )
            .unwrap();
        assert_eq!(read, "now");
        assert!(!seen.unwrap().exists());
        assert!(!left.exists() && fresh.exists());
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "kept");
        let failed = shelf.read_tool_conversation(
            "sess-1",
            |out| {
                std::fs::write(out, "{").unwrap();
                Err("OpenCode took too long to export the conversation".to_string())
            },
            |_| unreachable!(),
        );
        assert!(failed.is_err());
        let readings: Vec<_> = Shelf::readings(&dir).into_iter().map(|(p, _)| p).collect();
        assert_eq!(readings, std::slice::from_ref(&fresh));
        shelf.delete_session("sess-1").unwrap();
        assert!(!fresh.exists());
    }

    /// Two saves of one session overlap (the hook's save after tools and the one at the turn's
    /// end). The second waits for the first one's print instead of saving a checkpoint without
    /// the conversation.
    #[test]
    fn a_print_waits_for_another_save_of_the_session() {
        let t = TempDir::new("shelf-print-wait");
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let (started, go) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let first = s.spawn(|| {
                shelf.keep_tool_conversation("sess-1", |out| {
                    started.send(()).unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    std::fs::write(out, "first").map_err(|e| e.to_string())
                })
            });
            go.recv().unwrap();
            let second = shelf
                .keep_tool_conversation("sess-1", |out| {
                    std::fs::write(out, "second").map_err(|e| e.to_string())
                })
                .unwrap();
            first.join().unwrap().unwrap();
            assert_eq!(std::fs::read_to_string(second).unwrap(), "second");
        });
    }

    /// Without a conversation file, an OpenCode checkpoint says its export failed.
    #[test]
    fn an_opencode_checkpoint_without_its_export_says_so() {
        let t = TempDir::new("shelf-no-export");
        let work = clone_with_work(t.path());
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let r = Redactor::new();
        let saved = shelf
            .take(Take {
                agent: Agent::OpenCode,
                ..take(&work, Millis(1_000), &r)
            })
            .unwrap();
        assert_eq!(
            saved.facts.conversation_note.as_deref(),
            Some("OpenCode's conversation couldn't be exported")
        );
        assert_eq!(saved.facts.user_messages, ["Make it work."]);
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
    fn a_checkpoint_has_its_plan_before_its_folder_gets_its_final_name() {
        let t = TempDir::new("plan");
        let work = clone_with_work(t.path());
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let r = Redactor::new();
        let plan = "# Plan\n\n## Steps\n\n- [ ] Add tests\n";
        let mut seen = false;
        let saved = shelf
            .take_with(
                Take {
                    plan: Some(plan),
                    ..take(&work, Millis(1_000), &r)
                },
                |partial| {
                    // Still `.partial`, so nobody reads it yet, and the plan is already in it.
                    assert!(partial.to_string_lossy().ends_with("1.partial"));
                    assert_eq!(std::fs::read_to_string(partial.join(PLAN_FILE))?, plan);
                    assert!(!partial.with_file_name("1").exists());
                    seen = true;
                    Ok(())
                },
            )
            .unwrap();
        assert!(seen);
        assert_eq!(saved.plan().as_deref(), Some(plan));
        assert_eq!(
            shelf.load("sess-1", 1).unwrap().plan().as_deref(),
            Some(plan)
        );
        // The manifest describes the code only.
        assert!(saved.manifest.files.iter().all(|f| f.name != PLAN_FILE));
        // A crash after the plan was written leaves no stored checkpoint.
        let crashed = shelf.take_with(
            Take {
                plan: Some(plan),
                ..take(&work, Millis(2_000), &r)
            },
            |_| Err(std::io::Error::other("crash")),
        );
        assert!(crashed.is_err());
        assert!(shelf.load("sess-1", 2).is_none());
        assert_eq!(shelf.newest("sess-1", Millis(2_000)).unwrap().seq(), 1);
        // A session without a plan has no plan file.
        let none = shelf.take(take(&work, Millis(3_000), &r)).unwrap();
        assert!(none.plan().is_none());
        assert!(!none.dir.join(PLAN_FILE).exists());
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

    #[test]
    fn an_upload_waits_then_settles_once_under_the_lock() {
        use rules::checkpoint::upload_plan;
        let t = TempDir::new("upload");
        let work = clone_with_work(t.path());
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let r = Redactor::new();
        shelf.take(take(&work, Millis(1_000), &r)).unwrap();
        shelf.take(take(&work, Millis(2_000), &r)).unwrap();
        let now = Millis(3_000);
        assert_eq!(
            shelf.uploads("sess-1", now),
            [
                (1, CheckpointUpload::Waiting),
                (2, CheckpointUpload::Waiting)
            ]
        );
        let plan = upload_plan(&shelf.uploads("sess-1", now));
        assert_eq!((plan.send, plan.superseded.as_slice()), (Some(2), &[1][..]));
        let skip = UploadMove::Skip(UploadSkip::Superseded);
        assert_eq!(
            shelf.settle_upload("sess-1", 1, skip, None, now).unwrap(),
            CheckpointUpload::Skipped
        );
        // The server stored 2; the process died before writing it down: the retry converges.
        for _ in 0..2 {
            assert_eq!(
                shelf
                    .settle_upload("sess-1", 2, UploadMove::Stored, None, now)
                    .unwrap(),
                CheckpointUpload::Sent
            );
        }
        let record = shelf.upload_record("sess-1", 1).unwrap();
        assert_eq!(record.skip.as_deref(), Some("superseded"));
        // A settled upload doesn't move again.
        assert!(matches!(
            shelf.settle_upload("sess-1", 2, UploadMove::Refused, Some("{}".into()), now),
            Err(SettleError::Refused(_))
        ));
        // While a checkpoint of the session is being saved, nothing moves.
        let held = File::options()
            .write(true)
            .open(t.path().join("checkpoints/sess-1/.lock"))
            .unwrap();
        held.lock().unwrap();
        assert!(matches!(
            shelf.settle_upload("sess-1", 2, UploadMove::Stored, None, now),
            Err(SettleError::Busy)
        ));
        drop(held);
        // What an upload sends is made once and read back at each retry.
        let first = shelf
            .prepare("sess-1", 2, &team_facts_file(CheckpointMode::Code), || {
                b"one".to_vec()
            })
            .unwrap();
        let again = shelf
            .prepare("sess-1", 2, &team_facts_file(CheckpointMode::Code), || {
                b"two".to_vec()
            })
            .unwrap();
        assert_eq!((first, again), (b"one".to_vec(), b"one".to_vec()));
        assert!(matches!(
            shelf.settle_upload("sess-1", 9, UploadMove::Stored, None, now),
            Err(SettleError::Gone)
        ));
    }

    /// Puts checkpoint `seq` of `session` on the shelf as [`Shelf::take`] leaves one, made of
    /// `like`, saved at `at` and with this upload state.
    fn put(
        shelf: &Shelf,
        like: &Saved,
        session: &str,
        seq: i64,
        upload: CheckpointUpload,
        at: Millis,
    ) -> PathBuf {
        let dir = shelf.session_dir(session).join(seq.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let facts = Facts {
            session: session.to_owned(),
            seq,
            saved_at: at.into(),
            ..like.facts.clone()
        };
        std::fs::write(dir.join("facts.json"), facts.to_json()).unwrap();
        let manifest = serde_json::to_vec(&like.manifest).unwrap();
        std::fs::write(dir.join("manifest.json"), manifest).unwrap();
        let record = UploadRecord {
            state: upload.as_str().to_owned(),
            ..UploadRecord::waiting(at)
        };
        std::fs::write(dir.join(UPLOAD_FILE), serde_json::to_vec(&record).unwrap()).unwrap();
        dir
    }

    /// An empty shelf, and a checkpoint of another one to [`put`] on it.
    fn shelf_to_fill(t: &TempDir) -> (Shelf, Saved) {
        let work = clone_with_work(t.path());
        let r = Redactor::new();
        let like = Shelf::new(t.path().join("like"))
            .take(take(&work, Millis(1_000), &r))
            .unwrap();
        (Shelf::new(t.path().join("checkpoints")), like)
    }

    /// How many files `ask` opens, and its answer.
    fn opens<T>(shelf: &Shelf, ask: impl FnOnce() -> T) -> (u64, T) {
        let before = shelf.opened();
        let answer = ask();
        (shelf.opened() - before, answer)
    }

    #[test]
    fn a_round_with_nothing_new_opens_one_record_a_session() {
        use CheckpointUpload as U;
        let t = TempDir::new("upload-settled");
        let (shelf, like) = shelf_to_fill(&t);
        let newest = [
            ("sess-1", U::Sent),
            ("sess-2", U::Refused),
            ("sess-3", U::Skipped),
        ];
        for (session, upload) in newest {
            for seq in 1..50 {
                put(&shelf, &like, session, seq, U::Skipped, Millis(seq));
            }
            put(&shelf, &like, session, 50, upload, Millis(50));
        }
        // The first round too: nothing is remembered from an earlier one.
        for round in 1..=2 {
            let (opened, lists) = opens(&shelf, || {
                newest.map(|(session, _)| shelf.uploads(session, Millis(60)))
            });
            assert_eq!(opened, 3, "round {round}");
            assert_eq!(lists, newest.map(|(_, upload)| vec![(50, upload)]));
        }
    }

    #[test]
    fn an_older_copy_is_not_sent_after_a_newer_one_that_cannot_be_read() {
        use rules::checkpoint::{UploadPlan, upload_plan};
        let t = TempDir::new("upload-unreadable");
        let (shelf, like) = shelf_to_fill(&t);
        put(
            &shelf,
            &like,
            "sess-1",
            1,
            CheckpointUpload::Waiting,
            Millis(1),
        );
        let sent = put(
            &shelf,
            &like,
            "sess-1",
            2,
            CheckpointUpload::Sent,
            Millis(2),
        );
        std::fs::write(sent.join("facts.json"), "").unwrap();
        let (opened, list) = opens(&shelf, || shelf.uploads("sess-1", Millis(3)));
        assert_eq!(upload_plan(&list), UploadPlan::default());
        assert_eq!(opened, 1);
        std::fs::remove_file(sent.join("facts.json")).unwrap();
        let list = shelf.uploads("sess-1", Millis(3));
        assert_eq!(upload_plan(&list), UploadPlan::default());
    }

    #[test]
    fn only_the_newest_waiting_copy_is_loaded() {
        use rules::checkpoint::upload_plan;
        let t = TempDir::new("upload-waiting");
        let (shelf, like) = shelf_to_fill(&t);
        put(
            &shelf,
            &like,
            "sess-1",
            1,
            CheckpointUpload::Sent,
            Millis(1),
        );
        for seq in 2..=51 {
            put(
                &shelf,
                &like,
                "sess-1",
                seq,
                CheckpointUpload::Waiting,
                Millis(seq),
            );
        }
        let (opened, list) = opens(&shelf, || shelf.uploads("sess-1", Millis(60)));
        let plan = upload_plan(&list);
        assert_eq!(plan.send, Some(51));
        assert_eq!(plan.superseded, (2..=50).collect::<Vec<i64>>());
        // The 51 records, and the facts and manifest of 51.
        assert_eq!(opened, 51 + 2);
    }

    #[test]
    fn a_waiting_copy_past_its_date_or_unreadable_is_left_out() {
        use CheckpointUpload::Waiting;
        let t = TempDir::new("upload-late");
        let (shelf, like) = shelf_to_fill(&t);
        let now = Millis(10) + LOCAL_KEEP;
        put(&shelf, &like, "sess-1", 1, Waiting, Millis(9));
        put(&shelf, &like, "sess-1", 2, Waiting, Millis(10));
        assert_eq!(shelf.uploads("sess-1", now), []);
        assert_eq!(
            shelf.uploads("sess-1", now - Millis(1)).last(),
            Some(&(2, Waiting))
        );
        // Saved while the clock was wrong, or damaged: the one under it goes.
        put(&shelf, &like, "sess-2", 1, Waiting, now);
        put(&shelf, &like, "sess-2", 2, Waiting, Millis(10));
        let damaged = put(&shelf, &like, "sess-2", 3, Waiting, now);
        std::fs::write(damaged.join("manifest.json"), "{").unwrap();
        assert_eq!(shelf.uploads("sess-2", now), [(1, Waiting)]);
    }

    #[test]
    fn the_older_waiting_copies_are_skipped_together_or_not_at_all() {
        use CheckpointUpload::{Sent, Waiting};
        let t = TempDir::new("skip");
        let (shelf, like) = shelf_to_fill(&t);
        let now = Millis(60);
        put(&shelf, &like, "sess-1", 1, Sent, Millis(1));
        for seq in 2..=5 {
            put(&shelf, &like, "sess-1", seq, Waiting, Millis(seq));
        }
        let before = shelf.uploads("sess-1", now);
        let held = shelf.lock_session("sess-1").unwrap();
        assert!(matches!(
            shelf.skip_superseded("sess-1", &[2, 3, 4], now),
            Err(SettleError::Busy)
        ));
        // Nothing to skip needs no lock.
        assert!(
            shelf
                .skip_superseded("sess-1", &[], now)
                .unwrap()
                .is_empty()
        );
        drop(held);
        assert_eq!(shelf.uploads("sess-1", now), before);
        // One lost its facts, one was deleted meanwhile.
        let dir = shelf.session_dir("sess-1");
        std::fs::remove_file(dir.join("3/facts.json")).unwrap();
        assert_eq!(
            shelf.skip_superseded("sess-1", &[2, 3, 4, 9], now).unwrap(),
            [2, 4]
        );
        let record = shelf.upload_record("sess-1", 4).unwrap();
        assert_eq!(record.skip.as_deref(), Some("superseded"));
        assert_eq!(
            shelf.uploads("sess-1", now),
            [(4, CheckpointUpload::Skipped), (5, Waiting)]
        );
    }

    #[test]
    fn the_newest_copy_is_found_by_opening_one() {
        use CheckpointUpload::Skipped;
        let t = TempDir::new("newest");
        let (shelf, like) = shelf_to_fill(&t);
        for seq in 1..=50 {
            put(&shelf, &like, "sess-1", seq, Skipped, Millis(seq));
        }
        let find = || shelf.newest("sess-1", Millis(60)).map(|s| s.seq());
        // Its facts and its manifest.
        assert_eq!(opens(&shelf, find), (2, Some(50)));
        // The newest can't be read: the one under it, and no other.
        let newest = shelf.session_dir("sess-1").join("50");
        std::fs::write(newest.join("facts.json"), "{").unwrap();
        assert_eq!(opens(&shelf, find), (3, Some(49)));
        // A folder being written or deleted is not looked at.
        std::fs::rename(&newest, newest.with_file_name("50.deleting")).unwrap();
        assert_eq!(opens(&shelf, find), (2, Some(49)));
        // Saved while the clock was wrong: past its date, though newer than one that isn't.
        let now = Millis(48) + LOCAL_KEEP;
        put(&shelf, &like, "sess-1", 47, Skipped, now);
        assert_eq!(shelf.newest("sess-1", now).unwrap().seq(), 49);
        assert_eq!(shelf.newest("sess-1", now + Millis(1)).unwrap().seq(), 47);
    }

    #[test]
    fn a_checkpoint_saved_before_uploads_existed_waits() {
        let t = TempDir::new("upload-old");
        let work = clone_with_work(t.path());
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let r = Redactor::new();
        let saved = shelf.take(take(&work, Millis(1_000), &r)).unwrap();
        std::fs::remove_file(saved.dir.join(UPLOAD_FILE)).unwrap();
        assert_eq!(
            shelf.uploads("sess-1", Millis(2_000)),
            [(1, CheckpointUpload::Waiting)]
        );
    }

    #[test]
    fn only_the_conversation_file_is_named_as_one() {
        use rules::checkpoint::is_conversation_file;
        assert!(is_conversation_file(CONVERSATION_FILE));
        for mode in <CheckpointMode as rules::ClosedList>::ALL.iter().copied() {
            assert!(!is_conversation_file(&team_facts_file(mode)));
        }
        assert!(!is_conversation_file(crate::capture::BUNDLE_FILE));
        assert!(!is_conversation_file(UPLOAD_FILE));
    }

    #[test]
    fn a_deleted_checkpoint_waits_for_the_server_delete_even_after_a_crash() {
        let t = TempDir::new("withdraw");
        let work = clone_with_work(t.path());
        let shelf = Shelf::new(t.path().join("checkpoints"));
        let r = Redactor::new();
        let now = Millis(3_000);
        shelf.take(take(&work, Millis(1_000), &r)).unwrap();
        shelf.take(take(&work, Millis(2_000), &r)).unwrap();
        let skip = UploadMove::Skip(UploadSkip::Superseded);
        shelf.settle_upload("sess-1", 1, skip, None, now).unwrap();
        shelf
            .settle_upload("sess-1", 2, UploadMove::Stored, None, now)
            .unwrap();
        // Never sent: deleted here only. Sent: the server's copy goes too.
        assert_eq!(shelf.withdraw("sess-1", 1, now).unwrap(), Deleted::Here);
        // The process dies after writing the record, before deleting the folder.
        let pending = t.path().join("checkpoints/sess-1/2.withdraw.json");
        let record = UploadRecord {
            state: CheckpointUpload::Withdrawing.as_str().to_owned(),
            skip: None,
            answer: None,
            at: now.into(),
        };
        std::fs::write(&pending, serde_json::to_vec(&record).unwrap()).unwrap();
        assert_eq!(shelf.withdrawals(), [("sess-1".to_owned(), 2)]);
        // Run again: the local delete finishes, the server delete still waits.
        assert_eq!(
            shelf.withdraw("sess-1", 2, now).unwrap(),
            Deleted::ServerToo
        );
        assert!(shelf.load("sess-1", 2).is_none());
        assert_eq!(shelf.withdrawals(), [("sess-1".to_owned(), 2)]);
        assert_eq!(
            shelf.withdraw("sess-1", 2, now).unwrap(),
            Deleted::ServerToo
        );
        // The server answered: done, once.
        shelf.settle_withdrawal("sess-1", 2).unwrap();
        shelf.settle_withdrawal("sess-1", 2).unwrap();
        assert!(shelf.withdrawals().is_empty());
        assert_eq!(shelf.withdraw("sess-1", 2, now).unwrap(), Deleted::No);
        // Retention deletes here only.
        let saved = shelf.take(take(&work, Millis(4_000), &r)).unwrap();
        shelf.sweep(saved.delete_after() + Millis(1)).unwrap();
        assert!(shelf.withdrawals().is_empty());
    }
}
