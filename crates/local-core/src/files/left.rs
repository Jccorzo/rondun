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
//! only here, the team has it ── the team's list names it ──▶ the team's again, same folder
//! left, nothing in it       ── the next pass ──▶ gone, with its folder
//! gone, a file is there     ── the next round ──▶ left: an agent saved there once more
//! left or told, files in it ── a person shares it ──▶ its files are in the team's project
//! ```
//!
//! The team's list decides, by the repository's own id there ([`place`]). Without an answer
//! nothing changes. The files of the old project are never sent before a person says so: they
//! stay in its folder and in its copies beside the checkouts, and are told as not in the team's
//! project (`LocalProjectView::repository_now_in`). A project a person chose for the repository
//! isn't touched; from before that was recorded, files in one with another name than the
//! repository's count as a person's choice (`rules::project::team_has_it_elsewhere`).
//!
//! A project of the team that a repository left is another matter: the team still has it, so it
//! stays here as it is, followed, in its folder and under its name, like every project in the
//! team's list. It leaves this machine only when the team doesn't list it any more. One that an
//! older rondun left, or that this machine kept when it left the team, is the team's again at its
//! next pass, and what was saved in it meanwhile waits for a person's yes
//! (`rules::project::ProjectHomeMove::BackInTeam`).

use super::marker::{MARKER, Marker};
use super::sync::{is_stray_temp, this_machine};
use super::{FilesError, folder_of, joined, lock_project, locked_within, mirror, still_holds};
use rules::project::{FolderGone, Follow};
use rules::repository::Home;
use std::collections::BTreeSet;
use std::path::Path;
use store::{GoneFolder, IntoTeams, ProjectRow, Store};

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
    // Its next pass makes it the team's again (`Pass::back_in_team`), so it has to have one.
    let is_off = |p: &ProjectRow| p.home == Home::Machine && p.follow == Follow::Off;
    if store.projects()?.iter().any(|p| p.id == id && is_off(p)) {
        store.set_follow(id, Follow::On, &this_machine())?;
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
        || !holds_nothing(&folder, &[MARKER])?
        || !store.is_left_empty(id)?
        || (folder.exists() && !Marker::is_of(&folder, id))
    {
        return Ok(false);
    }
    for checkout in &beside {
        if !holds_nothing(&mirror::workspace_project_dir(checkout, &p.folder), &[])? {
            return Ok(false);
        }
    }
    remove_nothing_in(&folder);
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

/// Something is in the folder of a project that is gone ([`FolderGone::Cleared`]), or in its place
/// beside a checkout: an agent that was told it saved there once more. Nobody said that this may go
/// to the project its repository is in now. So the folder is a project of this machine again, which
/// that repository left: its files are kept and told, and a person can share them. Returns the ids
/// of these projects.
///
/// What a program that was stopped half way left of such a folder goes instead.
pub(crate) fn come_again(
    store: &mut Store,
    folders: &platform::Folders,
) -> Result<Vec<String>, FilesError> {
    let mut again = Vec::new();
    let mut failed = None;
    for gone in store.gone_folders()? {
        if gone.how != FolderGone::Cleared {
            continue;
        }
        match comes_again(store, folders, &gone) {
            Ok(id) => again.extend(id),
            // The others go on; this one is tried again at the next round.
            Err(e) => failed = failed.or(Some(e)),
        }
    }
    match failed {
        Some(e) if again.is_empty() => Err(e),
        _ => Ok(again),
    }
}

/// [`come_again`] for one folder.
fn comes_again(
    store: &mut Store,
    folders: &platform::Folders,
    gone: &GoneFolder,
) -> Result<Option<String>, FilesError> {
    let name = gone.name.as_str();
    let own = folders.projects().join(name);
    let is_ours = mirror::is_real_dir(&own) && Marker::read(&own).is_none();
    let beside = mirror::places_beside(store, folders, name)?;
    if !is_ours && beside.is_empty() {
        return Ok(None);
    }
    // No pass of the project its repository is in now, which looks beside the same checkouts.
    let now_in = match &gone.left_by {
        Some(repository) => store.project_of(repository)?.map(|p| p.id),
        None => None,
    };
    let _lock = match &now_in {
        Some(id) => Some(lock_project(folders, id)?),
        None => None,
    };
    let mut written = is_ours && mirror::has_files_in(&own)?;
    let mut left_by = BTreeSet::new();
    for (checkout, place) in &beside {
        if mirror::has_files_in(place)? {
            written = true;
            let of = now_in.as_deref();
            left_by.extend(mirror::repositories_at(store, checkout, of)?);
        }
    }
    if !written {
        if is_ours {
            remove_empty(&own);
        }
        for (checkout, _) in &beside {
            mirror::forget_checkout(checkout, name);
        }
        return Ok(None);
    }
    if left_by.is_empty() {
        left_by.extend(gone.left_by.clone());
    }
    let left_by: Vec<String> = left_by.into_iter().collect();
    let id = super::new_id();
    let is_back = !left_by.is_empty() && store.written_again(name, &left_by, &id)?;
    Ok(is_back.then_some(id))
}

/// What the system's own file browser puts in a folder it shows, by its lower-case name.
const LITTER: &[&str] = &[".ds_store", "thumbs.db", "desktop.ini"];

/// What an entry of a folder that has no use any more is.
enum Entry {
    /// A folder, which may hold something.
    Folder,
    /// Nobody misses it: the system's litter, or what a write of rondun that died half way left.
    Nothing,
    Something,
}

fn entry(name: &std::ffi::OsStr, meta: &std::fs::Metadata) -> Entry {
    let name = name.to_string_lossy();
    if meta.is_dir() {
        Entry::Folder
    } else if meta.is_file()
        && (LITTER.contains(&name.to_lowercase().as_str()) || is_stray_temp(&name, meta))
    {
        Entry::Nothing
    } else {
        Entry::Something
    }
}

/// Removes the folders in `folder` that hold nothing, and the files that are nothing. Only empty
/// folders are removed, so what comes in at the same moment stays.
fn remove_nothing_in(folder: &Path) {
    let entries = std::fs::read_dir(platform::long_path(folder));
    for found in entries.into_iter().flatten().flatten() {
        let at = found.path();
        // Never what a link points to.
        let Ok(meta) = at.symlink_metadata() else {
            continue;
        };
        match entry(&found.file_name(), &meta) {
            Entry::Folder => {
                remove_nothing_in(&at);
                let _ = std::fs::remove_dir(&at);
            }
            Entry::Nothing => {
                let _ = std::fs::remove_file(&at);
            }
            Entry::Something => {}
        }
    }
}

/// Removes `folder` when nothing is in it ([`holds_nothing`]).
pub(super) fn remove_empty(folder: &Path) {
    if holds_nothing(folder, &[]).unwrap_or(false) {
        remove_nothing_in(folder);
        let _ = std::fs::remove_dir(platform::long_path(folder));
    }
}

/// Whether nothing that anybody misses is in `folder` but `names`: no more than folders that hold
/// nothing, the system's litter, and what a write of rondun that died half way left. One that isn't
/// there holds nothing.
fn holds_nothing(folder: &Path, names: &[&str]) -> Result<bool, FilesError> {
    let entries = match std::fs::read_dir(platform::long_path(folder)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e.into()),
    };
    for found in entries {
        let found = found?;
        let name = found.file_name();
        if names.iter().any(|n| name == **n) {
            continue;
        }
        let nothing = match entry(&name, &found.path().symlink_metadata()?) {
            Entry::Folder => holds_nothing(&found.path(), &[])?,
            Entry::Nothing => true,
            Entry::Something => false,
        };
        if !nothing {
            return Ok(false);
        }
    }
    Ok(true)
}
