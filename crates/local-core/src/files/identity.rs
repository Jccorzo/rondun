//! One repository that rondun knows under two keys.
//!
//! A repository without a remote is known by its folder (`path:…`). Once it gets one, its events
//! carry the address (`github.com/owner/name`), and that is another repository for the store and
//! for the team's server, whose rows can't be merged. It has to be one project all the same: the
//! person sees one repository, and its agents one folder.
//!
//! That the two are the same is found out from the git data in the folder ([`is_the_same`]), never
//! from a name: a folder can hold another repository of the same name today. Then the store brings
//! their projects together (`rules::project::one_project`).

use super::{FilesError, LOCK_WAIT, locked_within, mirror};
use crate::repo_scan::{self, GitData};
use rules::Millis;
use std::path::Path;
use store::{Former, Store};

/// Whether the git data that is in the folder now was there when rondun saw the repository
/// without an address. What was noted then decides; from before that was noted, data that is
/// older than the first look and wasn't cloned (a clone has an address from the start).
fn is_the_same(former: &Former, git: &GitData) -> bool {
    match former.git_made_at {
        Some(then) => then == git.made_at,
        None => !git.cloned && Millis(git.made_at / 1_000_000) <= former.first_seen_at,
    }
}

/// Finds out which repositories without an address have one now, among all of them or for the one
/// `named` alone. What tells it later is noted while they have none.
fn find_out(store: &mut Store, named: Option<&store::RepositoryRow>) -> Result<(), FilesError> {
    for former in store.formers()? {
        let folder = Path::new(&former.folder);
        if !folder.is_dir() {
            continue;
        }
        let Some(found) = repo_scan::find_git(folder).filter(|g| g.root == folder) else {
            continue;
        };
        let Some(git) = repo_scan::git_data(folder) else {
            continue;
        };
        if found.root_key == former.root_key {
            if former.git_made_at.is_none() && !git.cloned {
                store.git_made_at(&former.repository, &former.folder, git.made_at)?;
            }
            continue;
        }
        if found.root_key.starts_with("path:")
            || named.is_some_and(|r| r.root_key != found.root_key)
            || !is_the_same(&former, &git)
        {
            continue;
        }
        if let Some(now) = store.repository_by_key(&found.root_key, Millis::ZERO)? {
            store.became(&former.repository, &now.id)?;
        }
    }
    Ok(())
}

/// Before `repository` gets a project: whether it has one under the key it had before, which the
/// store then gives it.
pub(super) fn before_a_project(store: &mut Store, repository: &str) -> Result<(), FilesError> {
    let row = store.repository(repository, Millis::ZERO)?;
    if row.root_key.starts_with("path:") || row.root_key.starts_with("folder:") {
        return Ok(());
    }
    find_out(store, Some(&row))
}

/// The core's step: every such repository, and their projects. Returns the ids of the projects
/// that changed.
pub(crate) fn settle(
    store: &mut Store,
    folders: &platform::Folders,
) -> Result<Vec<String>, FilesError> {
    find_out(store, None)?;
    let mut changed = Vec::new();
    let mut failed = None;
    for former in store.in_two_projects()? {
        match bring_together(store, folders, &former) {
            Ok(ids) => changed.extend(ids),
            // The others go on; this one is tried again at the next round.
            Err(e) => failed = failed.or(Some(e)),
        }
    }
    match failed {
        Some(e) if changed.is_empty() => Err(e),
        _ => Ok(changed),
    }
}

fn bring_together(
    store: &mut Store,
    folders: &platform::Folders,
    former: &str,
) -> Result<Vec<String>, FilesError> {
    let now = store.repository(former, Millis::ZERO)?.became;
    let mut ids = Vec::new();
    for repository in [Some(former.to_owned()), now].into_iter().flatten() {
        ids.extend(store.project_of(&repository)?.map(|p| p.id));
    }
    // In one order everywhere, so two programs never wait for each other.
    ids.sort();
    let mut locks = Vec::new();
    let mut with_files = Vec::new();
    for id in &ids {
        let (lock, p) = locked_within(store, folders, id, LOCK_WAIT)?;
        if mirror::has_files(store, folders, &p)? {
            with_files.push(p.id);
        }
        locks.push(lock);
    }
    if !store.bring_together(former, &|p| with_files.contains(&p.id))? {
        ids.clear();
    }
    Ok(ids)
}
