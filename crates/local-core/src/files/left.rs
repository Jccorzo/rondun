//! A repository whose project on this machine isn't the one its team has it in.
//!
//! rondun makes a project for a repository that has none, often before the repository joins a team,
//! and that project stays on this machine until a person shares it. Somebody may give the
//! repository a project of the team meanwhile, on the web, through the MCP or in a cloud session.
//! What an agent saved here then never got there.
//!
//! ```text
//! rondun's, nothing in it   ── the team's list names another ──▶ is the team's now, same folder
//! rondun's, files in it     ── the team's list names another ──▶ left: agents save in the team's
//! a person's                ── the team's list names another ──▶ stays here, and is told
//! left, nothing in it       ── the next pass ──▶ gone, with its folder
//! left or told, files in it ── a person shares it ──▶ its files are in the team's project
//! ```
//!
//! The team's list decides, by the repository's own id there ([`place`]). Without an answer
//! nothing changes. The files of the old project are never sent before a person says so: they
//! stay in its folder and in its copies beside the checkouts, and are told as not in the team's
//! project (`LocalProjectView::repository_now_in`). A project a person chose for the repository
//! isn't touched; from before that was recorded, files in one with another name than the
//! repository's count as a person's choice (`rules::project::team_has_it_elsewhere`).

use super::marker::{MARKER, Marker};
use super::{FilesError, folder_of, joined, lock_project, locked_within, mirror, still_holds};
use rules::project::Follow;
use std::path::Path;
use store::{IntoTeams, ProjectRow, Store};

/// Puts each repository of this machine that the team has in `view` into that project here, or
/// records that it stays elsewhere. Returns the ids of the projects that changed.
pub(crate) fn place(
    store: &mut Store,
    folders: &platform::Folders,
    view: &api::project::ProjectView,
) -> Result<Vec<String>, FilesError> {
    let id = view.id.as_str();
    let mut changed = Vec::new();
    if store.no_longer_in(view)? {
        changed.push(id.to_owned());
    }
    for repository in store.out_of_place(view)? {
        let old = store.project_of(&repository)?;
        // No pass, and no other join, while its files are looked for.
        let (_old, with_files) = match &old {
            Some(p) => {
                let (lock, p) = locked_within(store, folders, &p.id, super::LOCK_WAIT)?;
                let has = mirror::has_files(store, folders, &p)?;
                (Some(lock), has.then_some(p.id))
            }
            None => (None, None),
        };
        let kept = store.projects()?.into_iter().find(|p| p.id == id);
        // Followed from now on: what went from its folder while nobody looked is no delete for
        // the team. A folder that is gone altogether is asked about by the next pass.
        let _team = match &kept {
            Some(p) if p.follow == Follow::Off => {
                let lock = lock_project(folders, id)?;
                let folder = folder_of(folders, p);
                if Marker::is_of(&folder, id) {
                    joined::come_back(store, folders, p, &folder)?;
                }
                Some(lock)
            }
            _ => None,
        };
        let in_use = |name: &str| still_holds(folders, name);
        let on_disk = |p: &ProjectRow| with_files.as_ref() == Some(&p.id);
        if store.into_the_teams(&repository, view, &on_disk, &in_use)? != IntoTeams::InPlace {
            changed.push(id.to_owned());
            changed.extend(old.map(|p| p.id));
        }
    }
    Ok(changed)
}

/// Removes the project `id`, its folder and its places beside the checkouts, when a repository
/// left it and nothing is in any of them but rondun's own files. Returns whether it is gone.
pub(crate) fn clear(
    store: &mut Store,
    folders: &platform::Folders,
    id: &str,
) -> Result<bool, FilesError> {
    if !store.is_left_empty(id)? {
        return Ok(false);
    }
    let (_lock, p) = locked_within(store, folders, id, super::LOCK_WAIT)?;
    let folder = folder_of(folders, &p);
    if folder.parent() != Some(folders.projects()) {
        return Ok(false);
    }
    let beside = mirror::checkouts_of(store, &p)?;
    if mirror::has_files(store, folders, &p)?
        || !holds_only(&folder, &[MARKER])?
        || !store.is_left_empty(id)?
        || (folder.exists() && !Marker::is_of(&folder, id))
    {
        return Ok(false);
    }
    for checkout in &beside {
        if !holds_only(&mirror::workspace_project_dir(checkout, &p.folder), &[])? {
            return Ok(false);
        }
    }
    remove_litter(&folder);
    // The row goes last: a core that stops before that does the rest at its next pass. Only empty
    // folders are removed, so what an agent writes in the same moment stays, and so does the
    // project then.
    for checkout in &beside {
        if !mirror::forget_checkout(checkout, &p.folder) {
            return Ok(false);
        }
    }
    let marker = platform::long_path(&folder.join(MARKER));
    if folder.exists() {
        std::fs::remove_file(&marker)?;
        if std::fs::remove_dir(platform::long_path(&folder)).is_err() {
            // Something came in just now: it stays the project's.
            super::make_folder(&p, &folder)?;
            return Ok(false);
        }
    }
    Ok(store.forget_left(id)?)
}

/// What the system's own file browser puts in a folder it shows, by its lower-case name.
const LITTER: &[&str] = &[".ds_store", "thumbs.db", "desktop.ini"];

fn is_litter(name: &std::ffi::OsStr) -> bool {
    LITTER.contains(&name.to_string_lossy().to_lowercase().as_str())
}

fn remove_litter(folder: &Path) {
    for entry in std::fs::read_dir(platform::long_path(folder))
        .into_iter()
        .flatten()
        .flatten()
    {
        if is_litter(&entry.file_name()) && entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Removes `folder` when nothing but the system's litter is in it.
pub(super) fn remove_empty(folder: &Path) {
    if holds_only(folder, &[]).unwrap_or(false) {
        remove_litter(folder);
        let _ = std::fs::remove_dir(platform::long_path(folder));
    }
}

/// Whether nothing but `names` and the system's litter is in `folder`. One that isn't there holds
/// nothing.
fn holds_only(folder: &Path, names: &[&str]) -> Result<bool, FilesError> {
    let entries = match std::fs::read_dir(platform::long_path(folder)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let name = entry?.file_name();
        if !names.iter().any(|n| name == **n) && !is_litter(&name) {
            return Ok(false);
        }
    }
    Ok(true)
}
