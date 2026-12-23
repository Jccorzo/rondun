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
//!
//! It is so until another repository without an address is made in the folder: its events carry the
//! folder's key again. So each time that key is used, and at each round of the core, the git data
//! is compared again ([`still_the_same`]), before anybody is told a folder of the first one or a
//! file goes to its project.

use super::{FilesError, LOCK_WAIT, locked_within, mirror};
use crate::repo_scan::{self, GitData};
use rules::Millis;
use std::path::Path;
use store::{Former, Store};

/// How far apart the time of a file and the time of an event may be that are the same moment: some
/// file systems keep whole seconds.
const SAME_MOMENT: Millis = Millis(1_000);

/// Whether the git data that is in the folder now was there when rondun saw the repository
/// without an address. What was noted then decides. From before that was noted: data that is
/// older than the first look, wasn't cloned (a clone has an address from the start), and doesn't
/// show that it had an address already when rondun last saw a repository without one.
fn is_the_same(former: &Former, git: &GitData) -> bool {
    let last_without = former.last_seen_at - SAME_MOMENT;
    match former.git_made_at {
        Some(then) => then == git.made_at,
        None => {
            !git.cloned
                && Millis(git.made_at / 1_000_000) <= former.first_seen_at
                && !repo_scan::had_a_remote_before(Path::new(&former.folder), last_without)
        }
    }
}

/// Before anything is done for `repository`, or for its folder's key: whether the folder still
/// holds the repository that got an address ([`Store::became`]). When another one is there, also
/// without an address, `repository` is that one from now on ([`Store::is_another`]).
pub(super) fn still_the_same(store: &mut Store, repository: &str) -> Result<(), FilesError> {
    let row = store.repository(repository, Millis::ZERO)?;
    let (Some(folder), Some(_)) = (row.root_key.strip_prefix("path:"), &row.became) else {
        return Ok(());
    };
    let root = Path::new(folder);
    // Nothing is there, or a repository with an address: that has a key of its own.
    if repo_scan::find_git(root).is_none_or(|g| g.root != root || g.root_key != row.root_key) {
        return Ok(());
    }
    let made_at = repo_scan::git_data(root).map(|git| git.made_at);
    let is_known = match made_at {
        Some(at) => store.is_its_git_data(repository, at)?,
        None => false,
    };
    if !is_known {
        // The key has `/` on every system, the list of checkouts the system's own separator.
        let folder: std::path::PathBuf = root.components().collect();
        let folder = folder.to_string_lossy();
        store.is_another(repository, &folder, made_at, super::sync::now())?;
    }
    Ok(())
}

/// [`still_the_same`] for the repository an event names by its key, before the event is kept.
pub fn before_an_event(store: &mut Store, root_key: &str) -> Result<(), FilesError> {
    if !root_key.starts_with("path:") {
        return Ok(());
    }
    match store.repository_by_key(root_key, Millis::ZERO)? {
        Some(row) if row.became.is_some() => still_the_same(store, &row.id),
        _ => Ok(()),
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
            // Noted first: what is there later is compared with it.
            store.git_made_at(&former.repository, &former.folder, git.made_at)?;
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

/// The core's step: every such repository, whether it is one still, and their projects. Returns the
/// ids of the projects that changed.
pub(crate) fn settle(
    store: &mut Store,
    folders: &platform::Folders,
) -> Result<Vec<String>, FilesError> {
    for repository in store.known_twice()? {
        still_the_same(store, &repository)?;
    }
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
