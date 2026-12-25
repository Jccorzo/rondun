//! Two-way mirror between a project's canonical folder (`~/rondun/projects/<project>/`) and a
//! git-excluded workspace folder inside each linked repository checkout
//! (`<repo>/.rondun/files/<project>/`).
//!
//! Agents and desktop IDEs (Claude Code Desktop, Codex, Cursor, Antigravity) restrict file links
//! and workspace viewers to paths inside the session's repository folder. Mirroring project files
//! into `<repo>/.rondun/files/<project>/` — hidden from git via `.git/info/exclude`, never
//! touching `.gitignore` — lets agents and IDEs read, write, and click-to-open plans naturally
//! while `~/rondun/projects/<project>/` stays the canonical store for Desktop UI, local history,
//! and team sync.

use super::cloud;
use super::hidden::{self, Hidden};
use super::known;
use super::marker::Marker;
use super::scan;
use super::seen::{Folder, Now, Read, Seen};
use super::sync::{remove_empty_parents, write_whole};
use super::{
    FilesError, LOCK_WAIT, folder_of, is_gone, locked, locked_within, named_project, ready_folder,
};
use platform::Folders;
use rules::Millis;
use rules::project::{FolderState, Follow, ProjectLink};
use rules::project_file as pf;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use store::{ProjectRow, Store};

/// Subdirectory inside `<repo>/.rondun/files/` where per-project mirror sync state lives.
pub(crate) const STATE_DIR: &str = ".mirror-state";

/// Summary of what one mirror pass copied or removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirrorReport {
    /// Files written or removed in the canonical `~/rondun/projects/<project>/` folder.
    pub canonical_changed: usize,
    /// Files written or removed in `<repo>/.rondun/files/<project>/`.
    pub mirror_changed: usize,
}

/// The repo-local mirror locations prepared for one repository checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceMirror {
    /// `<repo>/.rondun/files/<project_folder>`
    pub project_dir: PathBuf,
    /// Repo-local paths (or canonical fallbacks) for each active read-only shortcut.
    pub read_only: Vec<PathBuf>,
    pub report: MirrorReport,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct MirrorState {
    files: BTreeMap<String, String>,
}

/// What the files held when this process last read them.
static SEEN: LazyLock<Seen> = LazyLock::new(Seen::default);

/// A file as a pass found it. Its bytes are read when they are needed ([`TwoWay::look`]).
struct DiskFile {
    sha256: String,
    /// Its path on disk, below the folder: the names as the disk has them.
    disk: PathBuf,
}

/// The repo-local mirror directory for `project_folder` inside `checkout`.
pub fn workspace_project_dir(checkout: &Path, project_folder: &str) -> PathBuf {
    cloud::files_dir(checkout).join(project_folder)
}

fn state_file_path(checkout: &Path, project_folder: &str) -> PathBuf {
    cloud::files_dir(checkout)
        .join(STATE_DIR)
        .join(format!("{project_folder}.json"))
}

/// Whether project files may be written beside `checkout` now: git ignores them there
/// ([`hidden::of`]), and the checkout isn't inside `folders.projects()`. Asked right before each
/// write.
fn may_write(folders: &Folders, checkout: &Path) -> bool {
    if !checkout.is_dir() {
        return false;
    }
    let real = |p: &Path| platform::canonical_path(p).unwrap_or_else(|_| p.to_path_buf());
    !real(checkout).starts_with(real(folders.projects()))
        && hidden::of(folders, checkout) == Hidden::Yes
}

fn load_state(path: &Path) -> MirrorState {
    std::fs::read(platform::long_path(path))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(path: &Path, state: &MirrorState) -> Result<(), FilesError> {
    let long = platform::long_path(path);
    if let Some(parent) = long.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(state).map_err(std::io::Error::other)?;
    platform::replace_file(&long, &bytes)?;
    Ok(())
}

/// What one side of the mirror has at a path.
enum Held {
    File(DiskFile),
    /// A file is there, but it isn't mirrored: it is too large, has a name the rules refuse, or
    /// can't be read now. It is not a file that was deleted, so neither side changes for it.
    Kept,
}

/// The files of one side, by their path in the project.
type Tree = BTreeMap<String, Held>;

fn read_tree(root: &Path, seen: &Seen, now: Millis) -> Result<Tree, FilesError> {
    let mut out = Tree::new();
    if !root.is_dir() {
        return Ok(out);
    }
    let walked = scan::walk(root, &pf::ignored)?;
    let mut before = seen.take(root);
    let mut known = Folder::new();
    for f in walked.files {
        if f.size as usize > pf::MAX_FILE_BYTES || pf::check_path(&f.path).is_err() {
            out.insert(f.path, Held::Kept);
            continue;
        }
        let was = before.remove(&f.disk);
        let (sha256, was) = match was.and_then(|was| seen.still(was, f.stamp(), now)) {
            Some(was) => (was.sha256().to_owned(), Some(was)),
            None => match seen.read(&root.join(&f.disk)) {
                Now::File(read) => {
                    let was = seen.was(&read, now);
                    (read.sha256, was)
                }
                // Removed since the walk.
                Now::Nothing => continue,
                Now::Unread => {
                    out.insert(f.path, Held::Kept);
                    continue;
                }
            },
        };
        if let Some(was) = was {
            known.insert(f.disk.clone(), was);
        }
        let disk = f.disk;
        out.insert(f.path, Held::File(DiskFile { sha256, disk }));
    }
    seen.put(root, known, now);
    Ok(out)
}

/// Removes the file at `rel` and the folders above it that are empty then, up to `root`.
fn remove_file_and_empty_parents(root: &Path, rel: &Path) -> std::io::Result<()> {
    let full = platform::long_path(&root.join(rel));
    std::fs::remove_file(&full)?;
    remove_empty_parents(&platform::long_path(root), &full);
    Ok(())
}

fn make_writable_if_exists(path: &Path) {
    let long = platform::long_path(path);
    if let Ok(meta) = std::fs::symlink_metadata(&long) {
        let mut perm = meta.permissions();
        if perm.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(&long, perm);
        }
    }
}

/// One file of a pass, as each side has it: its path there and what it holds.
type Sided<'a> = Option<(&'a str, &'a Held)>;

/// The names of one file ([`pf::path_key`]) on each side and in the last agreed state.
#[derive(Default)]
struct Names<'a> {
    canonical: Vec<(&'a str, &'a Held)>,
    mirror: Vec<(&'a str, &'a Held)>,
    agreed: Vec<(&'a str, &'a str)>,
}

/// Until when a pass may begin to change a file; `None` for one that has all the time it needs. Each file is written whole, but a process that ends in the middle of one leaves
/// its temporary file behind: a caller that ends soon says when, with time for the last file.
#[derive(Clone, Copy)]
struct Until(Option<Instant>);

impl Until {
    fn go_on(self) -> Result<(), FilesError> {
        if self.0.is_some_and(|end| Instant::now() >= end) {
            let over = "the time to bring the files along is over";
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, over).into());
        }
        Ok(())
    }
}

/// Told before a pass puts files into the canonical folder ([`Store::wait_along`]): the name of the
/// file they are at or beside, what the two sides last agreed on for it, and what the files hold.
type Along<'a> = dyn FnMut(&str, Option<&str>, &[&Read]) -> Result<(), FilesError> + 'a;

#[derive(Clone, Copy)]
enum Side {
    Canonical,
    Mirror,
}

struct TwoWay<'a> {
    along: &'a mut Along<'a>,
    canonical: &'a Path,
    mirror: &'a Path,
    seen: &'a Seen,
    now: Millis,
    until: Until,
    next: MirrorState,
    report: MirrorReport,
}

