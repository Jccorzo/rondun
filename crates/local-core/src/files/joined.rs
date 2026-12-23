//! A project of this machine that joins its team can turn out to be a project this machine
//! already keeps: a teammate shared it first, and it came here with the team's list. Its rows
//! then move to the team's project ([`Store::project_joined`]), whose folder is another one, so
//! its files have to move there too. A pass that looked for them, or for the team's files, in
//! the wrong folder would take them for deleted, and delete them for everyone.
//!
//! Where a join is, is in the marker of the folder the files leave. `into` names the team's
//! project, and is written before the rows move:
//! - the marker's own project is still in the store: the join isn't done, and is asked again;
//! - it is not: the rows have moved, and every file still here belongs in that project's
//!   folder ([`finish`]). A core that stops half way goes on at the next pass.

use super::marker::{MARKER, Marker};
use super::sync::{disk_path, disk_sha, now, remove_empty_parents};
use super::{FilesError, folder_of, lock_project, make_folder, ready_folder, scan};
use rules::project::FolderState;
use rules::project_file as pf;
use rules::{Code, Refusal};
use std::path::Path;
use store::{ProjectRow, Store};

/// Stores the team's answer for the joining project `p`, and brings its files along when the
/// answer names a project with another folder. Returns the project the files are in now.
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
    let old = folder_of(folders, p);
    let kept = store.projects()?.into_iter().find(|k| k.id == team_id);
    if let Some(team) = &kept {
        // Both folders in place: a file that isn't there for another reason (a disk not
        // plugged in) must not be taken for deleted later.
        let new = folder_of(folders, team);
        ready_folder(store, p, &old)?;
        ready_folder(store, team, &new)?;
        no_clash(&old, &new)?;
        mark(p, &old, Some(team_id))?;
    }
    let joined = match store.project_joined(&p.id, answer) {
        Ok(joined) => joined,
        Err(e) => {
            if kept.is_some() {
                mark(p, &old, None)?;
            }
            return Err(e.into());
        }
    };
    let new = folder_of(folders, &joined);
    if new != old {
        if kept.is_none() {
            // The team's list brought it here a moment ago: it has no files yet.
            mark(p, &old, Some(team_id))?;
            make_folder(&joined, &new)?;
        }
        bring(&old, &new)?;
    }
    Ok(joined)
}

/// Finishes the joins into `p` that were cut short: before a pass scans its folder.
pub(crate) fn finish(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
) -> Result<(), FilesError> {
    let entries = match std::fs::read_dir(folders.projects()) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let kept = store.projects()?;
    for entry in entries.flatten() {
        let old = entry.path();
        // A folder of a project in good order holds that project's files.
        let in_use = kept
            .iter()
            .any(|k| k.folder_state == FolderState::Ok && folder_of(folders, k) == old);
        if in_use {
            continue;
        }
        let moved_here = |m: &Marker| {
            m.into.as_deref() == Some(p.id.as_str()) && !kept.iter().any(|k| k.id == m.project)
        };
        if !Marker::read(&old).is_some_and(|m| moved_here(&m)) {
            continue;
        }
        let _team = lock_project(folders, &p.id)?;
        let new = folder_of(folders, p);
        if !Marker::is_of(&new, &p.id) {
            ready_folder(store, p, &new)?;
        }
        // Another program may have finished it while this one waited for the lock.
        if Marker::read(&old).is_some_and(|m| moved_here(&m)) {
            bring(&old, &new)?;
        }
    }
    Ok(())
}

fn mark(p: &ProjectRow, folder: &Path, into: Option<&str>) -> Result<(), FilesError> {
    let marker = Marker {
        project: p.id.clone(),
        name: p.name.clone(),
        into: into.map(str::to_owned),
    };
    Ok(marker.place(folder)?)
}

/// Refuses two different files with one path before anything moves, as the store does for files
/// it knows.
fn no_clash(old: &Path, new: &Path) -> Result<(), FilesError> {
    for f in scan::walk(old, &pf::ignored)?.files {
        let there = disk_path(new, &f.path);
        if there.symlink_metadata().is_ok()
            && !same(&platform::long_path(&old.join(&f.disk)), &there)?
        {
            return Err(Refusal::with_message(
                Code::Stale,
                format!(
                    "Both projects have a file at {}. Move one of them first.",
                    f.path
                ),
            )
            .into());
        }
    }
    Ok(())
}

fn same(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (x, y) = (a.symlink_metadata()?, b.symlink_metadata()?);
    Ok(x.is_file() && y.is_file() && x.len() == y.len() && disk_sha(a)? == disk_sha(b)?)
}

/// Moves every file of `old` to its place in `new`, then takes the marker away: `old` is no
/// project's folder any more. What a project never tracks (links, `node_modules`) stays.
fn bring(old: &Path, new: &Path) -> Result<(), FilesError> {
    for f in scan::walk(old, &pf::ignored)?.files {
        let from = platform::long_path(&old.join(&f.disk));
        let mut to = f.path.clone();
        if disk_path(new, &to).symlink_metadata().is_ok() {
            if same(&from, &disk_path(new, &to))? {
                std::fs::remove_file(&from)?;
                remove_empty_parents(old, &old.join(&f.disk));
                continue;
            }
            // Made since the two folders were compared: both stay.
            let taken = |path: &str| new.join(path).symlink_metadata().is_ok();
            to = pf::conflict_path(&to, "this machine", now(), taken);
        }
        platform::move_file(&from, &disk_path(new, &to))?;
        remove_empty_parents(old, &old.join(&f.disk));
    }
    std::fs::remove_file(platform::long_path(&old.join(MARKER)))?;
    // Not empty: what was left in it stays the person's.
    let _ = std::fs::remove_dir(old);
    Ok(())
}
