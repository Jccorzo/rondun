//! A project of this machine that joins its team can turn out to be a project this machine
//! already keeps: a teammate shared it first, and it came here with the team's list. Its rows
//! then move to the team's project ([`Store::project_joined`]), whose folder is another one, so
//! its files have to move there too. A pass that looked for them, or for the team's files, in
//! the wrong folder would take them for deleted, and delete them for everyone.
//!
//! Everything that can keep a file from moving is looked at before the rows move
//! ([`can_move`]): from then on there is no way back.
//!
//! Where a join is, is in the marker of the folder the files leave. `into` names the team's
//! project, and is written before the rows move:
//! - the marker's own project is still in the store: the join isn't done, and is asked again;
//! - it is not: the rows have moved, and every file still here belongs in that project's
//!   folder ([`finish`]). A core that stops half way goes on at the next pass, and so does a
//!   file that couldn't be moved. Nobody else gets the folder meanwhile ([`super::still_holds`]).

use super::blobs::Blobs;
use super::marker::{MARKER, Marker};
use super::sync::{self, disk_path, disk_sha, now, remove_empty_parents};
use super::{
    FilesError, folder_of, is_gone, known, lock_project, make_folder, mirror, put_back,
    ready_folder, scan,
};
use rules::project::Follow;
use rules::project_file as pf;
use rules::{Code, Refusal};
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use store::{ProjectRow, Store};

/// A file whose row moved and that is still in the old folder, and why.
pub(crate) struct Left {
    pub path: String,
    pub why: Refusal,
}

/// Stores the team's answer for the joining project `p`, and brings its files along when the
/// answer names a project with another folder. Returns the project the files are in now. A file
/// that can't be moved after all is moved, or told, by the team project's next pass ([`finish`]).
pub(crate) fn join(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    answer: &api::project::RepositoryProject,
) -> Result<ProjectRow, FilesError> {
    let team_id = answer.project.id.as_str();
    if team_id == p.id {
        return Ok(store.project_joined(&p.id, answer)?);
    }
    // No scan of either folder until rows and files are together again.
    let _own = lock_project(folders, &p.id)?;
    let _team = lock_project(folders, team_id)?;
    let p = &store.project(&p.id)?;
    let old = folder_of(folders, p);
    let kept = store.projects()?.into_iter().find(|k| k.id == team_id);
    let starts = has_nothing_yet(store, p, &old)?;
    if let Some(team) = &kept {
        // Both folders in place: a file that isn't there for another reason (a disk not
        // plugged in) must not be taken for deleted later.
        let new = folder_of(folders, team);
        if !starts {
            ready_folder(store, p, &old)?;
        }
        ready_folder(store, team, &new)?;
        if !starts {
            can_move(&old, &new)?;
        }
        if team.follow == Follow::Off {
            // Followed from now on. What went from its folder while nobody looked is no delete
            // for the team.
            come_back(store, folders, team, &new)?;
        }
    }
    let is_there = Marker::is_of(&old, &p.id);
    if is_there {
        mark(p, &old, Some(team_id))?;
    }
    let joined = match store.project_joined(&p.id, answer) {
        Ok(joined) => joined,
        Err(e) => {
            if is_there {
                mark(p, &old, None)?;
            }
            return Err(e.into());
        }
    };
    let new = folder_of(folders, &joined);
    if new == old {
        if is_there {
            make_folder(&joined, &new)?;
        }
    } else if is_there {
        if kept.is_none() {
            // The team's list brought it here a moment ago: it has no files yet.
            make_folder(&joined, &new)?;
        }
        bring(store, folders, &joined, &old)?;
    }
    Ok(joined)
}

/// Whether nothing was ever saved in `p`, and its folder isn't made yet: a repository's new
/// project, whose name isn't known to stay.
pub(super) fn has_nothing_yet(
    store: &mut Store,
    p: &ProjectRow,
    folder: &Path,
) -> Result<bool, FilesError> {
    Ok(!is_there(&platform::long_path(folder))? && store.files(&p.id)?.is_empty())
}