impl TwoWay<'_> {
    fn root(&self, side: Side) -> &Path {
        match side {
            Side::Canonical => self.canonical,
            Side::Mirror => self.mirror,
        }
    }

    fn changed(&mut self, side: Side) {
        match side {
            Side::Canonical => self.report.canonical_changed += 1,
            Side::Mirror => self.report.mirror_changed += 1,
        }
    }

    /// What `side` has at `rel` now, read again because one of the two sides is about to change.
    /// `found`: the file the pass found for it.
    fn look(&self, side: Side, rel: &str, found: Option<(&str, &DiskFile)>) -> Now {
        let root = self.root(side);
        let disk = match found {
            Some((name, f)) if name == rel => f.disk.as_path(),
            _ => Path::new(rel),
        };
        self.seen.forget(root, disk);
        match self.seen.read(&root.join(disk)) {
            // It went away since the pass found it, or its whole folder did. An editor may be in
            // the middle of a save: only a later pass takes it for deleted.
            Now::Nothing if found.is_some() || !root.is_dir() => Now::Unread,
            now => now,
        }
    }

    /// Writes `file` at `rel` on one side. Only `over`, the text that this pass has decided to
    /// write over, may be there by then: with another one somebody saved it since. Then nothing
    /// changes and the answer is `false`. Where the system can swap two files, it is looked at once
    /// more after that ([`platform::replace_file_if`]).
    fn put(
        &mut self,
        side: Side,
        rel: &str,
        file: &Read,
        over: Option<&str>,
    ) -> Result<bool, FilesError> {
        let at = platform::long_path(&self.root(side).join(rel));
        if let Some(dir) = at.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let written = platform::replace_file_if(&at, &file.bytes, |old| {
            Ok(match self.seen.read(old) {
                Now::File(there) => {
                    over == Some(there.sha256.as_str()) || there.sha256 == file.sha256
                }
                Now::Nothing => true,
                Now::Unread => false,
            })
        })?;
        if written {
            platform::set_executable(&at, file.executable)?;
            self.changed(side);
        }
        Ok(written)
    }

    /// Removes a file that the other side no longer has, while it holds `known`, what the two sides
    /// last agreed on. `false`: somebody saved it since, or it couldn't be removed now.
    fn remove(&mut self, side: Side, file: &DiskFile, known: &str) -> bool {
        let root = platform::long_path(self.root(side));
        let at = platform::long_path(&self.root(side).join(&file.disk));
        let removed = platform::remove_file_if(&at, |old| {
            Ok(matches!(self.seen.read(old), Now::File(there) if there.sha256 == known))
        });
        let removed = removed.unwrap_or(false);
        if removed {
            remove_empty_parents(&root, &at);
            self.changed(side);
        }
        removed
    }

    fn agree(&mut self, rel: &str, sha256: &str) {
        self.next.files.insert(rel.to_owned(), sha256.to_owned());
    }

    /// One name for a file whose two sides differ only by the letter case of its name: the side
    /// that still has the last agreed name takes the other's, which is the rename; with no such
    /// side, the canonical name stays. A rename, not a delete and a write: on a file system
    /// that folds letter case the two names are one file, and deleting the old name deletes it.
    /// Folders that differ by letter case stay as each side has them.
    fn one_name<'p>(
        &mut self,
        c: &'p str,
        m: &'p str,
        agreed: Option<&str>,
    ) -> Result<(&'p str, &'p str), FilesError> {
        let folder = |p: &'p str| p.rsplit_once('/').map(|(dir, _)| dir);
        if c == m || folder(c) != folder(m) {
            return Ok((c, m));
        }
        self.until.go_on()?;
        let rename = |root: &Path, from: &str, to: &str| {
            let (from, to) = (root.join(from), root.join(to));
            let number = |p: &Path| {
                let meta = platform::long_path(p).symlink_metadata();
                meta.map(|m| platform::file_number(&m)).ok()
            };
            // Where the two names are two files, another one may have come there since.
            if number(&to).is_some_and(|there| Some(there) != number(&from)) {
                return Err(std::io::ErrorKind::ResourceBusy.into());
            }
            platform::rename_letter_case(&from, &to)
        };
        // A busy file keeps its name until a later pass.
        let busy = |r: std::io::Result<()>| match r {
            Err(e) if platform::is_busy(&e) => Ok(false),
            r => r.map(|()| true),
        };
        if agreed == Some(c) {
            if !busy(rename(self.canonical, c, m))? {
                return Ok((c, m));
            }
            self.report.canonical_changed += 1;
            Ok((m, m))
        } else {
            if !busy(rename(self.mirror, m, c))? {
                return Ok((c, m));
            }
            self.report.mirror_changed += 1;
            Ok((c, c))
        }
    }

    fn one(
        &mut self,
        c: Sided<'_>,
        m: Sided<'_>,
        agreed: Option<(&str, &str)>,
    ) -> Result<(), FilesError> {
        let kept = |side: Sided<'_>| matches!(side, Some((_, Held::Kept)));
        let done = !kept(c) && !kept(m) && self.bring_together(c, m, agreed)?;
        if !done && let Some((rel, sha256)) = agreed {
            // Both sides stay as they are, and so does what they last agreed on.
            self.agree(rel, sha256);
        }
        Ok(())
    }

    /// Makes one file the same on both sides. `false`: not in this pass.
    ///
    /// What the pass found on the disk decides only that there is nothing to do. Before a file is
    /// written over or removed, both sides are read again, and that decides what becomes of them.
    fn bring_together(
        &mut self,
        c: Sided<'_>,
        m: Sided<'_>,
        agreed: Option<(&str, &str)>,
    ) -> Result<bool, FilesError> {
        fn file<'a>(side: Sided<'a>) -> Option<(&'a str, &'a DiskFile)> {
            match side {
                Some((rel, Held::File(f))) => Some((rel, f)),
                _ => None,
            }
        }
        let (c, m) = (file(c), file(m));
        let (c_rel, m_rel) = match (c, m) {
            (Some((c_rel, cf)), Some((m_rel, mf))) => {
                let names = self.one_name(c_rel, m_rel, agreed.map(|(rel, _)| rel))?;
                if cf.sha256 == mf.sha256 {
                    self.agree(names.0, &cf.sha256);
                    return Ok(true);
                }
                names
            }
            (Some((rel, _)), None) | (None, Some((rel, _))) => (rel, rel),
            (None, None) => return Ok(true),
        };
        // Once, before all of it: the files of a conflict belong together.
        self.until.go_on()?;
        let c_now = self.look(Side::Canonical, c_rel, c);
        let m_now = self.look(Side::Mirror, m_rel, m);
        let agreed_sha = agreed.map(|(_, sha256)| sha256);
        match (&c_now, &m_now) {
            (Now::File(cf), Now::File(mf)) => self.both(c_rel, m_rel, cf, mf, agreed_sha),
            (Now::File(cf), Now::Nothing) => {
                if let Some((_, found)) = c
                    && agreed_sha == Some(cf.sha256.as_str())
                {
                    // Previously synced, now removed from mirror while canonical untouched.
                    return Ok(self.remove(Side::Canonical, found, &cf.sha256));
                }
                // New or updated in canonical (or `.rondun/` was freshly created/wiped).
                let written = self.put(Side::Mirror, m_rel, cf, None)?;
                if written {
                    self.agree(c_rel, &cf.sha256);
                }
                Ok(written)
            }
            (Now::Nothing, Now::File(mf)) => {
                if let Some((_, found)) = m
                    && agreed_sha == Some(mf.sha256.as_str())
                {
                    // Previously synced, now removed from canonical while mirror untouched.
                    return Ok(self.remove(Side::Mirror, found, &mf.sha256));
                }
                // New or updated in mirror (e.g. plan written by agent in repo workspace).
                (self.along)(c_rel, agreed_sha, &[mf])?;
                let written = self.put(Side::Canonical, c_rel, mf, None)?;
                if written {
                    self.agree(c_rel, &mf.sha256);
                }
                Ok(written)
            }
            (Now::Unread, _) | (_, Now::Unread) | (Now::Nothing, Now::Nothing) => Ok(false),
        }
    }

    /// [`TwoWay::bring_together`] for a file that is on both sides.
    fn both(
        &mut self,
        c_rel: &str,
        m_rel: &str,
        c: &Read,
        m: &Read,
        agreed: Option<&str>,
    ) -> Result<bool, FilesError> {
        if c.sha256 == m.sha256 {
            self.agree(c_rel, &c.sha256);
            return Ok(true);
        }
        let to_canonical = if agreed == Some(c.sha256.as_str()) {
            // Canonical unchanged, mirror edited → copy mirror → canonical.
            (self.along)(c_rel, agreed, &[m])?;
            true
        } else if agreed == Some(m.sha256.as_str()) {
            // Mirror unchanged, canonical edited → copy canonical → mirror.
            false
        } else {
            // Both changed since they agreed. The newer one keeps the name (the canonical one on a
            // tie), and the other is kept beside it as a conflict copy on both sides: no content
            // is lost.
            (self.along)(c_rel, agreed, &[c, m])?;
            let mirror_wins = m.mtime_ns() > c.mtime_ns();
            let loser = if mirror_wins { c } else { m };
            let taken = |rel: &str| {
                self.canonical.join(rel).symlink_metadata().is_ok()
                    || self.mirror.join(rel).symlink_metadata().is_ok()
            };
            let copy = pf::conflict_path(c_rel, "this machine", self.now, taken);
            if !self.put(Side::Canonical, &copy, loser, None)?
                || !self.put(Side::Mirror, &copy, loser, None)?
            {
                return Ok(false);
            }
            self.agree(&copy, &loser.sha256);
            mirror_wins
        };
        let (side, rel, file, over) = if to_canonical {
            (Side::Canonical, c_rel, m, c)
        } else {
            (Side::Mirror, m_rel, c, m)
        };
        let written = self.put(side, rel, file, Some(&over.sha256))?;
        if written {
            self.agree(c_rel, &file.sha256);
        }
        Ok(written)
    }

    /// One file, under each name it has.
    fn names(&mut self, names: &Names<'_>) -> Result<(), FilesError> {
        if names.canonical.len() > 1 || names.mirror.len() > 1 {
            // A side has two names that differ only by letter case (its file system tells them
            // apart): each name is its own file here.
            let all: BTreeSet<&str> = names
                .canonical
                .iter()
                .chain(&names.mirror)
                .map(|(rel, _)| *rel)
                .chain(names.agreed.iter().map(|(rel, _)| *rel))
                .collect();
            for rel in all {
                let c = names.canonical.iter().find(|(r, _)| *r == rel).copied();
                let m = names.mirror.iter().find(|(r, _)| *r == rel).copied();
                let agreed = names.agreed.iter().find(|(r, _)| *r == rel).copied();
                self.one(c, m, agreed)?;
            }
            return Ok(());
        }
        let c = names.canonical.first().copied();
        let m = names.mirror.first().copied();
        // What they last agreed on: under a name a side still has, when there is one.
        let has = |side: Sided<'_>, rel: &str| side.is_some_and(|(r, _)| r == rel);
        let agreed = names
            .agreed
            .iter()
            .find(|(rel, _)| has(c, rel) || has(m, rel))
            .or(names.agreed.first())
            .copied();
        self.one(c, m, agreed)
    }

    /// `names` failed, so the pass changes no other file. It goes on only to note which files are
    /// the same on both sides, and what is unfinished keeps what it last agreed on: else the
    /// next edit of a file that was just copied would look like a change on both sides.
    fn stop(&mut self, names: &Names<'_>) {
        self.until = Until(Some(Instant::now()));
        for (rel, sha256) in &names.agreed {
            let files = &mut self.next.files;
            files
                .entry((*rel).to_owned())
                .or_insert_with(|| (*sha256).to_owned());
        }
    }
}

/// What the passes over the checkouts of one project share.
struct AllCheckouts<'a> {
    seen: &'a Seen,
    now: Millis,
    until: Until,
    /// The project's own folder as it was read: once for all its checkouts, and again after one of
    /// them changed something.
    canonical: Option<Tree>,
}

impl AllCheckouts<'static> {
    fn new(now: Millis, until: Option<Instant>) -> AllCheckouts<'static> {
        AllCheckouts {
            seen: &SEEN,
            now,
            until: Until(until),
            canonical: None,
        }
    }
}

