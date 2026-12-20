//! Preview, apply and undo of a tool's settings file (plan 01, section 2 "Changing a tool's
//! settings").
//!
//! Our entry is inserted as text and every other byte stays; undo removes exactly the text we
//! added. The states of a change and the word "connected" are in `rules::setup`. Files are
//! replaced only through `platform`, which retries a busy file on Windows. A file's own line
//! endings, indent, byte order mark, comments and trailing commas are kept.
//!
//! How a change moves:
//!
//! - [`Writer::preview`] reads the files and shows the exact change. Nothing is written.
//! - [`Writer::apply`] records the change as `planned` (refused while another change of the same
//!   file is live), then, under our lock for that file, reads it again: if its hash is no longer
//!   the one previewed, the change is `dropped` and nothing is written. Otherwise the file is
//!   replaced whole and read back, and the change is `applied`.
//! - [`Writer::undo`] removes each piece's exact text when each is found once. When a tool
//!   rewrote the file with its own spacing, it removes our entries by content instead. When our
//!   entries are gone already, the change ends with nothing to remove.
//! - [`Writer::settle`], at each start, settles a `planned` change a crash left behind by
//!   looking in the file.

pub mod block;
pub mod cloud;
pub mod diff;
pub mod disk;
pub mod edit;
pub mod git_hook;
pub mod instructions;
pub mod journal;
pub mod jsonc;
pub mod plan;
pub mod sha;
pub mod tools;

pub use disk::{Disk, RealDisk};
pub use journal::{Change, Journal, MemoryJournal};
pub use plan::Unreadable;
pub use rules::setup::{ConnectionWord, PieceInFile, SetupState};
pub use tools::{AGENTS, Machine, Target, agent_named, in_use, installed, targets, targets_in_use};

use rules::session::Agent;
use rules::setup::{ConnectionFacts, SetupMove, connection_word, setup_step};
use rules::{ClosedList, Millis, Refusal};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Why a file wasn't changed.
#[derive(Debug)]
pub enum Error {
    /// The file can't be read as a settings file.
    Unreadable {
        file: PathBuf,
        why: Unreadable,
    },
    /// Our entries are in the file, but not as we wrote them. Repair or remove them by hand.
    Edited {
        file: PathBuf,
    },
    /// The file changed after the preview; nothing was written. Preview again.
    ChangedSincePreview {
        file: PathBuf,
    },
    /// Another program held the file, or another rondun process held our lock for it.
    Busy {
        file: PathBuf,
        why: String,
    },
    /// `rules::setup` refused the move.
    Refused {
        file: PathBuf,
        refusal: Refusal,
    },
    Io {
        file: PathBuf,
        err: io::Error,
    },
}

impl Error {
    pub fn file(&self) -> &Path {
        match self {
            Error::Unreadable { file, .. }
            | Error::Edited { file }
            | Error::ChangedSincePreview { file }
            | Error::Busy { file, .. }
            | Error::Refused { file, .. }
            | Error::Io { file, .. } => file,
        }
    }

    /// Whether trying again after a new preview may work: the file changed or was busy, or a
    /// change of it is already live (a 409 in the API's words).
    pub fn is_conflict(&self) -> bool {
        matches!(
            self,
            Error::ChangedSincePreview { .. } | Error::Busy { .. } | Error::Refused { .. }
        )
    }

