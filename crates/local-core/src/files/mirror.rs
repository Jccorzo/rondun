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

use super::blobs::sha256_hex;
use super::cloud;
use super::hidden::{self, Hidden};
use super::known;
use super::marker::Marker;
use super::scan;
use super::sync::write_whole;
use super::{
    FilesError, LOCK_WAIT, folder_of, is_gone, locked, locked_within, named_project, ready_folder,
};
use platform::Folders;
use rules::Millis;
use rules::project::{FolderState, Follow, ProjectLink};
use rules::project_file as pf;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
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

struct DiskFile {
    sha256: String,
    mtime_ns: i64,
    executable: bool,
    bytes: Vec<u8>,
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

fn read_tree(root: &Path) -> Result<BTreeMap<String, Held>, FilesError> {
    let mut out = BTreeMap::new();
    if !root.is_dir() {
        return Ok(out);
    }
    let walked = scan::walk(root, &pf::ignored)?;
    for f in walked.files {
        if f.size as usize > pf::MAX_FILE_BYTES || pf::check_path(&f.path).is_err() {
            out.insert(f.path, Held::Kept);
            continue;
        }
        let full = platform::long_path(&root.join(&f.disk));
        let held = match std::fs::read(&full) {
            Ok(bytes) if bytes.len() <= pf::MAX_FILE_BYTES => Held::File(DiskFile {
                sha256: sha256_hex(&bytes),
                mtime_ns: f.mtime_ns,
                executable: f.executable.unwrap_or(false),
                bytes,
            }),
            // Removed since the walk.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => Held::Kept,
        };
        out.insert(f.path, held);
    }
    Ok(out)
}

fn remove_file_and_empty_parents(root: &Path, rel: &str) {
    let full = platform::long_path(&root.join(rel));
    let _ = std::fs::remove_file(&full);
    let mut dir = full.parent();
    let root_long = platform::long_path(root);
    while let Some(d) = dir {
        if d == root_long || !d.starts_with(&root_long) {
            break;
        }
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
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
type Along<'a> = dyn FnMut(&str, Option<&str>, &[&DiskFile]) -> Result<(), FilesError> + 'a;

struct TwoWay<'a> {
    along: &'a mut Along<'a>,
    canonical: &'a Path,
    mirror: &'a Path,
    now: Millis,
    until: Until,
    next: MirrorState,
    report: MirrorReport,
}

impl TwoWay<'_> {
    fn put_canonical(&mut self, rel: &str, f: &DiskFile) -> Result<(), FilesError> {
        let dst = platform::long_path(&self.canonical.join(rel));
        write_whole(&dst, &f.bytes, f.executable)?;
        self.report.canonical_changed += 1;
        Ok(())
    }

    fn put_mirror(&mut self, rel: &str, f: &DiskFile) -> Result<(), FilesError> {
        let dst = platform::long_path(&self.mirror.join(rel));
        write_whole(&dst, &f.bytes, f.executable)?;
        self.report.mirror_changed += 1;
        Ok(())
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
            platform::rename_letter_case(&root.join(from), &root.join(to))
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
        if kept(c) || kept(m) {
            // Both sides stay as they are, and so does what they last agreed on.
            if let Some((rel, sha256)) = agreed {
                self.agree(rel, sha256);
            }
            return Ok(());
        }
        fn file<'a>(side: Sided<'a>) -> Option<(&'a str, &'a DiskFile)> {
            match side {
                Some((rel, Held::File(f))) => Some((rel, f)),
                _ => None,
            }
        }
        let (c, m) = (file(c), file(m));
        let agreed_sha = agreed.map(|(_, sha256)| sha256);
        match (c, m) {
            (Some((c_rel, cf)), Some((m_rel, mf))) => {
                let (c_rel, m_rel) = self.one_name(c_rel, m_rel, agreed.map(|(rel, _)| rel))?;
                if cf.sha256 == mf.sha256 {
                    self.agree(c_rel, &cf.sha256);
                    return Ok(());
                }
                // Once, before all of it: the files of a conflict belong together.
                self.until.go_on()?;
                if agreed_sha == Some(cf.sha256.as_str()) {
                    // Canonical unchanged, mirror edited → copy mirror → canonical.
                    (self.along)(c_rel, agreed_sha, &[mf])?;
                    self.put_canonical(c_rel, mf)?;
                    self.agree(c_rel, &mf.sha256);
                } else if agreed_sha == Some(mf.sha256.as_str()) {
                    // Mirror unchanged, canonical edited → copy canonical → mirror.
                    self.put_mirror(m_rel, cf)?;
                    self.agree(c_rel, &cf.sha256);
                } else {
                    // Both changed since they agreed. The newer one keeps the name (the
                    // canonical one on a tie), and the other is kept beside it as a conflict
                    // copy on both sides: no content is lost.
                    (self.along)(c_rel, agreed_sha, &[cf, mf])?;
                    let mirror_wins = mf.mtime_ns > cf.mtime_ns;
                    let (winner, loser) = if mirror_wins { (mf, cf) } else { (cf, mf) };
                    let taken = |rel: &str| {
                        self.canonical.join(rel).symlink_metadata().is_ok()
                            || self.mirror.join(rel).symlink_metadata().is_ok()
                    };
                    let copy = pf::conflict_path(c_rel, "this machine", self.now, taken);
                    self.put_canonical(&copy, loser)?;
                    self.put_mirror(&copy, loser)?;
                    self.agree(&copy, &loser.sha256);
                    if mirror_wins {
                        self.put_canonical(c_rel, winner)?;
                    } else {
                        self.put_mirror(m_rel, winner)?;
                    }
                    self.agree(c_rel, &winner.sha256);
                }
            }
            (Some((rel, cf)), None) => {
                self.until.go_on()?;
                if agreed_sha == Some(cf.sha256.as_str()) {
                    // Previously synced, now removed from mirror while canonical untouched.
                    remove_file_and_empty_parents(self.canonical, rel);
                    self.report.canonical_changed += 1;
                } else {
                    // New or updated in canonical (or `.rondun/` was freshly created/wiped).
                    self.put_mirror(rel, cf)?;
                    self.agree(rel, &cf.sha256);
                }
            }
            (None, Some((rel, mf))) => {
                self.until.go_on()?;
                if agreed_sha == Some(mf.sha256.as_str()) {
                    // Previously synced, now removed from canonical while mirror untouched.
                    remove_file_and_empty_parents(self.mirror, rel);
                    self.report.mirror_changed += 1;
                } else {
                    // New or updated in mirror (e.g. plan written by agent in repo workspace).
                    (self.along)(rel, agreed_sha, &[mf])?;
                    self.put_canonical(rel, mf)?;
                    self.agree(rel, &mf.sha256);
                }
            }
            (None, None) => {}
        }
        Ok(())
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

/// Runs a two-way mirror pass between `canonical` and `mirror_dir`, tracking the last agreed
/// SHA-256 per relative path in `state_file`.
///
/// A file is deleted on one side only when the other side's folder is there and no longer has
/// it. A file that is there but can't be mirrored ([`Held::Kept`]) is not a delete, and neither
/// is a side whose whole folder is gone: that side gets the other's files again.
///
/// After `until`, and after a file that failed, no other file is changed. The state is saved all
/// the same, and the next pass goes on from there.
fn sync_two_way<'a>(
    canonical: &'a Path,
    mirror_dir: &'a Path,
    state_file: &Path,
    until: Option<Instant>,
    along: &'a mut Along<'a>,
) -> Result<MirrorReport, FilesError> {
    let side_gone = !canonical.is_dir() || !mirror_dir.is_dir();
    std::fs::create_dir_all(platform::long_path(canonical))?;
    std::fs::create_dir_all(platform::long_path(mirror_dir))?;

    let prev_state = if side_gone {
        MirrorState::default()
    } else {
        load_state(state_file)
    };
    let c_files = read_tree(canonical)?;
    let m_files = read_tree(mirror_dir)?;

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
        now: crate::daemon::system_now(),
        until: Until(until),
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
    Ok(pass.report)
}

/// [`sync_two_way`] between the folder of `p` and its copy in `checkout`. The caller holds the
/// project's lock.
fn sync_with_checkout(
    store: &mut Store,
    p: &ProjectRow,
    canonical: &Path,
    checkout: &Path,
    until: Option<Instant>,
) -> Result<MirrorReport, FilesError> {
    let mirror_dir = workspace_project_dir(checkout, &p.folder);
    let state_file = state_file_path(checkout, &p.folder);
    let mut along = |path: &str, was: Option<&str>, files: &[&DiskFile]| {
        let contents: Vec<_> = files
            .iter()
            .map(|f| (f.bytes.len() as i64, Some(f.sha256.as_str())))
            .collect();
        Ok(store.wait_along(&p.id, path, was, &contents)?)
    };
    sync_two_way(canonical, &mirror_dir, &state_file, until, &mut along)
}

/// One-way mirror of a read-only shortcut (`canonical_root/<prefix>` → `mirror_root/<prefix>`).
fn sync_read_only_shortcut(
    canonical_root: &Path,
    prefix: &str,
    mirror_root: &Path,
    until: Until,
) -> Result<usize, FilesError> {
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
    let src_files = read_tree(&src_base)?;
    let dst_files = read_tree(&dst_base)?;

    for (rel, sf) in &src_files {
        // A source file that isn't mirrored: its copy stays as it is.
        let Held::File(sf) = sf else { continue };
        let needs_write =
            !matches!(dst_files.get(rel), Some(Held::File(df)) if df.sha256 == sf.sha256);
        if needs_write {
            until.go_on()?;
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
            remove_file_and_empty_parents(&dst_base, rel);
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
    let report = {
        let _lock = lock;
        ready_folder(store, &project, &canonical).ok()?;
        if !may_write(folders, checkout) {
            return None;
        }
        sync_with_checkout(store, &project, &canonical, checkout, until).ok()?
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
                let copied =
                    sync_read_only_shortcut(&src_canonical, &prefix, &dst_root, Until(until));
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
    for checkout in checkouts {
        if !may_write(folders, &checkout) {
            continue;
        }
        if let Ok(r) = sync_with_checkout(store, &p, &canonical, &checkout, None) {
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
        super::sync_two_way(canonical, mirror, state, until, &mut |_, _, _| Ok(()))
    }

    /// Two folders for `sync_two_way`, without a project around them.
    struct Sides {
        root: PathBuf,
        canonical: PathBuf,
        mirror: PathBuf,
        state: PathBuf,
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
            }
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