/// Runs a two-way mirror pass between `canonical` and `mirror_dir`, tracking the last agreed
/// SHA-256 per relative path in `state_file`.
///
/// A file is deleted on one side only when the other side's folder is there and no longer has
/// it. A file that is there but can't be mirrored ([`Held::Kept`]) is not a delete, and neither
/// is a side whose whole folder is gone: that side gets the other's files again.
///
/// After `all.until`, and after a file that failed, no other file is changed. The state is saved all
/// the same, and the next pass goes on from there.
fn sync_two_way<'a, 's: 'a>(
    canonical: &'a Path,
    mirror_dir: &'a Path,
    state_file: &Path,
    all: &mut AllCheckouts<'s>,
    along: &'a mut Along<'a>,
) -> Result<MirrorReport, FilesError> {
    let canonical_gone = !canonical.is_dir();
    let side_gone = canonical_gone || !mirror_dir.is_dir();
    std::fs::create_dir_all(platform::long_path(canonical))?;
    std::fs::create_dir_all(platform::long_path(mirror_dir))?;

    let prev_state = if side_gone {
        MirrorState::default()
    } else {
        load_state(state_file)
    };
    let c_files = match all.canonical.take() {
        Some(files) if !canonical_gone => files,
        _ => read_tree(canonical, all.seen, all.now)?,
    };
    let m_files = read_tree(mirror_dir, all.seen, all.now)?;

    // Names that differ only by letter case are one file, as everywhere in a project.
    let mut files: BTreeMap<String, Names<'_>> = BTreeMap::new();
    for (rel, held) in &c_files {
        let names = files.entry(pf::path_key(rel)).or_default();
        names.canonical.push((rel, held));
    }
    for (rel, held) in &m_files {
        let names = files.entry(pf::path_key(rel)).or_default();
        names.mirror.push((rel, held));
    }
    for (rel, sha256) in &prev_state.files {
        let names = files.entry(pf::path_key(rel)).or_default();
        names.agreed.push((rel, sha256));
    }

    let mut pass = TwoWay {
        along,
        canonical,
        mirror: mirror_dir,
        seen: all.seen,
        now: all.now,
        until: all.until,
        next: MirrorState::default(),
        report: MirrorReport::default(),
    };
    let mut ended = Ok(());
    for names in files.values() {
        let done = pass.names(names);
        if done.is_err() {
            pass.stop(names);
            ended = ended.and(done);
        }
    }

    let saved = if pass.next.files != prev_state.files || !state_file.is_file() {
        save_state(state_file, &pass.next)
    } else {
        Ok(())
    };
    ended.and(saved)?;
    let report = pass.report;
    if report == MirrorReport::default() {
        all.canonical = Some(c_files);
    }
    Ok(report)
}

/// [`sync_two_way`] between the folder of `p` and its copy in `checkout`. The caller holds the
/// project's lock.
fn sync_with_checkout(
    store: &mut Store,
    p: &ProjectRow,
    canonical: &Path,
    checkout: &Path,
    all: &mut AllCheckouts<'_>,
) -> Result<MirrorReport, FilesError> {
    let mirror_dir = workspace_project_dir(checkout, &p.folder);
    let state_file = state_file_path(checkout, &p.folder);
    let mut along = |path: &str, was: Option<&str>, files: &[&Read]| {
        let contents: Vec<_> = files
            .iter()
            .map(|f| (f.bytes.len() as i64, Some(f.sha256.as_str())))
            .collect();
        Ok(store.wait_along(&p.id, path, was, &contents)?)
    };
    sync_two_way(canonical, &mirror_dir, &state_file, all, &mut along)
}

/// One-way mirror of a read-only shortcut (`canonical_root/<prefix>` → `mirror_root/<prefix>`).
fn sync_read_only_shortcut(
    canonical_root: &Path,
    prefix: &str,
    mirror_root: &Path,
    all: &AllCheckouts<'_>,
) -> Result<usize, FilesError> {
    let AllCheckouts {
        seen, now, until, ..
    } = *all;
    let trimmed = prefix.trim_matches('/');
    let src_base = if trimmed.is_empty() {
        canonical_root.to_path_buf()
    } else {
        canonical_root.join(trimmed)
    };
    let dst_base = if trimmed.is_empty() {
        mirror_root.to_path_buf()
    } else {
        mirror_root.join(trimmed)
    };
    let mut changed = 0;

    let src_meta = match std::fs::symlink_metadata(platform::long_path(&src_base)) {
        Ok(m) => m,
        Err(_) => return Ok(0),
    };
    if src_meta.is_file() {
        let bytes = std::fs::read(platform::long_path(&src_base))?;
        if bytes.len() <= pf::MAX_FILE_BYTES {
            let need = std::fs::read(platform::long_path(&dst_base))
                .map(|cur| cur != bytes)
                .unwrap_or(true);
            if need {
                until.go_on()?;
                make_writable_if_exists(&dst_base);
                let exec = platform::is_executable(&src_meta).unwrap_or(false);
                write_whole(&platform::long_path(&dst_base), &bytes, exec)?;
                if let Ok(m) = std::fs::metadata(platform::long_path(&dst_base)) {
                    let mut p = m.permissions();
                    p.set_readonly(true);
                    let _ = std::fs::set_permissions(platform::long_path(&dst_base), p);
                }
                changed += 1;
            }
        }
        return Ok(changed);
    }
    if !src_meta.is_dir() {
        return Ok(0);
    }

    std::fs::create_dir_all(platform::long_path(&dst_base))?;
    let src_files = read_tree(&src_base, seen, now)?;
    let dst_files = read_tree(&dst_base, seen, now)?;

    for (rel, sf) in &src_files {
        // A source file that isn't mirrored: its copy stays as it is.
        let Held::File(sf) = sf else { continue };
        let needs_write =
            !matches!(dst_files.get(rel), Some(Held::File(df)) if df.sha256 == sf.sha256);
        if needs_write {
            until.go_on()?;
            // Gone or not to be read by now: the next pass sees what became of it.
            let Now::File(sf) = seen.read(&src_base.join(&sf.disk)) else {
                continue;
            };
            let target = dst_base.join(rel);
            make_writable_if_exists(&target);
            write_whole(&platform::long_path(&target), &sf.bytes, sf.executable)?;
            if let Ok(m) = std::fs::metadata(platform::long_path(&target)) {
                let mut p = m.permissions();
                p.set_readonly(true);
                let _ = std::fs::set_permissions(platform::long_path(&target), p);
            }
            changed += 1;
        }
    }
    for rel in dst_files.keys() {
        if !src_files.contains_key(rel) {
            until.go_on()?;
            let target = dst_base.join(rel);
            make_writable_if_exists(&target);
            let _ = remove_file_and_empty_parents(&dst_base, Path::new(rel));
            changed += 1;
        }
    }
    Ok(changed)
}

fn is_local_named_project(p: &ProjectRow) -> bool {
    !p.folder.is_empty() && !Path::new(&p.folder).is_absolute()
}

/// `root`, or the folder a shortcut names in it.
fn below(root: PathBuf, prefix: &str) -> PathBuf {
    match prefix.trim_matches('/') {
        "" => root,
        prefix => root.join(prefix),
    }
}

/// Where the project files are beside `checkout` when a pass has put them there before: what
/// [`sync_checkout_for_repository`] says, without a copy and without the project's lock. `None`:
/// none are there yet, or they may not be there now ([`may_write`], which can start git), or the
/// project is still looked up ([`named_project`]).
pub fn found_in_checkout(
    store: &mut Store,
    folders: &Folders,
    repository_id: &str,
    checkout: &Path,
    now: Millis,
) -> Option<WorkspaceMirror> {
    let project = named_project(store, folders, repository_id, now).ok()??;
    if !is_local_named_project(&project) || project.read_only {
        return None;
    }
    let project_dir = workspace_project_dir(checkout, &project.folder);
    // A pass writes its state after the files. One that was cut off left the rest for the next.
    if !project_dir.is_dir()
        || !state_file_path(checkout, &project.folder).is_file()
        || !may_write(folders, checkout)
    {
        return None;
    }
    let mut read_only = Vec::new();
    for (source, prefix) in store.scope_of(repository_id).ok()?.shortcuts {
        let Ok(source) = store.project(&source) else {
            continue;
        };
        let copy = below(workspace_project_dir(checkout, &source.folder), &prefix);
        read_only.push(if is_local_named_project(&source) && copy.exists() {
            copy
        } else {
            below(folder_of(folders, &source), &prefix)
        });
    }
    Some(WorkspaceMirror {
        project_dir,
        read_only,
        report: MirrorReport::default(),
    })
}

/// Mirrors a repository's project (and active read-only shortcuts) into `<checkout>/.rondun/files/`.
/// Returns `None` if the checkout is not a git repo, cannot safely hide `/.rondun/` in
/// `.git/info/exclude`, or the project uses an absolute sandbox path.
pub fn sync_checkout_for_repository(
    store: &mut Store,
    folders: &Folders,
    repository_id: &str,
    checkout: &Path,
    now: Millis,
) -> Option<WorkspaceMirror> {
    sync_checkout_within(
        store,
        folders,
        repository_id,
        checkout,
        now,
        LOCK_WAIT,
        None,
    )
}