    fn io(file: &Path, err: io::Error) -> Error {
        if platform::is_busy(&err) {
            Error::Busy {
                file: file.to_path_buf(),
                why: err.to_string(),
            }
        } else {
            Error::Io {
                file: file.to_path_buf(),
                err,
            }
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let file = self.file().display();
        match self {
            Error::Unreadable { why, .. } => write!(f, "{file}: {why}; nothing was written"),
            Error::Edited { .. } => write!(
                f,
                "{file}: our entries were edited. Repair or remove them by hand, then run this again"
            ),
            Error::ChangedSincePreview { .. } => write!(
                f,
                "{file} changed after the preview; nothing was written. Look at the new preview"
            ),
            Error::Busy { why, .. } => write!(f, "{file} is busy ({why}); nothing was written"),
            Error::Refused { refusal, .. } => write!(f, "{file}: {}", refusal.message),
            Error::Io { err, .. } => write!(f, "{file}: {err}"),
        }
    }
}

impl std::error::Error for Error {}

/// The SHA-256 of a file's bytes, in hex; `None` when there is no file. An empty file has the
/// hash of no bytes: it is a file, and undo gives it back empty.
pub fn hash_of(bytes: Option<&[u8]>) -> Option<String> {
    bytes.map(sha::hex)
}

/// The change one file would get.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePreview {
    pub target: Target,
    pub before: Option<Vec<u8>>,
    /// [`hash_of`] `before`: `None` when there is no file.
    pub sha_before: Option<String>,
    /// The file after the change; the same as `before` when there is nothing to do.
    pub after: Vec<u8>,
    pub pieces: Vec<String>,
    pub created: Vec<Vec<String>>,
    /// Our entries are there already, exactly: nothing to write.
    pub already: bool,
}

/// One hook as the preview explains it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookLine {
    /// The tool's own event name.
    pub event: &'static str,
    /// What it does, in our words ("Before an edit").
    pub does: &'static str,
    /// The line the tool runs.
    pub line: String,
}

impl FilePreview {
    /// Whether applying creates the file.
    pub fn creates_file(&self) -> bool {
        self.before.is_none() && !self.already
    }

    /// The lines that change, with two lines of context.
    pub fn diff(&self) -> Vec<diff::Line> {
        let before = self
            .before
            .as_deref()
            .map(String::from_utf8_lossy)
            .unwrap_or_default();
        diff::diff(&before, &String::from_utf8_lossy(&self.after), 2)
    }

    /// Each hook, what it does, and the exact line the tool runs.
    pub fn hooks(&self, command: &str) -> Vec<HookLine> {
        self.target
            .hooks
            .iter()
            .map(|h| HookLine {
                event: h.event,
                does: h.does.label(),
                line: tools::line(self.target.form, command, self.target.agent, h.event),
            })
            .collect()
    }
}

/// What `connect` would change for one tool: one entry per file.
#[derive(Debug)]
pub struct Preview {
    pub agent: Agent,
    pub files: Vec<Result<FilePreview, Error>>,
}

/// What applying did to one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Our entries were there already.
    Already,
    /// Written: the change is `applied`.
    Written { id: String },
}

/// What undo did to one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undone {
    /// Our entries weren't there and no change was live.
    NotConnected,
    /// Each piece's exact text was removed.
    Exact,
    /// Our entries were removed by content: the tool had rewritten the file.
    ByContent,
    /// We had created the file and nothing else was in it, so it was deleted.
    Deleted,
    /// Our entries were already gone; the change is ended.
    AlreadyGone,
}

/// What undo would do to one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoPreview {
    pub target: Target,
    pub before: Option<Vec<u8>>,
    /// `None` when undo deletes the file (or there is none).
    pub after: Option<Vec<u8>>,
    pub how: Undone,
}

impl UndoPreview {
    /// The lines that change, with two lines of context.
    pub fn diff(&self) -> Vec<diff::Line> {
        let text = |b: &Option<Vec<u8>>| {
            b.as_deref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default()
        };
        diff::diff(&text(&self.before), &text(&self.after), 2)
    }
}

/// The file undo expects to find.
#[derive(Clone, Copy)]
enum Seen<'a> {
    /// Whatever is there.
    Any,
    /// The file whose [`hash_of`] the person saw in a preview (`None`: no file).
    Was(Option<&'a str>),
}

/// The new content of a file undo writes.
enum NewFile {
    Text(String),
    Delete,
}

/// What undo does to one file.
struct Removal {
    mv: Option<SetupMove>,
    how: Undone,
    write: Option<NewFile>,
}