/// The folders that still hold files of `p`, from joins that were cut short.
pub(crate) fn unfinished(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
) -> Result<Vec<PathBuf>, FilesError> {
    let entries = match std::fs::read_dir(folders.projects()) {
        Ok(e) => e,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let own = folder_of(folders, p);
    let mut found = Vec::new();
    for old in entries.flatten().map(|e| e.path()) {
        if old != own && holds_files_of(store, p, &old)? {
            found.push(old);
        }
    }
    Ok(found)
}

fn holds_files_of(store: &mut Store, p: &ProjectRow, old: &Path) -> Result<bool, FilesError> {
    match Marker::read(old) {
        Some(m) if m.into.as_deref() == Some(p.id.as_str()) => is_gone(store, &m.project),
        _ => Ok(false),
    }
}

/// Moves what is left in `old`, one of [`unfinished`]: before a pass scans `p`'s folder, which is
/// in place. Returns the files that can't be moved now: their rows say they are on disk, and the
/// pass must not take them for deleted.
pub(crate) fn finish(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    old: &Path,
) -> Result<Vec<Left>, FilesError> {
    let _team = lock_project(folders, &p.id)?;
    // Another program may have finished it while this one waited for the lock.
    if !holds_files_of(store, p, old)? {
        return Ok(Vec::new());
    }
    let new = folder_of(folders, p);
    ready_folder(store, p, &new)?;
    bring(store, folders, p, old)
}

fn mark(p: &ProjectRow, folder: &Path, into: Option<&str>) -> Result<(), FilesError> {
    let marker = Marker {
        project: p.id.clone(),
        name: p.name.clone(),
        into: into.map(str::to_owned),
    };
    Ok(marker.place(folder)?)
}

/// Puts the files of `p` that are gone from its folder back, or, for one whose bytes this machine
/// doesn't keep, has it no longer here.
pub(super) fn come_back(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    folder: &Path,
) -> Result<(), FilesError> {
    let rows = store.files(&p.id)?;
    if put_back(store, &Blobs::new(folders), &rows, folder, now())? == 0 {
        return Ok(());
    }
    for f in rows.iter().filter(|f| f.on_disk && !f.unsent()) {
        if disk_path(folder, &f.path).symlink_metadata().is_err() && f.presence.is_some() {
            store.free_asked(&f.id)?;
            store.freed(&f.id, now())?;
        }
    }
    Ok(())
}

/// Refuses the join while a file of `old` can't go to its place in `new`, and says which: another
/// file is there, or a file or a link where one of its folders has to be, or a folder can't be
/// written, or the two are on different disks.
fn can_move(old: &Path, new: &Path) -> Result<(), FilesError> {
    if disk_of(old)? != disk_of(new)? {
        return Err(stays(format!(
            "{} and {} are on different disks. Move one of them to the other's disk first.",
            old.display(),
            new.display()
        )));
    }
    let mut written = BTreeSet::from([old.to_path_buf(), new.to_path_buf()]);
    for f in scan::walk(old, &pf::ignored)?.files {
        written.insert(way_to(new, &f.path).map_err(|e| {
            let why = e.refusal();
            Refusal::with_message(why.code, format!("{}: {}", f.path, why.message))
        })?);
        if let Some(parent) = old.join(&f.disk).parent() {
            written.insert(parent.to_path_buf());
        }
        let there = disk_path(new, &f.path);
        if is_there(&there)? && !same(&platform::long_path(&old.join(&f.disk)), &there)? {
            return Err(stays(format!(
                "Both projects have a file at {}. Move one of them first.",
                f.path
            )));
        }
    }
    for folder in &written {
        try_writing(folder).map_err(|e| {
            stays(format!(
                "Files can't be moved, because {} can't be written: {e}.",
                folder.display()
            ))
        })?;
    }
    Ok(())
}

fn stays(why: String) -> FilesError {
    Refusal::with_message(Code::Stale, why).into()
}

fn disk_of(folder: &Path) -> std::io::Result<Option<u64>> {
    let meta = std::fs::metadata(platform::long_path(folder))?;
    Ok(platform::device_of(&meta))
}

fn is_there(at: &Path) -> std::io::Result<bool> {
    match at.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// The folder nearest to the place of `path` in `new` that is there already. Each one on the way
/// is a real folder of `new`'s disk, as the scan wants it: through a link the file would leave the
/// project, maybe into a repository, and count as deleted.
fn way_to(new: &Path, path: &str) -> Result<PathBuf, FilesError> {
    let no_way = |at: &Path| {
        stays(format!(
            "{} isn't a folder of the project, so this file can't go there. Move one of them first.",
            at.display()
        ))
    };
    let disk = disk_of(new)?;
    let mut at = new.to_path_buf();
    let mut names: Vec<&str> = path.split('/').collect();
    names.pop();
    for name in names {
        let next = at.join(name);
        match platform::long_path(&next).symlink_metadata() {
            Ok(m) if m.is_dir() && platform::device_of(&m) == disk => at = next,
            Ok(_) => {
                return Err(no_way(&next));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(at)
}

/// Makes and removes a file in `folder`, under a name no scan looks at.
fn try_writing(folder: &Path) -> std::io::Result<()> {
    let probe = folder.join(format!(".{MARKER}.{}-0.tmp", std::process::id()));
    let probe = platform::long_path(&probe);
    std::fs::write(&probe, b"")?;
    std::fs::remove_file(&probe)
}

fn same(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (x, y) = (a.symlink_metadata()?, b.symlink_metadata()?);
    Ok(x.is_file() && y.is_file() && x.len() == y.len() && disk_sha(a)? == disk_sha(b)?)
}

/// Moves every file of `old` to its place in the folder of `team`. Then its copies beside the
/// checkouts go ([`bring_beside`]), and then the marker: `old` is no project's folder any more.
/// What a project never tracks (links, `node_modules`) stays. So do files that can't be moved,
/// and then the marker does too.
fn bring(
    store: &mut Store,
    folders: &platform::Folders,
    team: &ProjectRow,
    old: &Path,
) -> Result<Vec<Left>, FilesError> {
    let new = folder_of(folders, team);
    known::put_back(&platform::long_path(old))?;
    let mut left = Vec::new();
    for f in scan::walk(old, &pf::ignored)?.files {
        if let Err(why) = bring_one(store, &team.id, old, &new, &f, None) {
            left.push(Left {
                path: f.path,
                why: why.refusal(),
            });
        }
    }
    if left.is_empty() {
        if old.parent() == Some(folders.projects())
            && let Some(name) = old.file_name().and_then(|n| n.to_str())
        {
            bring_beside(store, folders, team, name)?;
        }
        std::fs::remove_file(platform::long_path(&old.join(MARKER)))?;
        // Not empty: what was left in it stays the person's.
        super::left::remove_empty(old);
    }
    Ok(left)
}

/// Brings what is in the old places of the projects that became part of `p`
/// ([`rules::project::FolderGone::Joined`]), and in the places of `p` beside the checkouts of
/// repositories that left it ([`mirror::left_beside`]), into its folder, which is in place: a
/// running agent was told one of them, and may still write there. What can't be moved stays, and
/// `rondun files status` names it ([`mirror::without_project`]). Returns whether anything came.
pub(crate) fn bring_late(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
) -> Result<bool, FilesError> {
    let mut came = false;
    for name in store.joined_folders(&p.id)? {
        let old = folders.projects().join(&name);
        let beside = mirror::places_beside(store, folders, &name)?;
        let is_ours = mirror::is_real_dir(&old) && Marker::read(&old).is_none();
        if !is_ours && beside.is_empty() {
            continue;
        }
        let _lock = lock_project(folders, &p.id)?;
        let p = store.project(&p.id)?;
        if is_ours {
            came |= bring_known(store, folders, &p, &old, &BTreeMap::new())?;
            super::left::remove_empty(&old);
        }
        came |= bring_beside(store, folders, &p, &name)?;
    }
    if !mirror::left_beside(store, folders, p)?.is_empty() {
        let _lock = lock_project(folders, &p.id)?;
        let p = store.project(&p.id)?;
        for place in mirror::left_beside(store, folders, &p)? {
            came |= bring_place(store, folders, &p, &p.folder, place)?;
        }
    }
    Ok(came)
}

/// Brings what is in the copies beside the checkouts of a project that had the folder `name` and
/// became part of `team`. The caller holds the lock of `team`.
fn bring_beside(
    store: &mut Store,
    folders: &platform::Folders,
    team: &ProjectRow,
    name: &str,
) -> Result<bool, FilesError> {
    let mut came = false;
    if team.folder == name {
        return Ok(came);
    }
    for place in mirror::places_beside(store, folders, name)? {
        came |= bring_place(store, folders, team, name, place)?;
    }
    Ok(came)
}

/// Brings what is in one place beside a checkout, that of a project with the folder `name`, into
/// the folder of `to`, and takes the place away.
fn bring_place(
    store: &mut Store,
    folders: &platform::Folders,
    to: &ProjectRow,
    name: &str,
    (checkout, place): (PathBuf, PathBuf),
) -> Result<bool, FilesError> {
    let came = bring_known(store, folders, to, &place, &mirror::agreed(&checkout, name))?;
    mirror::forget_checkout(&checkout, name);
    Ok(came)
}

/// Moves every file of `old` that isn't a copy of a version of the file in `team`, and deletes
/// the copies ([`known::delete`]). `agreed`: what was a copy when the last pass was there
/// ([`mirror::agreed`]). Returns whether one was moved.
fn bring_known(
    store: &mut Store,
    folders: &platform::Folders,
    team: &ProjectRow,
    old: &Path,
    agreed: &BTreeMap<String, String>,
) -> Result<bool, FilesError> {
    let new = folder_of(folders, team);
    known::put_back(&platform::long_path(old))?;
    let mut came = false;
    for f in scan::walk(old, &pf::ignored)?.files {
        let sha = disk_sha(&platform::long_path(&old.join(&f.disk)));
        if let (Ok(Some(sha)), Some(on_disk)) = (sha, f.disk.to_str())
            && (agreed.get(&f.path) == Some(&sha)
                || store.keeps_content(&team.id, &f.path, &sha)?)
        {
            let _ = known::delete(old, on_disk, &sha);
            continue;
        }
        let was = agreed.get(&f.path).map(String::as_str);
        came |= bring_one(store, &team.id, old, &new, &f, was).is_ok();
    }
    Ok(came)
}

/// Moves one file of `old` to its place in `new`, the folder of `project`, or beside another file
/// that is there. `was`: what it was made from, where that is known ([`sync::wait_along`]).
fn bring_one(
    store: &mut Store,
    project: &str,
    old: &Path,
    new: &Path,
    f: &scan::Found,
    was: Option<&str>,
) -> Result<(), FilesError> {
    let from = platform::long_path(&old.join(&f.disk));
    let mut to = f.path.clone();
    way_to(new, &to)?;
    if is_there(&disk_path(new, &to))? {
        if let (Some(sha), Some(on_disk)) = (disk_sha(&disk_path(new, &to))?, f.disk.to_str())
            && known::delete(old, on_disk, &sha)?
        {
            return Ok(());
        }
        // Made since the two folders were compared: both stay.
        to = sync::name_aside(new, &to);
    }
    sync::wait_along(store, project, &f.path, was, &from)?;
    platform::move_file(&from, &disk_path(new, &to))?;
    remove_empty_parents(old, &old.join(&f.disk));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirror::tests::{back_in_team, scan_one, setup};
    use rules::project_file::HeldBack;

    /// An agent goes on writing in a place it was told before. What it makes of a file that waits
    /// for a person's yes waits too, also when it comes to stand beside that file.
    #[test]
    fn what_comes_from_an_old_place_waits_as_the_file_it_was() {
        let (root, folders, mut store, _, repository) = setup("late");
        let now = rules::Millis(2_000);
        let p = store
            .ensure_project(&repository, &|_: &str| false, &store::new_id(), now)
            .unwrap();
        let (old, new) = (root.join("old"), folder_of(&folders, &p));
        for dir in [&old, &new] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let scan = |store: &mut Store, path: &str| scan_one(store, &folders, &p, path);
        for path in ["a.md", "gone.md"] {
            std::fs::write(new.join(path), "waits").unwrap();
            scan(&mut store, path);
        }
        back_in_team(&mut store, &p);
        std::fs::remove_file(new.join("gone.md")).unwrap();
        scan(&mut store, "gone.md");

        for path in ["a.md", "gone.md", "new.md"] {
            std::fs::write(old.join(path), format!("written into {path}")).unwrap();
        }
        let waits = super::super::blobs::sha256_hex(b"waits");
        let agreed = ["a.md", "gone.md"].map(|path| (path.to_owned(), waits.clone()));
        assert!(bring_known(&mut store, &folders, &p, &old, &agreed.into()).unwrap());
        let found = scan::walk(&new, &pf::ignored).unwrap().files;
        let mut held: Vec<_> = found
            .iter()
            .map(|f| {
                let text = std::fs::read_to_string(new.join(&f.path)).unwrap();
                (text, scan(&mut store, &f.path))
            })
            .collect();
        held.sort();
        let want = [
            ("waits", Some(HeldBack::NotShared)),
            ("written into a.md", Some(HeldBack::NotShared)),
            ("written into gone.md", Some(HeldBack::NotShared)),
            ("written into new.md", None),
        ];
        assert_eq!(held, want.map(|(text, why)| (text.to_owned(), why)));
        let _ = std::fs::remove_dir_all(&root);
    }
}