/// [`sync_checkout_for_repository`] for a caller that can't wait: `None` too when another program
/// holds the project for longer than `wait`, while the project is looked up ([`named_project`]),
/// and when there was more to do than fits before `until`. No file is begun after that; the next
/// pass goes on from there.
pub fn sync_checkout_within(
    store: &mut Store,
    folders: &Folders,
    repository_id: &str,
    checkout: &Path,
    now: Millis,
    wait: Duration,
    until: Option<Instant>,
) -> Option<WorkspaceMirror> {
    let of_repository = |store: &mut Store| {
        let project = named_project(store, folders, repository_id, now).ok()??;
        (is_local_named_project(&project) && !project.read_only).then_some(project)
    };
    let project = of_repository(store)?;
    let (lock, project) = match locked_within(store, folders, &project.id, wait) {
        Ok(locked) => locked,
        // It joined another project while this waited: the repository's files are there now.
        Err(_) if is_gone(store, &project.id).ok()? => {
            let joined = of_repository(store)?;
            locked_within(store, folders, &joined.id, wait).ok()?
        }
        Err(_) => return None,
    };
    let canonical = folder_of(folders, &project);
    let mut all = AllCheckouts::new(now, until);
    let report = {
        let _lock = lock;
        ready_folder(store, &project, &canonical).ok()?;
        if !may_write(folders, checkout) {
            return None;
        }
        sync_with_checkout(store, &project, &canonical, checkout, &mut all).ok()?
    };

    let mut read_only = Vec::new();
    if let Ok(scope) = store.scope_of(repository_id) {
        for (source_id, prefix) in scope.shortcuts {
            let Ok(src) = store.project(&source_id) else {
                continue;
            };
            let src_canonical = folder_of(folders, &src);
            if is_local_named_project(&src) && may_write(folders, checkout) {
                let dst_root = workspace_project_dir(checkout, &src.folder);
                let copied = sync_read_only_shortcut(&src_canonical, &prefix, &dst_root, &all);
                if copied.is_ok() {
                    read_only.push(below(dst_root, &prefix));
                    continue;
                }
            }
            read_only.push(below(src_canonical, &prefix));
        }
    }

    Some(WorkspaceMirror {
        project_dir: workspace_project_dir(checkout, &project.folder),
        read_only,
        report,
    })
}

/// Syncs `project_id` two-way with every linked local git checkout of that project.
pub fn sync_project_mirrors(
    store: &mut Store,
    folders: &Folders,
    project_id: &str,
) -> Result<MirrorReport, FilesError> {
    let p = store.project(project_id)?;
    if !is_local_named_project(&p)
        || p.read_only
        || p.follow != Follow::On
        || p.folder_state != FolderState::Ok
    {
        return Ok(MirrorReport::default());
    }

    // No copy under a name that may not be the one that stays.
    let now = super::sync::now();
    if is_looked_up(store, &p.id, now)? {
        return Ok(MirrorReport::default());
    }
    let checkouts = checkouts_of(store, &p)?;
    if checkouts.is_empty() {
        return Ok(MirrorReport::default());
    }

    let (_lock, p) = locked(store, folders, &p.id)?;
    let canonical = folder_of(folders, &p);
    if ready_folder(store, &p, &canonical).is_err() {
        return Ok(MirrorReport::default());
    }

    let mut total = MirrorReport::default();
    let mut all = AllCheckouts::new(now, None);
    for checkout in checkouts {
        if !may_write(folders, &checkout) {
            continue;
        }
        if let Ok(r) = sync_with_checkout(store, &p, &canonical, &checkout, &mut all) {
            total.canonical_changed += r.canonical_changed;
            total.mirror_changed += r.mirror_changed;
        }
    }
    Ok(total)
}