/// A file's state now, for `doctor` and the app.
#[derive(Debug)]
pub struct FileStatus {
    pub target: Target,
    pub exists: bool,
    pub found: Result<plan::Found, Unreadable>,
    /// The live change of this file, if any.
    pub change: Option<Change>,
    /// For Codex: whether `config.toml` already holds `trusted_hash` entries for our hooks.
    pub codex_trusted: bool,
}

impl FileStatus {
    /// The word for this file. `event_since_added` comes from the store: whether a hook event
    /// of this tool arrived since the change was applied.
    pub fn word(&self, event_since_added: bool) -> ConnectionWord {
        let Ok(found) = &self.found else {
            return ConnectionWord::Changed;
        };
        connection_word(ConnectionFacts {
            piece: found.piece,
            hooks_switched_off: found.switched_off,
            // Codex keeps whether a hook is trusted in `config.toml` under `[hooks.state."..."]`.
            // Once trusted there (or once a hook event arrives), approval is no longer needed.
            awaiting_approval: self.target.agent == Agent::Codex
                && !event_since_added
                && !self.codex_trusted,
            event_since_added,
        })
    }
}

/// Converts a PascalCase Codex event name (`SessionStart`, `PostModelRequest`) to the snake_case
/// key segment Codex writes in `config.toml` (`session_start`, `post_model_request`).
fn codex_event_snake(event: &str) -> String {
    let mut out = String::with_capacity(event.len() + 4);
    for (i, ch) in event.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// One quoted TOML key as text: a literal key (`'C:\x'`) as it is, a basic key (`"C:\\x"`)
/// with its escapes read, so a Windows path matches the hooks file's path.
fn toml_key(quoted: &str) -> Option<String> {
    if let Some(literal) = quoted.strip_prefix('\'') {
        return literal.strip_suffix('\'').map(str::to_owned);
    }
    let body = quoted.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'b' => out.push('\u{8}'),
            't' => out.push('\t'),
            'n' => out.push('\n'),
            'f' => out.push('\u{c}'),
            'r' => out.push('\r'),
            'e' => out.push('\u{1b}'),
            'u' => out.push(hex_char(&mut chars, 4)?),
            'U' => out.push(hex_char(&mut chars, 8)?),
            other => out.push(other),
        }
    }
    Some(out)
}

fn hex_char(chars: &mut std::str::Chars<'_>, digits: usize) -> Option<char> {
    let hex: String = chars.by_ref().take(digits).collect();
    if hex.len() != digits {
        return None;
    }
    char::from_u32(u32::from_str_radix(&hex, 16).ok()?)
}

/// Checks whether a Codex `config.toml` text contains `trusted_hash = "sha256:..."` entries
/// under `[hooks.state."<hooks_file>:<snake_event>:..."]` for every hook in `hooks`.
pub fn codex_config_trusts_hooks(
    config_toml: &str,
    hooks_file: &Path,
    hooks: &[tools::Hook],
) -> bool {
    if hooks.is_empty() {
        return false;
    }
    let mut candidates = vec![hooks_file.to_string_lossy().into_owned()];
    if let Ok(canon) = std::fs::canonicalize(hooks_file) {
        let c = canon.to_string_lossy().into_owned();
        // Windows gives `\\?\C:\…`; Codex writes the path without that prefix.
        let short = c.strip_prefix(r"\\?\").map(str::to_owned);
        for c in [Some(c), short].into_iter().flatten() {
            if !candidates.contains(&c) {
                candidates.push(c);
            }
        }
    }
    let mut trusted_keys: Vec<String> = Vec::new();
    let mut current_key: Option<String> = None;
    for raw in config_toml.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            let inner = &line[1..line.len() - 1];
            current_key = inner.strip_prefix("hooks.state.").and_then(toml_key);
            continue;
        }
        if let Some(key) = &current_key
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == "trusted_hash"
            && v.trim().starts_with("\"sha256:")
            && !trusted_keys.contains(key)
        {
            trusted_keys.push(key.clone());
        }
    }
    hooks.iter().all(|h| {
        let snake = codex_event_snake(h.event);
        candidates.iter().any(|path| {
            let prefix = format!("{path}:{snake}:");
            trusted_keys.iter().any(|k| k.starts_with(&prefix))
        })
    })
}

/// Preview, apply and undo for one machine.
pub struct Writer<'a> {
    pub machine: Machine,
    pub disk: &'a dyn Disk,
    pub journal: &'a dyn Journal,
    /// Where copies of files before a change go; `None` keeps none.
    pub backups: Option<PathBuf>,
}

fn file_key(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn new_id(file: &str, now: Millis) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{file}\n{}\n{}\n{n}", now.0, std::process::id());
    sha::hex(seed.as_bytes())[..16].to_string()
}

impl Writer<'_> {
    fn journal_err(&self, file: &Path) -> impl Fn(io::Error) -> Error + '_ {
        let file = file.to_path_buf();
        move |e| Error::io(&file, e)
    }

    /// The change `connect` would make for `agent`, in the files of its parts that seem
    /// installed ([`targets_in_use`]). Nothing is written.
    pub fn preview(&self, agent: Agent) -> Preview {
        Preview {
            agent,
            files: targets_in_use(agent, &self.machine)
                .into_iter()
                .map(|t| self.preview_file(t))
                .collect(),
        }
    }

    fn preview_file(&self, target: Target) -> Result<FilePreview, Error> {
        let file = target.file.clone();
        let before = self.disk.read(&file).map_err(|e| Error::io(&file, e))?;
        let text = match &before {
            Some(b) => plan::text_of(b).map_err(|why| Error::Unreadable {
                file: file.clone(),
                why,
            })?,
            None => "",
        };
        let unreadable = |why| Error::Unreadable {
            file: file.clone(),
            why,
        };
        let found = plan::found(&target, &self.machine.command, text).map_err(unreadable)?;
        let sha_before = hash_of(before.as_deref());
        match found.piece {
            PieceInFile::Exact => Ok(FilePreview {
                after: before.clone().unwrap_or_default(),
                before,
                sha_before,
                pieces: Vec::new(),
                created: Vec::new(),
                already: true,
                target,
            }),
            PieceInFile::Edited => Err(Error::Edited { file }),
            PieceInFile::Absent => {
                let ins = plan::insert(&target, &self.machine.command, text).map_err(unreadable)?;
                Ok(FilePreview {
                    after: ins.after.into_bytes(),
                    before,
                    sha_before,
                    pieces: ins.pieces,
                    created: ins.created,
                    already: false,
                    target,
                })
            }
        }
    }

    /// Applies a preview the person accepted, file by file.
    pub fn apply(&self, preview: &Preview, now: Millis) -> Vec<Result<Applied, Error>> {
        preview
            .files
            .iter()
            .filter_map(|f| f.as_ref().ok())
            .map(|f| self.apply_file(f, now))
            .collect()
    }

    /// Applies one file's preview.
    pub fn apply_file(&self, p: &FilePreview, now: Millis) -> Result<Applied, Error> {
        if p.already {
            return Ok(Applied::Already);
        }
        let file = &p.target.file;
        let key = file_key(file);
        let id = new_id(&key, now);
        // Our lock for this file is held from before the change is `planned` until it is
        // settled, so `settle` in another process never sees it half way.
        let _held = self.disk.lock(file).map_err(|e| Error::io(file, e))?;
        // none → planned, refused while another change of this file is live. Checked and
        // written under the journal's lock.
        let mut refused = None;
        self.journal
            .update(&mut |rows| {
                let live = rows
                    .iter()
                    .any(|r| r.file == key && r.tool == p.target.agent.as_str() && r.is_live());
                match setup_step(
                    None,
                    SetupMove::Plan {
                        live_change_exists: live,
                    },
                ) {
                    Ok(state) => rows.push(Change {
                        id: id.clone(),
                        tool: p.target.agent.as_str().into(),
                        file: key.clone(),
                        sha_before: p.sha_before.clone(),
                        pieces: p.pieces.clone(),
                        created: p.created.clone(),
                        backup: None,
                        state,
                        changed_ms: now,
                    }),
                    Err(r) => refused = Some(r),
                }
            })
            .map_err(self.journal_err(file))?;
        if let Some(refusal) = refused {
            return Err(Error::Refused {
                file: file.clone(),
                refusal,
            });
        }
        let (mv, result) = self.write_planned(p, &id);
        self.finish(&id, SetupState::Planned, mv, now, file)?;
        result
    }

    /// Under our lock (the caller's): read the file again, write it if it is still the
    /// previewed one, and read it back. Returns the move that settles the planned change, and the
    /// answer.
    fn write_planned(&self, p: &FilePreview, id: &str) -> (SetupMove, Result<Applied, Error>) {
        let file = &p.target.file;
        let dropped = SetupMove::Write {
            file_unchanged: false,
        };
        let now_bytes = match self.disk.read(file) {
            Ok(b) => b,
            Err(e) => return (dropped, Err(Error::io(file, e))),
        };
        if hash_of(now_bytes.as_deref()) != p.sha_before {
            return (
                dropped,
                Err(Error::ChangedSincePreview { file: file.clone() }),
            );
        }
        if let (Some(dir), Some(before)) = (&self.backups, &p.before)
            && let Err(e) = self.disk.replace(&dir.join(format!("{id}.bak")), before)
        {
            return (dropped, Err(Error::io(file, e)));
        }
        if let Err(e) = self.disk.replace(file, &p.after) {
            return (dropped, Err(Error::io(file, e)));
        }
        // Read back: a tool may have written in the same instant.
        let back = self.disk.read(file).ok().flatten();
        if back.as_deref() == Some(p.after.as_slice()) {
            return (
                SetupMove::Write {
                    file_unchanged: true,
                },
                Ok(Applied::Written { id: id.into() }),
            );
        }
        let ours = back
            .as_deref()
            .and_then(|b| plan::text_of(b).ok())
            .and_then(|t| plan::found(&p.target, &self.machine.command, t).ok())
            .is_some_and(|f| f.piece == PieceInFile::Exact);
        (
            SetupMove::Settle {
                piece_in_file: ours,
            },
            if ours {
                Ok(Applied::Written { id: id.into() })
            } else {
                Err(Error::ChangedSincePreview { file: file.clone() })
            },
        )
    }

    /// Moves change `id` from `from` by `mv`, only if it is still in `from` (compare and set).
    fn finish(
        &self,
        id: &str,
        from: SetupState,
        mv: SetupMove,
        now: Millis,
        file: &Path,
    ) -> Result<(), Error> {
        let to = setup_step(Some(from), mv).map_err(|refusal| Error::Refused {
            file: file.to_path_buf(),
            refusal,
        })?;
        self.journal
            .update(&mut |rows| {
                if let Some(r) = rows.iter_mut().find(|r| r.id == id && r.state == from) {
                    r.state = to;
                    r.changed_ms = now;
                    if to == SetupState::Applied
                        && let Some(dir) = &self.backups
                        && !r.created_file()
                    {
                        r.backup = Some(file_key(&dir.join(format!("{id}.bak"))));
                    }
                }
            })
            .map_err(self.journal_err(file))
    }

    /// Settles the `planned` changes a crash left behind, by looking in each file: our entries
    /// there make it `applied`, otherwise `dropped`.
    pub fn settle(&self, now: Millis) -> io::Result<Vec<(String, SetupState)>> {
        let planned: Vec<Change> = self
            .journal
            .rows()?
            .into_iter()
            .filter(|r| r.state == SetupState::Planned)
            .collect();
        let mut out = Vec::new();
        for r in planned {
            let Some(target) = Agent::parse(&r.tool).and_then(|a| {
                targets(a, &self.machine)
                    .into_iter()
                    .find(|t| file_key(&t.file) == r.file)
            }) else {
                continue;
            };
            let _held = self.disk.lock(&target.file)?;
            // A change being applied holds this lock; once we have it, it may be settled.
            let still_planned = self
                .journal
                .rows()?
                .iter()
                .any(|x| x.id == r.id && x.state == SetupState::Planned);
            if !still_planned {
                continue;
            }
            let in_file = {
                self.disk
                    .read(&target.file)?
                    .as_deref()
                    .and_then(|b| plan::text_of(b).ok())
                    .map(|t| {
                        r.pieces.iter().all(|p| t.matches(p.as_str()).count() == 1)
                            || plan::found(&target, &self.machine.command, t)
                                .is_ok_and(|f| f.piece == PieceInFile::Exact)
                    })
                    .unwrap_or(false)
            };
            let mv = SetupMove::Settle {
                piece_in_file: in_file,
            };
            if let Ok(to) = setup_step(Some(SetupState::Planned), mv) {
                self.finish(&r.id, SetupState::Planned, mv, now, &target.file)
                    .map_err(|e| io::Error::other(e.to_string()))?;
                out.push((r.id, to));
            }
        }
        Ok(out)
    }

    /// Removes what `connect` added for `agent`, file by file.
    pub fn undo(&self, agent: Agent, now: Millis) -> Vec<Result<Undone, Error>> {
        if let Err(e) = self.settle(now) {
            return vec![Err(Error::Io {
                file: PathBuf::new(),
                err: e,
            })];
        }
        targets(agent, &self.machine)
            .into_iter()
            .map(|t| self.undo_file(&t, Seen::Any, now))
            .collect()
    }

    /// Removes what `connect` added to one file, only if the file is still the one the person
    /// saw: `seen` is its [`hash_of`] from the preview (`None`: there was no file). Checked
    /// under our lock for the file, so a file changed since the preview gets
    /// [`Error::ChangedSincePreview`] and is not written.
    pub fn undo_seen(&self, t: &Target, seen: Option<&str>, now: Millis) -> Result<Undone, Error> {
        self.settle(now).map_err(|err| Error::Io {
            file: t.file.clone(),
            err,
        })?;
        self.undo_file(t, Seen::Was(seen), now)
    }

    /// The applied change of `t`'s file, if any.
    fn applied_change(&self, t: &Target) -> Result<Option<Change>, Error> {
        let key = file_key(&t.file);
        Ok(self
            .journal
            .rows()
            .map_err(self.journal_err(&t.file))?
            .into_iter()
            .find(|r| {
                r.file == key && r.tool == t.agent.as_str() && r.state == SetupState::Applied
            }))
    }

    fn read_text(&self, file: &Path) -> Result<Option<Vec<u8>>, Error> {
        let bytes = self.disk.read(file).map_err(|e| Error::io(file, e))?;
        if let Some(b) = &bytes {
            plan::text_of(b).map_err(|why| Error::Unreadable {
                file: file.to_path_buf(),
                why,
            })?;
        }
        Ok(bytes)
    }

    /// What undo would do to each file of `agent`, without writing.
    pub fn undo_preview(&self, agent: Agent) -> Vec<Result<UndoPreview, Error>> {
        targets(agent, &self.machine)
            .into_iter()
            .map(|t| {
                let change = self.applied_change(&t)?;
                let before = self.read_text(&t.file)?;
                let r = self.removal(&t, before.as_deref(), change.as_ref())?;
                Ok(UndoPreview {
                    after: match r.write {
                        Some(NewFile::Text(text)) => Some(text.into_bytes()),
                        Some(NewFile::Delete) => None,
                        None => before.clone(),
                    },
                    before,
                    how: r.how,
                    target: t,
                })
            })
            .collect()
    }

    fn undo_file(&self, t: &Target, seen: Seen<'_>, now: Millis) -> Result<Undone, Error> {
        let file = &t.file;
        let change = self.applied_change(t)?;
        let (mv, how) = {
            let _held = self.disk.lock(file).map_err(|e| Error::io(file, e))?;
            let bytes = self.read_text(file)?;
            if let Seen::Was(seen) = seen
                && hash_of(bytes.as_deref()).as_deref() != seen
            {
                return Err(Error::ChangedSincePreview { file: file.clone() });
            }
            let r = self.removal(t, bytes.as_deref(), change.as_ref())?;
            match r.write {
                Some(NewFile::Delete) => self.disk.remove(file),
                Some(NewFile::Text(text)) => self.disk.replace(file, text.as_bytes()),
                None => Ok(()),
            }
            .map_err(|e| Error::io(file, e))?;
            (r.mv, r.how)
        };
        if let (Some(c), Some(mv)) = (&change, mv) {
            self.finish(&c.id, SetupState::Applied, mv, now, file)?;
        }
        Ok(how)
    }

    /// Works out the file without our entries, the move for the live change if there is one,
    /// and what that is called. Writes nothing.
    fn removal(
        &self,
        t: &Target,
        bytes: Option<&[u8]>,
        change: Option<&Change>,
    ) -> Result<Removal, Error> {
        let file = &t.file;
        let command = &self.machine.command;
        let text = bytes.and_then(|b| plan::text_of(b).ok());
        let found = match text {
            Some(text) => plan::found(t, command, text).map_err(|why| Error::Unreadable {
                file: file.clone(),
                why,
            })?,
            None => plan::Found {
                piece: PieceInFile::Absent,
                switched_off: false,
            },
        };
        let exact = change
            .zip(text)
            .and_then(|(c, text)| plan::remove_exact(t, command, text, &c.pieces));
        let (new_text, how) = match (exact, text) {
            (Some(t), _) => (t, Undone::Exact),
            (None, Some(text)) if found.piece != PieceInFile::Absent => {
                match plan::remove_by_content(
                    t,
                    command,
                    text,
                    change.map(|c| c.created.as_slice()),
                ) {
                    Ok(out) => (out, Undone::ByContent),
                    Err(nf) => {
                        let refusal = setup_step(
                            Some(SetupState::Applied),
                            SetupMove::Undo {
                                pieces_found: nf.pieces_found,
                            },
                        )
                        .err();
                        return Err(match (change, refusal) {
                            (Some(_), Some(refusal)) => Error::Refused {
                                file: file.clone(),
                                refusal,
                            },
                            _ => Error::Edited { file: file.clone() },
                        });
                    }
                }
            }
            // Nothing of ours in the file.
            _ => {
                return Ok(Removal {
                    mv: change.map(|_| SetupMove::Gone),
                    how: if change.is_some() {
                        Undone::AlreadyGone
                    } else {
                        Undone::NotConnected
                    },
                    write: None,
                });
            }
        };
        // A file we created is deleted only when nothing but ours is in it: no member and no
        // comment of the person's. Otherwise ours are removed and the file stays.
        let ours_alone = change.map_or(t.own_file(), Change::created_file);
        let (how, write) = if ours_alone && plan::only_ours_left(t, &new_text) {
            (Undone::Deleted, NewFile::Delete)
        } else {
            (how, NewFile::Text(new_text))
        };
        Ok(Removal {
            mv: Some(SetupMove::Undo { pieces_found: 1 }),
            how,
            write: Some(write),
        })
    }

    /// Each file of `agent` that counts here, as it is now: the files of its parts that seem
    /// installed, and any file with a live change. A part that isn't installed doesn't make the
    /// tool "Not connected" (Grok Build's terminal without its desktop app); every file when
    /// none counts.
    pub fn status(&self, agent: Agent) -> Vec<FileStatus> {
        let rows = self.journal.rows().unwrap_or_default();
        let live = |t: &Target| {
            rows.iter()
                .any(|r| r.file == file_key(&t.file) && r.tool == t.agent.as_str() && r.is_live())
        };
        let all = targets(agent, &self.machine);
        let counted: Vec<Target> = all
            .iter()
            .filter(|t| in_use(t, &self.machine) || live(t))
            .cloned()
            .collect();
        let files = if counted.is_empty() { all } else { counted };
        files
            .into_iter()
            .map(|t| {
                let key = file_key(&t.file);
                let change = rows
                    .iter()
                    .find(|r| r.file == key && r.tool == t.agent.as_str() && r.is_live())
                    .cloned();
                let bytes = self.disk.read(&t.file);
                let exists = matches!(bytes, Ok(Some(_)));
                let found = match &bytes {
                    Ok(Some(b)) => plan::text_of(b)
                        .and_then(|text| plan::found(&t, &self.machine.command, text)),
                    Ok(None) => Ok(plan::Found {
                        piece: PieceInFile::Absent,
                        switched_off: false,
                    }),
                    Err(e) => Err(Unreadable::NotJson(e.to_string())),
                };
                let codex_trusted = if t.agent == Agent::Codex {
                    t.file
                        .parent()
                        .and_then(|dir| self.disk.read(&dir.join("config.toml")).ok().flatten())
                        .and_then(|b| String::from_utf8(b).ok())
                        .is_some_and(|cfg| codex_config_trusts_hooks(&cfg, &t.file, t.hooks))
                } else {
                    false
                };
                FileStatus {
                    target: t,
                    exists,
                    found,
                    change,
                    codex_trusted,
                }
            })
            .collect()
    }

    /// The tools whose files hold a live change or our entries: what `uninstall` undoes.
    pub fn connected_agents(&self) -> Vec<Agent> {
        AGENTS
            .into_iter()
            .filter(|a| {
                self.status(*a).iter().any(|s| {
                    s.change.is_some()
                        || s.found
                            .as_ref()
                            .is_ok_and(|f| f.piece != PieceInFile::Absent)
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod codex_trust_tests {
    use super::*;

    #[test]
    fn a_quoted_toml_key_is_read_as_codex_wrote_it() {
        assert_eq!(
            toml_key(r#""C:\\Users\\ana\\.codex\\hooks.json:stop:0:0""#).as_deref(),
            Some(r"C:\Users\ana\.codex\hooks.json:stop:0:0")
        );
        assert_eq!(
            toml_key(r"'C:\Users\ana\hooks.json:stop:0:0'").as_deref(),
            Some(r"C:\Users\ana\hooks.json:stop:0:0")
        );
        assert_eq!(toml_key(r#""a\u00e9\"b""#).as_deref(), Some("a\u{e9}\"b"));
        assert_eq!(toml_key(r#""broken\""#), None);
        assert_eq!(toml_key("bare"), None);
    }

    #[test]
    fn codex_config_trusts_all_seven_hook_events() {
        let m = Machine {
            home: PathBuf::from("/home/ana"),
            windows: false,
            command: "/home/ana/.rondun/bin/rondun".into(),
            codex_home: None,
            claude_config_dir: None,
            opencode_dir: None,
        };
        let t = &targets(Agent::Codex, &m)[0];
        // The hooks file's path as Codex writes it in a TOML key: on Windows the separators
        // are backslashes, escaped.
        let file = t.file.display().to_string().replace('\\', "\\\\");
        let mut toml = String::new();
        for ev in [
            "session_start",
            "user_prompt_submit",
            "pre_tool_use",
            "post_tool_use",
            "stop",
            "post_model_request",
            "session_end",
        ] {
            toml.push_str(&format!(
                "[hooks.state.\"{file}:{ev}:0:0\"]\ntrusted_hash = \"sha256:abc\"\n\n"
            ));
        }
        assert!(codex_config_trusts_hooks(&toml, &t.file, t.hooks));
        assert!(!codex_config_trusts_hooks(
            &toml.replace("post_model_request", "other"),
            &t.file,
            t.hooks
        ));
    }
}