/// Whether a repository of `project` is still looked up, so nothing names its folder yet.
pub(super) fn is_looked_up(
    store: &mut Store,
    project: &str,
    now: Millis,
) -> Result<bool, FilesError> {
    for repository in store.project_repositories(project)? {
        if store.project_link(&repository, now)? == ProjectLink::LookedUp {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Where copies of `p`'s files are: the checkouts of its repositories, and of those that left it
/// ([`super::left`]). A session that was told the old place may still write there.
pub(super) fn checkouts_of(
    store: &mut Store,
    p: &ProjectRow,
) -> Result<BTreeSet<PathBuf>, FilesError> {
    let mut checkouts: BTreeSet<PathBuf> = BTreeSet::new();
    let mut repositories = store.project_repositories(&p.id)?;
    repositories.extend(store.left_by(&p.id)?);
    for repo_id in repositories {
        let Ok(r) = store.repository(&repo_id, Millis::ZERO) else {
            continue;
        };
        checkouts.extend(checkouts_on_disk(store, &r)?);
    }
    Ok(checkouts)
}

fn checkouts_on_disk(
    store: &mut Store,
    r: &store::RepositoryRow,
) -> Result<Vec<PathBuf>, FilesError> {
    let mut found = store.checkouts(&r.id, Millis::ZERO)?;
    if found.is_empty() {
        let fallback = crate::local_routes::folder_of(&r.root_key);
        if !fallback.is_empty() {
            found.push(fallback);
        }
    }
    Ok(found
        .into_iter()
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .collect())
}

/// The repositories that have the checkout `checkout`: those in `project`, or, when none of these
/// has it, any other.
pub(super) fn repositories_at(
    store: &mut Store,
    checkout: &Path,
    project: Option<&str>,
) -> Result<Vec<String>, FilesError> {
    let own = match project {
        Some(project) => store.project_repositories(project)?,
        None => Vec::new(),
    };
    let mut found = Vec::new();
    for r in store.repositories(Millis::ZERO)? {
        if checkouts_on_disk(store, &r)?.iter().any(|c| c == checkout) {
            found.push(r.id);
        }
    }
    if found.iter().any(|r| own.contains(r)) {
        found.retain(|r| own.contains(r));
    }
    Ok(found)
}

/// Every checkout of this machine's repositories that is there.
fn all_checkouts(store: &mut Store) -> Result<BTreeSet<PathBuf>, FilesError> {
    let mut all = BTreeSet::new();
    for r in store.repositories(Millis::ZERO)? {
        all.extend(checkouts_on_disk(store, &r)?);
    }
    Ok(all)
}

/// The places beside this machine's checkouts where a project with this folder name had its copies
/// and something still is, and where files may be moved.
pub(super) fn places_beside(
    store: &mut Store,
    folders: &Folders,
    project_folder: &str,
) -> Result<Vec<(PathBuf, PathBuf)>, FilesError> {
    let mut found = Vec::new();
    for checkout in all_checkouts(store)? {
        let place = workspace_project_dir(&checkout, project_folder);
        if is_real_dir(&place) && may_write(folders, &checkout) {
            found.push((checkout, place));
        }
    }
    Ok(found)
}

/// The places beside the checkouts of repositories that their team took out of `p`
/// ([`Store::taken_out_of`]), where copies of its files still are: an agent that was told one may
/// still write there. Not where `p` is shown read-only now.
pub(super) fn left_beside(
    store: &mut Store,
    folders: &Folders,
    p: &ProjectRow,
) -> Result<Vec<(PathBuf, PathBuf)>, FilesError> {
    if !is_local_named_project(p) {
        return Ok(Vec::new());
    }
    let mut places = BTreeSet::new();
    for repository in store.taken_out_of(&p.id)? {
        let shows = store.scope_of(&repository)?.shortcuts;
        if !shows.iter().any(|(source, _)| *source == p.id) {
            let r = store.repository(&repository, Millis::ZERO)?;
            places.extend(checkouts_on_disk(store, &r)?);
        }
    }
    if places.is_empty() {
        return Ok(Vec::new());
    }
    let own = checkouts_of(store, p)?;
    let beside = |checkout: PathBuf| {
        let place = workspace_project_dir(&checkout, &p.folder);
        (is_real_dir(&place) && may_write(folders, &checkout)).then_some((checkout, place))
    };
    let places = places.into_iter().filter(|c| !own.contains(c));
    Ok(places.filter_map(beside).collect())
}

/// What the last pass left the same in a project's folder and in its place beside `checkout`: the
/// SHA-256 of each file, by its path.
pub(super) fn agreed(checkout: &Path, project_folder: &str) -> BTreeMap<String, String> {
    load_state(&state_file_path(checkout, project_folder)).files
}

pub(super) fn is_real_dir(path: &Path) -> bool {
    platform::long_path(path)
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir())
}

/// Takes a project's empty place beside `checkout` away, with what rondun noted about it. Returns
/// whether the place is gone: with anything in it, it stays.
pub(super) fn forget_checkout(checkout: &Path, project_folder: &str) -> bool {
    let place = workspace_project_dir(checkout, project_folder);
    if is_real_dir(&place) {
        super::left::remove_empty(&place);
    }
    let _ = std::fs::remove_file(platform::long_path(&state_file_path(
        checkout,
        project_folder,
    )));
    place.symlink_metadata().is_err()
}

/// What to tell an agent that just wrote below `beside`, a folder in `<checkout>/.rondun/files/`,
/// when that isn't its repository's project any more: a running session was told that place
/// before the repository got another project. What it saves there goes along when that project
/// became part of this one; else it stays on this computer at best.
pub fn moved_from(
    store: &mut Store,
    folders: &Folders,
    repository: &str,
    checkout: &Path,
    beside: &str,
) -> Option<String> {
    let own = store.project_of(repository).ok()??;
    let shows = store.scope_of(repository).ok()?.shortcuts;
    let is_source = shows
        .iter()
        .any(|(id, _)| store.project(id).is_ok_and(|p| p.folder == beside));
    if own.folder == beside || !is_local_named_project(&own) || is_source {
        return None;
    }
    let place = if may_write(folders, checkout) {
        workspace_project_dir(checkout, &own.folder)
    } else {
        folder_of(folders, &own)
    };
    let old = workspace_project_dir(checkout, beside);
    let goes_along = store
        .joined_folders(&own.id)
        .is_ok_and(|all| all.iter().any(|f| f == beside));
    Some(rules::project::moved_line(
        &old.to_string_lossy(),
        &place.to_string_lossy(),
        goes_along,
    ))
}

/// Whether a file is in the folder of `p` or in its copies beside the checkouts. The caller holds
/// the project's lock.
pub(super) fn has_files(
    store: &mut Store,
    folders: &Folders,
    p: &ProjectRow,
) -> Result<bool, FilesError> {
    let mut places = vec![folder_of(folders, p)];
    if is_local_named_project(p) {
        for checkout in checkouts_of(store, p)? {
            places.push(workspace_project_dir(&checkout, &p.folder));
        }
    }
    for place in places {
        if has_files_in(&place)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a file is in `place`, a folder of a project or a copy of one. The caller holds the
/// lock under which files are deleted there.
pub(super) fn has_files_in(place: &Path) -> Result<bool, FilesError> {
    known::put_back(&platform::long_path(place))?;
    match scan::walk(place, &pf::ignored) {
        Ok(walked) => Ok(!walked.files.is_empty()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Folders with files that belong to none of this machine's projects any more, beside its checkouts
/// and where a project's folder was: nobody syncs them. For `rondun files status`.
pub fn without_project(store: &mut Store, folders: &Folders) -> Result<Vec<PathBuf>, FilesError> {
    let projects = store.projects()?;
    // In a sandbox a project's folder is the one in the checkout.
    let is_ones = |name: &str, place: &Path| {
        projects
            .iter()
            .any(|p| p.folder == name || folder_of(folders, p) == place)
    };
    let has_files = |place: &Path| {
        is_real_dir(place)
            && scan::walk(place, &pf::ignored).is_ok_and(|walked| !walked.files.is_empty())
    };
    let mut found = BTreeSet::new();
    for gone in store.gone_folders()? {
        let place = folders.projects().join(gone.name);
        if Marker::read(&place).is_none() && has_files(&place) {
            found.insert(place);
        }
    }
    for checkout in all_checkouts(store)? {
        let Ok(entries) = std::fs::read_dir(cloud::files_dir(&checkout)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let place = entry.path();
            if name != STATE_DIR && !is_ones(&name, &place) && has_files(&place) {
                found.insert(place);
            }
        }
    }
    Ok(found.into_iter().collect())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use rules::project_file::HeldBack;
    use std::process::Command;
    use std::time::SystemTime;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// The team has `p`, a project of this machine, again: what is in it waits for a person's yes.
    pub(in crate::files) fn back_in_team(store: &mut Store, p: &ProjectRow) {
        let view = serde_json::from_value(serde_json::json!({
            "id": p.id, "team": "team-1", "name": p.name, "state": "active", "seq": 1,
            "live_files": 0, "stored_bytes": 0, "max_files": 100, "max_bytes": 1000,
            "repositories": [], "created_at": 0, "actions": [],
        }))
        .unwrap();
        assert!(store.back_in_team(&view).unwrap());
    }

    /// What a scan does with `path` in the folder of `p`: whether it is held back now, and why.
    pub(in crate::files) fn scan_one(
        store: &mut Store,
        folders: &Folders,
        p: &ProjectRow,
        path: &str,
    ) -> Option<HeldBack> {
        let at = folder_of(folders, p).join(path);
        let sha256 = super::super::sync::disk_sha(&at).unwrap();
        let was = store.file_at(&p.id, path).unwrap();
        let change = store::DiskChange {
            project: p.id.clone(),
            path: path.into(),
            new_id: store::new_id(),
            content: sha256.map(|sha256| store::DiskStat {
                sha256: Some(sha256),
                size: at.metadata().unwrap().len() as i64,
                mtime_ns: 1,
                executable: false,
            }),
            seen: was.and_then(|f| f.disk_sha256),
            made_by: rules::project_file::VersionSource::Folder,
            session: None,
        };
        store.record_change(&change, Millis(2_000)).unwrap().held
    }

    pub(in crate::files) fn setup(name: &str) -> (PathBuf, Folders, Store, PathBuf, String) {
        let root = std::env::temp_dir().join(format!(
            "rondun-mirror-{name}-{}-{}",
            std::process::id(),
            store::new_id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let home = root.join("home");
        let sync_home = root.join("rondun-home");
        let repo = root.join("repo");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "# repo\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);

        let folders = Folders::resolve(
            platform::Os::current(),
            &platform::Vars {
                home: Some(home),
                rondun_home: Some(sync_home),
                user_id: Some("test".into()),
                ..Default::default()
            },
        )
        .unwrap();
        folders.create().unwrap();
        let mut store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let repo_row = store
            .ensure_repository(
                &store::RepositorySpec {
                    root_key: format!("path:{}", repo.display()),
                    name: "demo".into(),
                },
                Millis(1_000),
            )
            .unwrap();
        (root, folders, store, repo, repo_row.id)
    }

    /// [`super::sync_two_way`] with no project around the two folders, so nothing waits in it.
    fn sync_two_way(
        canonical: &Path,
        mirror: &Path,
        state: &Path,
        until: Option<Instant>,
    ) -> Result<MirrorReport, FilesError> {
        let mut all = AllCheckouts {
            seen: &Seen::default(),
            now: crate::daemon::system_now(),
            until: Until(until),
            canonical: None,
        };
        super::sync_two_way(canonical, mirror, state, &mut all, &mut |_, _, _| Ok(()))
    }

    /// Two folders for `sync_two_way`, without a project around them.
    struct Sides {
        root: PathBuf,
        canonical: PathBuf,
        mirror: PathBuf,
        state: PathBuf,
        seen: Seen,
    }

    impl Sides {
        fn new() -> Sides {
            let root = std::env::temp_dir().join(format!("rondun-sides-{}", store::new_id()));
            let [canonical, mirror] = ["canonical", "mirror"].map(|d| root.join(d));
            std::fs::create_dir_all(&canonical).unwrap();
            std::fs::create_dir_all(&mirror).unwrap();
            Sides {
                state: root.join("state.json"),
                root,
                canonical,
                mirror,
                seen: Seen::default(),
            }
        }

        /// One text in `plan.md` on both sides, an hour old, which the next pass knows.
        fn with_a_plan(as_on_windows: bool, text: &str) -> Sides {
            let mut s = Sides::new();
            s.seen.as_on_windows = as_on_windows;
            std::fs::write(s.canonical.join("plan.md"), text).unwrap();
            s.pass_at(later());
            for (dir, _) in s.both_ways() {
                let file = dir.join("plan.md");
                set_date(&file, date_of(&file) - Duration::from_secs(3_600));
            }
            s.pass_at(later());
            assert_eq!(s.all(), [plans(&[text]), plans(&[text])]);
            s
        }

        /// The two sides, as `edited` and the other one.
        fn both_ways(&self) -> [(&Path, &Path); 2] {
            [
                (&self.canonical, &self.mirror),
                (&self.mirror, &self.canonical),
            ]
        }

        fn all_checkouts(&self, now: Millis) -> AllCheckouts<'_> {
            AllCheckouts {
                seen: &self.seen,
                now,
                until: Until(None),
                canonical: None,
            }
        }

        /// For a pass over a second checkout, long after the project's folder was read.
        fn with_the_folder_read(&self) -> AllCheckouts<'_> {
            let mut all = self.all_checkouts(later());
            all.canonical = Some(read_tree(&self.canonical, &self.seen, all.now).unwrap());
            all
        }

        /// A pass at `now`. `meanwhile` runs after the pass has decided to change the project's
        /// folder, and before it does.
        fn pass_while(&self, mut all: AllCheckouts<'_>, meanwhile: &dyn Fn()) -> MirrorReport {
            let mut along = |_: &str, _: Option<&str>, _: &[&Read]| {
                meanwhile();
                Ok(())
            };
            super::sync_two_way(
                &self.canonical,
                &self.mirror,
                &self.state,
                &mut all,
                &mut along,
            )
            .unwrap()
        }

        fn pass_at(&self, now: Millis) -> MirrorReport {
            self.pass_while(self.all_checkouts(now), &|| ())
        }

        /// How many files a pass at `now` reads.
        fn read_at(&self, now: Millis) -> u64 {
            let before = self.seen.files_read();
            self.pass_at(now);
            self.seen.files_read() - before
        }

        /// The texts on both sides, which are the same there: under whatever name.
        fn texts(&self) -> Vec<String> {
            let [canonical, mirror] = self.all();
            assert_eq!(canonical, mirror);
            let mut texts: Vec<_> = canonical.into_iter().map(|(_, text)| text).collect();
            texts.sort();
            texts
        }

        fn pass(&self, until: Option<Instant>) -> Result<MirrorReport, FilesError> {
            sync_two_way(&self.canonical, &self.mirror, &self.state, until)
        }

        /// Everything in both folders, hidden files too: the name and the text.
        fn all(&self) -> [Vec<(String, String)>; 2] {
            [&self.canonical, &self.mirror].map(|dir| {
                let files = std::fs::read_dir(dir).unwrap().flatten();
                let mut all: Vec<_> = files
                    .map(|e| {
                        let text = std::fs::read_to_string(e.path()).unwrap();
                        (e.file_name().to_string_lossy().into_owned(), text)
                    })
                    .collect();
                all.sort();
                all
            })
        }
    }

    impl Drop for Sides {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// `plan.md` with each of these texts, as [`Sides::all`] gives it.
    fn plans(texts: &[&str]) -> Vec<(String, String)> {
        let one = |text: &&str| ("plan.md".to_owned(), (*text).to_owned());
        texts.iter().map(one).collect()
    }

    /// A pass that comes a while after everything here was written.
    fn later() -> Millis {
        crate::daemon::system_now() + Millis(10_000)
    }

    fn date_of(file: &Path) -> SystemTime {
        file.metadata().unwrap().modified().unwrap()
    }

    fn changed_at(file: &Path) -> Option<i64> {
        platform::changed_at_ns(&file.metadata().unwrap())
    }

    fn set_date(file: &Path, date: SystemTime) {
        let file = std::fs::File::options().write(true).open(file).unwrap();
        file.set_modified(date).unwrap();
    }

    /// Saves a file with the date it had, in another moment than its last change: some disks give
    /// that time in whole seconds. On one that doesn't have it, this ends all the same.
    fn with_its_date(file: &Path, save: impl Fn(&Path)) {
        let (date, was) = (date_of(file), changed_at(file));
        for _ in 0..if was.is_some() { 300 } else { 1 } {
            save(file);
            set_date(file, date);
            if changed_at(file) != was {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Saves `text` in place and puts the date of the file back.
    fn save_with_its_date(file: &Path, text: &str) {
        with_its_date(file, |file| std::fs::write(file, text).unwrap());
    }

    /// Saves `text` as a new file that takes the place of the old one, with the date of that one.
    fn replace_with_its_date(file: &Path, text: &str) {
        with_its_date(file, |file| {
            let new = file.with_extension("tmp");
            std::fs::write(&new, text).unwrap();
            std::fs::rename(&new, file).unwrap();
        });
    }

    fn a_day_old(file: &Path, text: &str) {
        std::fs::write(file, text).unwrap();
        set_date(file, date_of(file) - Duration::from_secs(86_400));
    }

    /// The core goes over every copy of a project's files every few seconds. With nothing new, it
    /// reads none of them.
    #[test]
    fn a_pass_with_nothing_new_reads_no_file() {
        let s = Sides::new();
        for name in ["a.md", "b.md", "c.md"] {
            std::fs::write(s.canonical.join(name), name).unwrap();
        }
        s.pass_at(later());
        // What a pass has copied is read once more, on both sides.
        assert_eq!(s.read_at(later()), 2 * 3);
        for _ in 0..3 {
            assert_eq!(s.read_at(later()), 0);
        }
        // One edit: the file as the pass finds it, both sides before anything is decided, and the
        // one to write over right before that, and after it where two files can swap their names.
        std::fs::write(s.mirror.join("b.md"), "B").unwrap();
        let read = s.read_at(later());
        assert!([1 + 2 + 1, 1 + 2 + 2].contains(&read), "{read}");
        assert_eq!(s.read_at(later()), 2);
        assert_eq!(s.read_at(later()), 0);
        assert_eq!(s.texts(), ["B", "a.md", "c.md"]);
    }

    /// The files of the project itself are read once for all its checkouts, also while they are
    /// too new for the next pass to know them.
    #[test]
    fn the_projects_own_folder_is_read_once_for_all_checkouts() {
        let s = Sides::new();
        let mirrors = ["1", "2", "3"].map(|m| (s.root.join(m), s.root.join(format!("{m}.json"))));
        for name in ["a.md", "b.md"] {
            std::fs::write(s.canonical.join(name), name).unwrap();
        }
        let pass = || {
            let mut all = s.all_checkouts(crate::daemon::system_now());
            let before = s.seen.files_read();
            for (mirror, state) in &mirrors {
                let mut along = |_: &str, _: Option<&str>, _: &[&Read]| Ok(());
                super::sync_two_way(&s.canonical, mirror, state, &mut all, &mut along).unwrap();
            }
            s.seen.files_read() - before
        };
        pass();
        assert_eq!(pass(), 2 + 3 * 2);
    }

    /// Two checkouts of one project. What is new in the first is in the second after the same
    /// pass. When both change a file in the same second, nobody's text goes.
    #[test]
    fn two_checkouts_changed_in_the_same_second_keep_both_texts() {
        for as_on_windows in [false, true] {
            let mut s = Sides::with_a_plan(as_on_windows, "one");
            let second = (s.root.join("second"), s.root.join("second.json"));
            std::fs::create_dir_all(&second.0).unwrap();
            s.seen.as_on_windows = as_on_windows;
            let pass = || {
                let mut all = s.all_checkouts(later());
                for (mirror, state) in [(&s.mirror, &s.state), (&second.0, &second.1)] {
                    let mut along = |_: &str, _: Option<&str>, _: &[&Read]| Ok(());
                    super::sync_two_way(&s.canonical, mirror, state, &mut all, &mut along).unwrap();
                }
            };
            pass();
            pass();
            std::fs::write(s.mirror.join("new.md"), "new").unwrap();
            pass();
            assert_eq!(
                std::fs::read_to_string(second.0.join("new.md")).unwrap(),
                "new"
            );
            let date = date_of(&s.canonical.join("plan.md")) + Duration::from_secs(5);
            for (dir, text) in [(&s.mirror, "two"), (&second.0, "six")] {
                std::fs::write(dir.join("plan.md"), text).unwrap();
                set_date(&dir.join("plan.md"), date);
            }
            pass();
            pass();
            assert_eq!(s.texts(), ["new", "six", "two"]);
            assert_eq!(names(&second.0), names(&s.canonical));
        }
    }

    /// Every way to save a file that keeps its size, on either side. The next pass brings it to
    /// the other one.
    #[test]
    fn a_save_of_the_same_size_is_found() {
        type Save = fn(&Path, &str);
        let in_place: Save = |file, text| std::fs::write(file, text).unwrap();
        let by_rename: Save = |file, text| {
            std::fs::write(file.with_extension("tmp"), text).unwrap();
            std::fs::rename(file.with_extension("tmp"), file).unwrap();
        };
        // The last two keep the date. Without a number and the time of the last change they are
        // found an hour later.
        let saves: [(&str, Save, bool); 5] = [
            ("in place", in_place, true),
            ("by rename", by_rename, true),
            ("from an old backup", a_day_old, true),
            ("in place with its date", save_with_its_date, false),
            ("by rename with its date", replace_with_its_date, false),
        ];
        for (how, save, everywhere) in saves {
            for (as_on_windows, side) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
                let s = Sides::with_a_plan(as_on_windows, "one");
                let edited = s.both_ways()[side].0.join("plan.md");
                let was = changed_at(&edited);
                save(&edited, "two");
                if !everywhere && (as_on_windows || changed_at(&edited) == was) {
                    continue;
                }
                s.pass_at(later());
                assert_eq!(s.all(), [plans(&["two"]), plans(&["two"])], "{how}, {side}");
            }
        }
    }

    /// A pass that comes in the middle of a save takes the half for an edit, or the file for a
    /// deleted one. The whole text comes after it, and no conflict copy is made.
    #[test]
    fn a_save_that_a_pass_sees_half_way_arrives_whole() {
        for as_on_windows in [false, true] {
            for side in [0, 1] {
                let s = Sides::with_a_plan(as_on_windows, "one");
                let file = s.both_ways()[side].0.join("plan.md");
                // In place: emptied, begun, whole.
                for text in ["", "tw", "two"] {
                    std::fs::write(&file, text).unwrap();
                    s.pass_at(later());
                }
                assert_eq!(s.all(), [plans(&["two"]), plans(&["two"])]);
                // By rename: the old file goes aside first.
                std::fs::rename(&file, file.with_extension("md~")).unwrap();
                s.pass_at(later());
                std::fs::write(&file, "six").unwrap();
                std::fs::remove_file(file.with_extension("md~")).unwrap();
                s.pass_at(later());
                assert_eq!(s.all(), [plans(&["six"]), plans(&["six"])]);
            }
        }
    }

    /// On a disk that has dates of whole seconds, a second edit in the same second keeps the date
    /// of the first. On one with two seconds (FAT) it does for two.
    #[test]
    fn an_edit_in_the_same_second_as_the_one_before_is_found() {
        for (first, second) in [(500, 1_000), (100, 1_900)] {
            for side in [0, 1] {
                let s = Sides::with_a_plan(true, "one");
                let file = s.both_ways()[side].0.join("plan.md");
                let date = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
                let at = |ms: i64| Millis(1_800_000_000_000 + ms);
                for (text, now) in [("two", first), ("six", second)] {
                    std::fs::write(&file, text).unwrap();
                    set_date(&file, date);
                    s.pass_at(at(now));
                    assert_eq!(s.all(), [plans(&[text]), plans(&[text])], "{now} ms");
                    // One that finds nothing new, and reads the file again all the same.
                    s.pass_at(at(now));
                }
            }
        }
    }

    /// The time of the last change has whole seconds there too: an edit whose date was put back is
    /// new for a while, however old its date is.
    #[test]
    fn a_file_with_an_old_date_that_just_changed_is_read_again() {
        let s = Sides::with_a_plan(false, "one");
        let file = s.canonical.join("plan.md");
        a_day_old(&file, "two");
        let date = date_of(&file).duration_since(SystemTime::UNIX_EPOCH);
        if changed_at(&file).is_none_or(|at| at == date.unwrap().as_nanos() as i64) {
            // Not on a disk without that time.
            return;
        }
        let now = crate::daemon::system_now();
        s.pass_at(now);
        s.pass_at(now);
        assert_eq!(s.read_at(now), 2);
        s.pass_at(later());
        assert_eq!(s.read_at(later()), 0);
    }

    /// An edit that keeps everything Windows says of a file isn't seen at once. It is never written
    /// over for that, and its file is never removed: also when the other side changed.
    #[test]
    fn an_edit_that_no_date_tells_is_never_lost() {
        for (hidden, other) in [(0, 1), (1, 0)] {
            for others in [Some("six"), None] {
                let s = Sides::with_a_plan(true, "one");
                let sides = [&s.canonical, &s.mirror].map(|dir| dir.join("plan.md"));
                save_with_its_date(&sides[hidden], "two");
                match others {
                    Some(text) => std::fs::write(&sides[other], text).unwrap(),
                    None => std::fs::remove_file(&sides[other]).unwrap(),
                }
                s.pass_at(later());
                s.pass_at(later());
                let want: &[&str] = if others.is_some() {
                    &["six", "two"]
                } else {
                    &["two"]
                };
                assert_eq!(s.texts(), want, "{hidden}");
            }
        }
    }

    /// The same edit with nothing on the other side: an hour after the file was last read it is
    /// read again. After the clock was set back, nobody knows how long ago that was.
    #[test]
    fn every_file_is_read_again_after_an_hour_and_when_the_clock_was_set_back() {
        let read_at = later();
        for (then, found) in [
            (Millis::minutes(59), false),
            (Millis::HOUR, true),
            (Millis(-1), true),
            (Millis::days(-1), true),
        ] {
            for side in [0, 1] {
                let s = Sides::with_a_plan(true, "one");
                s.seen.forget(&s.canonical, Path::new("plan.md"));
                s.seen.forget(&s.mirror, Path::new("plan.md"));
                s.pass_at(read_at + Millis(5_000));
                save_with_its_date(&s.both_ways()[side].0.join("plan.md"), "two");
                s.pass_at(read_at + Millis(5_000) + then);
                let text = if found { "two" } else { "one" };
                let other = s.both_ways()[side].1.join("plan.md");
                assert_eq!(std::fs::read_to_string(other).unwrap(), text, "{then:?}");
            }
        }
    }

    /// The clock is set back to before the file was read, and then the file gets the very date it
    /// had. What was known of it is older than that edit.
    #[test]
    fn an_edit_after_the_clock_was_set_back_is_found() {
        let s = Sides::with_a_plan(true, "one");
        let file = s.canonical.join("plan.md");
        let date = date_of(&file).duration_since(SystemTime::UNIX_EPOCH);
        let edited = Millis(date.unwrap().as_millis() as i64);
        // Two passes with the clock set back, the second one after the edit.
        s.pass_at(edited - Millis(5_000));
        save_with_its_date(&file, "two");
        s.pass_at(edited + Millis(1));
        assert_eq!(s.all(), [plans(&["two"]), plans(&["two"])]);
    }

    /// Somebody saves a file after the pass has decided to write there, and before it does: their
    /// text stays, and the next pass finds two that changed.
    #[test]
    fn a_text_saved_while_a_pass_writes_is_not_written_over() {
        // What the project's folder and the copy have before the pass; `None`: no such file.
        for (canonical, mirror) in [
            (Some("one"), "two"), // edited in the copy
            (Some("old"), "two"), // edited on both sides, last in the copy
            (None, "two"),        // new in the copy
        ] {
            let s = Sides::with_a_plan(false, "one");
            let (file, copy) = (s.canonical.join("plan.md"), s.mirror.join("plan.md"));
            match canonical {
                Some("one") => {}
                Some(text) => a_day_old(&file, text),
                None => std::fs::remove_file(&file).unwrap(),
            }
            std::fs::write(&copy, mirror).unwrap();
            s.pass_while(s.all_checkouts(later()), &|| {
                std::fs::write(&file, "a person's").unwrap();
            });
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "a person's");
            s.pass_at(later());
            let texts = s.texts();
            assert!(texts.contains(&"a person's".to_owned()), "{texts:?}");
            assert!(texts.contains(&"two".to_owned()), "{texts:?}");
        }
    }

    /// A program writes a log in place, line by line, while passes come and go. No line is missing
    /// in the end, and there is one file.
    #[test]
    fn a_file_that_grows_while_it_is_read_arrives_whole() {
        use std::io::Write;
        for side in [0, 1] {
            let s = Sides::with_a_plan(false, "one\n");
            let file = s.both_ways()[side].0.join("plan.md");
            let mut whole = String::from("one\n");
            whole.extend((0..2_000).map(|n| format!("line {n}\n")));
            let lines: Vec<String> = whole.lines().skip(1).map(|l| format!("{l}\n")).collect();
            std::thread::scope(|scope| {
                let writer = scope.spawn(move || {
                    let mut log = std::fs::File::options().append(true).open(file).unwrap();
                    for (n, line) in lines.iter().enumerate() {
                        log.write_all(line.as_bytes()).unwrap();
                        if n % 50 == 0 {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                });
                while !writer.is_finished() {
                    s.pass_at(crate::daemon::system_now());
                }
            });
            s.pass_at(later());
            assert_eq!(s.all(), [plans(&[&whole]), plans(&[&whole])]);
        }
    }

    /// Between the time a pass read the project's folder and the time it comes to a file, the
    /// file came back, or the folder went away whole. Neither is a file that was deleted.
    #[test]
    fn what_changed_since_the_folder_was_read_is_not_taken_for_deleted() {
        let s = Sides::with_a_plan(false, "one");
        let file = s.canonical.join("plan.md");
        std::fs::remove_file(&file).unwrap();
        let all = s.with_the_folder_read();
        std::fs::write(&file, "two").unwrap();
        s.pass_while(all, &|| ());
        assert_eq!(s.all(), [plans(&["two"]), plans(&["two"])]);
        // The folder is gone, and the copy was edited or not.
        for text in ["two", "six"] {
            std::fs::write(s.mirror.join("plan.md"), text).unwrap();
            let all = s.with_the_folder_read();
            std::fs::remove_dir_all(&s.canonical).unwrap();
            s.pass_while(all, &|| ());
            s.pass_at(later());
            assert_eq!(s.all(), [plans(&[text]), plans(&[text])]);
        }
        // An edit that is gone again by then: the text from before it stays.
        std::fs::write(&file, "two").unwrap();
        let all = s.with_the_folder_read();
        std::fs::remove_file(&file).unwrap();
        s.pass_while(all, &|| ());
        assert_eq!(
            std::fs::read_to_string(s.mirror.join("plan.md")).unwrap(),
            "six"
        );
    }

    /// Two names that differ by letter case are two files on some disks. One of them came after
    /// the folder was read: the other isn't renamed over it.
    #[test]
    fn a_new_letter_case_is_not_renamed_over_another_file() {
        let s = Sides::new();
        std::fs::write(s.canonical.join("Plan.md"), "one").unwrap();
        s.pass_at(later());
        std::fs::rename(s.mirror.join("Plan.md"), s.mirror.join("plan.md")).unwrap();
        let all = s.with_the_folder_read();
        std::fs::write(s.canonical.join("plan.md"), "two").unwrap();
        let two = names(&s.canonical).len() == 2;
        s.pass_while(all, &|| ());
        s.pass_at(later());
        let texts = s.all()[0]
            .iter()
            .map(|(_, t)| t.clone())
            .collect::<Vec<_>>();
        let want: &[&str] = if two { &["one", "two"] } else { &["two"] };
        assert_eq!(texts, want);
    }

    /// Once its time is over, a pass begins no file, and leaves nothing half done.
    #[test]
    fn a_pass_whose_time_is_over_changes_nothing() {
        let s = Sides::new();
        for name in ["both.md", "gone.md"] {
            std::fs::write(s.canonical.join(name), "one").unwrap();
        }
        s.pass(None).unwrap();
        std::fs::write(s.canonical.join("new.md"), "new").unwrap();
        std::fs::write(s.mirror.join("both.md"), "two").unwrap();
        std::fs::remove_file(s.mirror.join("gone.md")).unwrap();
        let before = s.all();
        assert!(s.pass(Some(Instant::now())).is_err());
        assert_eq!(s.all(), before);
        // The next one does all of it: the edit, the new file and the delete.
        s.pass(None).unwrap();
        let after = [("both.md", "two"), ("new.md", "new")];
        let after = after.map(|(n, t)| (n.to_owned(), t.to_owned())).to_vec();
        assert_eq!(s.all(), [after.clone(), after]);
    }

    /// A pass that is cut off after some files knows what it copied: an edit of such a file is a
    /// change on one side, so it arrives, and no conflict copy is made.
    #[test]
    fn an_edit_after_a_pass_that_was_cut_off_makes_no_conflict_copy() {
        let s = Sides::new();
        std::fs::write(s.canonical.join("old.md"), "old").unwrap();
        s.pass(None).unwrap();
        for name in ["a.md", "b.md", "old.md"] {
            std::fs::write(s.canonical.join(name), "from here").unwrap();
        }
        // `b.md` can't be written, so the pass ends after `a.md`: a folder has its name.
        std::fs::create_dir_all(s.mirror.join("b.md/x")).unwrap();
        assert!(s.pass(None).is_err());
        assert_eq!(
            std::fs::read_to_string(s.mirror.join("a.md")).unwrap(),
            "from here"
        );
        assert_eq!(
            std::fs::read_to_string(s.mirror.join("old.md")).unwrap(),
            "old",
            "not reached"
        );
        std::fs::remove_dir_all(s.mirror.join("b.md")).unwrap();
        std::fs::write(s.mirror.join("a.md"), "the agent's").unwrap();
        s.pass(None).unwrap();
        let after = [
            ("a.md", "the agent's"),
            ("b.md", "from here"),
            ("old.md", "from here"),
        ];
        let after = after.map(|(n, t)| (n.to_owned(), t.to_owned())).to_vec();
        assert_eq!(s.all(), [after.clone(), after]);
    }

    #[test]
    fn two_way_mirror_syncs_both_directions_and_keeps_git_clean() {
        let (root, folders, mut store, repo, repo_id) = setup("two-way");
        // 1. Initial sync sets up .git/info/exclude and .rondun/files/demo/.
        let wm = sync_checkout_for_repository(&mut store, &folders, &repo_id, &repo, Millis(2_000))
            .expect("git checkout gets a workspace mirror");
        assert_eq!(wm.project_dir, repo.join(".rondun/files/demo"));
        assert!(!repo.join(".gitignore").exists());
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");

        let proj = store.project_of(&repo_id).unwrap().unwrap();
        let canonical = folder_of(&folders, &proj);

        // 2. Agent writes a plan inside <repo>/.rondun/files/demo/personal/plans/gtm.md.
        let plan_in_repo = wm.project_dir.join("personal/plans/gtm.md");
        std::fs::create_dir_all(plan_in_repo.parent().unwrap()).unwrap();
        std::fs::write(&plan_in_repo, "# GTM Plan\n\n- [ ] Ship v1\n").unwrap();
        // Still completely invisible to git!
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");

        // 3. Mirror sync copies the agent's plan into canonical ~/rondun/projects/demo/.
        let r1 = sync_project_mirrors(&mut store, &folders, &proj.id).unwrap();
        assert_eq!(r1.canonical_changed, 1);
        assert_eq!(
            std::fs::read_to_string(canonical.join("personal/plans/gtm.md")).unwrap(),
            "# GTM Plan\n\n- [ ] Ship v1\n"
        );

        // 4. Desktop/team creates a doc in canonical → mirrors back to <repo>/.rondun/files/demo/.
        let doc_in_canonical = canonical.join("architecture.md");
        std::fs::write(&doc_in_canonical, "# Architecture\n").unwrap();
        let r2 = sync_project_mirrors(&mut store, &folders, &proj.id).unwrap();
        assert_eq!(r2.mirror_changed, 1);
        assert_eq!(
            std::fs::read_to_string(wm.project_dir.join("architecture.md")).unwrap(),
            "# Architecture\n"
        );

        // 5. Removing a file from canonical removes it from mirror.
        std::fs::remove_file(&doc_in_canonical).unwrap();
        let r3 = sync_project_mirrors(&mut store, &folders, &proj.id).unwrap();
        assert_eq!(r3.mirror_changed, 1);
        assert!(!wm.project_dir.join("architecture.md").exists());

        // 6. Wiping `.rondun/` completely re-populates from canonical instead of deleting canonical!
        std::fs::remove_dir_all(repo.join(".rondun")).unwrap();
        let r4 = sync_project_mirrors(&mut store, &folders, &proj.id).unwrap();
        assert_eq!(r4.canonical_changed, 0);
        assert_eq!(r4.mirror_changed, 1);
        assert!(canonical.join("personal/plans/gtm.md").is_file());
        assert_eq!(
            std::fs::read_to_string(plan_in_repo).unwrap(),
            "# GTM Plan\n\n- [ ] Ship v1\n"
        );
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file that waits for a person's yes is deleted in the project's folder, and a scan saw
    /// that. Its copy beside the checkout was edited, so the copy stays, and comes back into the
    /// folder. What is in it waits.
    #[test]
    fn the_edited_copy_of_a_deleted_file_waits_as_the_file_did() {
        let (root, folders, mut store, repo, repo_id) = setup("waits");
        let sync = |store: &mut Store| {
            sync_checkout_for_repository(store, &folders, &repo_id, &repo, Millis(2_000)).unwrap()
        };
        let beside = sync(&mut store).project_dir;
        let p = store.project_of(&repo_id).unwrap().unwrap();
        let canonical = folder_of(&folders, &p);
        let scan = |store: &mut Store, path: &str| scan_one(store, &folders, &p, path);
        std::fs::write(canonical.join("a.md"), "waits").unwrap();
        scan(&mut store, "a.md");
        sync(&mut store);
        back_in_team(&mut store, &p);

        std::fs::remove_file(canonical.join("a.md")).unwrap();
        assert_eq!(scan(&mut store, "a.md"), None);
        std::fs::write(beside.join("a.md"), "edited").unwrap();
        std::fs::write(beside.join("new.md"), "new").unwrap();
        sync(&mut store);
        assert_eq!(names(&canonical), ["a.md", "new.md"]);
        assert_eq!(scan(&mut store, "a.md"), Some(HeldBack::NotShared));
        assert_eq!(scan(&mut store, "new.md"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Two plain folders and a state file, for `sync_two_way` alone.
    fn two_folders(name: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "rondun-mirror-{name}-{}-{}",
            std::process::id(),
            store::new_id()
        ));
        let (canonical, mirror) = (root.join("canonical"), root.join("mirror"));
        std::fs::create_dir_all(&canonical).unwrap();
        std::fs::create_dir_all(&mirror).unwrap();
        let state = root.join("state.json");
        (root, canonical, mirror, state)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut all: Vec<String> = scan::walk(dir, &pf::ignored)
            .unwrap()
            .files
            .into_iter()
            .map(|f| f.path)
            .collect();
        all.sort();
        all
    }

    /// A file that is there but can't be mirrored (too large now, or a name the rules refuse)
    /// was read as absent, so the other side's copy was deleted as if the file had been.
    #[test]
    fn a_file_that_grew_too_large_is_not_read_as_deleted() {
        let (root, canonical, mirror, state) = two_folders("too-large");
        std::fs::write(canonical.join("log.md"), "small\n").unwrap();
        std::fs::write(mirror.join("notes.md"), "notes\n").unwrap();
        sync_two_way(&canonical, &mirror, &state, None).unwrap();
        assert_eq!(names(&mirror), ["log.md", "notes.md"]);

        // The agent's copy grows past the limit; the canonical copy of the other file does too.
        let big = vec![b'a'; pf::MAX_FILE_BYTES + 1];
        std::fs::write(mirror.join("log.md"), &big).unwrap();
        std::fs::write(canonical.join("notes.md"), &big).unwrap();
        let r = sync_two_way(&canonical, &mirror, &state, None).unwrap();
        assert_eq!(r, MirrorReport::default());
        assert_eq!(
            std::fs::read_to_string(canonical.join("log.md")).unwrap(),
            "small\n"
        );
        assert_eq!(
            std::fs::read_to_string(mirror.join("notes.md")).unwrap(),
            "notes\n"
        );
        assert_eq!(
            std::fs::read(mirror.join("log.md")).unwrap().len(),
            big.len()
        );

        // Small again: it is an edit, and goes across.
        std::fs::write(mirror.join("log.md"), "small again\n").unwrap();
        sync_two_way(&canonical, &mirror, &state, None).unwrap();
        assert_eq!(
            std::fs::read_to_string(canonical.join("log.md")).unwrap(),
            "small again\n"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A side whose whole folder is gone gets the other side's files again; it is not every
    /// file deleted one by one.
    #[test]
    fn a_folder_removed_whole_is_filled_again_and_deletes_nothing() {
        let (root, canonical, mirror, state) = two_folders("gone");
        std::fs::write(canonical.join("a.md"), "a\n").unwrap();
        std::fs::create_dir_all(canonical.join("plans")).unwrap();
        std::fs::write(canonical.join("plans/b.md"), "b\n").unwrap();
        sync_two_way(&canonical, &mirror, &state, None).unwrap();
        std::fs::remove_dir_all(&mirror).unwrap();
        let r = sync_two_way(&canonical, &mirror, &state, None).unwrap();
        assert_eq!((r.canonical_changed, r.mirror_changed), (0, 2));
        assert_eq!(names(&canonical), ["a.md", "plans/b.md"]);
        assert_eq!(names(&mirror), ["a.md", "plans/b.md"]);
        // One file removed from a folder that is still there is a delete.
        std::fs::remove_file(mirror.join("a.md")).unwrap();
        sync_two_way(&canonical, &mirror, &state, None).unwrap();
        assert_eq!(names(&canonical), ["plans/b.md"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Both sides changed a file since they agreed: the newer one kept the name and the other
    /// one's content was lost. It is kept beside it now, on both sides.
    #[test]
    fn a_file_changed_on_both_sides_keeps_both_contents() {
        let (root, canonical, mirror, state) = two_folders("both");
        std::fs::write(canonical.join("plan.md"), "v1\n").unwrap();
        sync_two_way(&canonical, &mirror, &state, None).unwrap();
        std::fs::write(canonical.join("plan.md"), "the team's edit\n").unwrap();
        std::fs::write(mirror.join("plan.md"), "the agent's edit\n").unwrap();
        let r = sync_two_way(&canonical, &mirror, &state, None).unwrap();
        assert!(r.canonical_changed >= 1 && r.mirror_changed >= 1, "{r:?}");
        let all = names(&canonical);
        assert_eq!(all, names(&mirror));
        assert_eq!(all.len(), 2, "{all:?}");
        let copy = all.iter().find(|n| n.contains("(conflict, ")).unwrap();
        let mut contents = Vec::new();
        for name in &all {
            let c = std::fs::read_to_string(canonical.join(name)).unwrap();
            assert_eq!(c, std::fs::read_to_string(mirror.join(name)).unwrap());
            contents.push(c);
        }
        contents.sort();
        assert_eq!(contents, ["the agent's edit\n", "the team's edit\n"]);
        // Nothing more to do, and the copy is a file like any other.
        let r = sync_two_way(&canonical, &mirror, &state, None).unwrap();
        assert_eq!(r, MirrorReport::default());
        std::fs::remove_file(mirror.join(copy)).unwrap();
        sync_two_way(&canonical, &mirror, &state, None).unwrap();
        assert_eq!(names(&canonical), ["plan.md"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A rename that changes only letter case. On a file system that folds case the old and
    /// the new name are one file: writing the new name and then deleting the old one deleted
    /// the file on both sides. It is one file, renamed.
    #[test]
    fn a_rename_that_changes_only_letter_case_keeps_the_file() {
        for (old, new) in [("notes.md", "Notes.md"), ("Plan.md", "plan.md")] {
            let (root, canonical, mirror, state) = two_folders("case");
            std::fs::write(canonical.join(old), "text\n").unwrap();
            sync_two_way(&canonical, &mirror, &state, None).unwrap();
            std::fs::rename(mirror.join(old), mirror.join(new)).unwrap();
            let r = sync_two_way(&canonical, &mirror, &state, None).unwrap();
            assert_eq!((r.canonical_changed, r.mirror_changed), (1, 0));
            assert_eq!(names(&canonical), [new]);
            assert_eq!(names(&mirror), [new]);
            assert_eq!(
                std::fs::read_to_string(canonical.join(new)).unwrap(),
                "text\n"
            );
            // The next pass changes nothing, and an edit still goes across.
            let r = sync_two_way(&canonical, &mirror, &state, None).unwrap();
            assert_eq!(r, MirrorReport::default());
            std::fs::write(canonical.join(new), "edited\n").unwrap();
            sync_two_way(&canonical, &mirror, &state, None).unwrap();
            assert_eq!(
                std::fs::read_to_string(mirror.join(new)).unwrap(),
                "edited\n"
            );
            assert_eq!(names(&mirror), [new]);
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn read_only_shortcut_mirrors_one_way_into_workspace() {
        let (root, folders, mut store, repo, repo_id) = setup("shortcut");
        let brand_id = store::new_id();
        store.create_project(&brand_id, "brand", "brand").unwrap();
        let brand = store.project(&brand_id).unwrap();
        let brand_dir = folder_of(&folders, &brand);
        std::fs::create_dir_all(brand_dir.join("design")).unwrap();
        std::fs::write(brand_dir.join("design/tokens.md"), "# Tokens\n").unwrap();
        store
            .put_shortcut(&store::new_id(), &repo_id, &brand_id, "design/")
            .unwrap();

        let wm = sync_checkout_for_repository(&mut store, &folders, &repo_id, &repo, Millis(2_000))
            .unwrap();
        assert_eq!(wm.read_only, vec![repo.join(".rondun/files/brand/design")]);
        assert_eq!(
            std::fs::read_to_string(repo.join(".rondun/files/brand/design/tokens.md")).unwrap(),
            "# Tokens\n"
        );
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");

        // Updating canonical updates the read-only mirror cleanly.
        std::fs::write(brand_dir.join("design/tokens.md"), "# Tokens v2\n").unwrap();
        let _ = sync_checkout_for_repository(&mut store, &folders, &repo_id, &repo, Millis(3_000))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join(".rondun/files/brand/design/tokens.md")).unwrap(),
            "# Tokens v2\n"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn non_git_folder_skips_mirror_safely() {
        let (root, folders, mut store, _repo, repo_id) = setup("non-git");
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let wm =
            sync_checkout_for_repository(&mut store, &folders, &repo_id, &plain, Millis(2_000));
        assert!(wm.is_none());
        assert!(!plain.join(".rondun").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
