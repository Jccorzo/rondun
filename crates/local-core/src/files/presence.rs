//! Whether a big file's bytes are on this machine (`rules::project_presence`): fetching a
//! version from the file storage into the folder, freeing a file's space here, and cancelling a
//! fetch.
//!
//! A file not here has no bytes in the folder and none in the blob folder; its row says
//! `disk = gone` with the team's newest as its base, so the scan, which only compares files it
//! saw on disk, never reads its absence as a delete. A fetch writes a part file beside the
//! target (`.<name>.rondun.part`, a name the scan ignores), resumes it after a break, checks its
//! SHA-256, and only then renames it into place. A file with changes not sent is never
//! replaced: it is moved aside by a rename first (`rules::project_presence::before_replacing`),
//! and sent as any new file. Free never touches a file with changes not sent, and never deletes
//! anything for the team.

use super::bucket::{self, BucketError};
use super::sync::{disk_path, remove_empty_parents, stat_of};
use super::{FilesError, lock_project};
use crate::net::{Reply, Server};
use api::project_media::ProjectFileLink;
use api::requests::One;
use rules::project_file as pf;
use rules::project_presence::{
    FetchFailure, Presence, Replace, TransferDirection, before_replacing,
};
use rules::{Code, Millis, Refusal};
use std::path::{Path, PathBuf};
use store::{FileRow, ProjectRow, Store, TransferStart};

/// The part file of a fetch into `at`: beside it, so the rename that puts it in place stays on
/// one filesystem.
pub fn part_path(at: &Path) -> PathBuf {
    let name = at
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    at.with_file_name(format!(".{name}.rondun.part"))
}

/// Whether a path in a project is a part file of a fetch.
pub fn is_part(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with('.') && name.ends_with(".rondun.part")
}

/// Ends a Free that a stop cut short (the row is `going`): the file is removed if it is still
/// what the row says, and the row moves to `not_here`. A file changed meanwhile stays; the scan
/// records it, and it is here again.
pub fn finish_free(store: &mut Store, folder: &Path, f: &FileRow) -> Result<(), FilesError> {
    let at = disk_path(folder, &f.path);
    let gone = std::fs::symlink_metadata(&at).is_err();
    let same = f.on_disk
        && bucket::still(
            &at,
            f.disk_size.unwrap_or_default(),
            f.disk_mtime_ns.unwrap_or_default(),
        );
    if same && !f.unsent() {
        std::fs::remove_file(&at)?;
        remove_empty_parents(folder, &at);
    }
    if (same || gone) && !f.unsent() {
        store.freed(&f.id, now())?;
    }
    Ok(())
}

fn now() -> Millis {
    crate::daemon::system_now()
}

/// Free: the file leaves this machine; the team keeps it. Refused, with the rule's sentence,
/// for a file with changes not sent.
pub fn free(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    id: &str,
) -> Result<FileRow, FilesError> {
    let folder = super::folder_of(folders, p);
    let _lock = lock_project(folders, &p.id)?;
    let f = store.free_asked(id)?;
    if f.presence == Some(Presence::Going) {
        finish_free(store, &folder, &f)?;
    }
    let f = store.file(id)?;
    if f.presence == Some(Presence::Going) {
        return Err(FilesError::Refused(Refusal::with_message(
            Code::Stale,
            "The file changed on disk; it stays. The next scan records it.",
        )));
    }
    Ok(f)
}

/// Cancel: a fetch stops, and its part file goes.
pub fn cancel(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    id: &str,
) -> Result<FileRow, FilesError> {
    let folder = super::folder_of(folders, p);
    let _lock = lock_project(folders, &p.id)?;
    let f = store.cancel_get(id)?;
    let _ = std::fs::remove_file(part_path(&disk_path(&folder, &f.path)));
    Ok(f)
}

/// Tells how far one big file's bytes are: its path, the bytes done, and its size.
pub type Progress = fn(&str, i64, i64);

/// How long one transfer may go on now, and who hears how far it is. What isn't done at `until`
/// goes on in a later pass from where it is.
#[derive(Clone, Copy, Debug)]
pub struct Moving {
    pub until: std::time::Instant,
    pub progress: Option<Progress>,
}

/// How one fetch ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    /// The version is in the folder.
    Done,
    /// Not now (no answer, a broken connection, the file in use): the next pass goes on from
    /// the part file.
    Later,
    /// For good: the bytes didn't match their SHA-256, or the version is gone. The folder is as
    /// it was.
    Failed,
    /// Cancelled, or the row moved on meanwhile.
    Dropped,
}

/// The file's row still wants the version `version` from the bucket.
fn still_wanted(f: &FileRow, version: i64) -> bool {
    match f.presence {
        Some(Presence::Coming) => f.base_version == version && !f.on_disk,
        Some(Presence::Here) => f.head_version == version && f.on_disk,
        _ => false,
    }
}

/// Fetches the newest version of a big file (`f.head_version`) from the file storage into the
/// folder: a file `coming`, or one here whose team version is newer.
pub async fn fetch_version(
    store: &mut Store,
    folders: &platform::Folders,
    server: &Server,
    team: &str,
    p: &ProjectRow,
    f: &FileRow,
    moving: Moving,
) -> Result<Fetched, FilesError> {
    let folder = super::folder_of(folders, p);
    let version = f.head_version;
    let (Some(sha), Some(total)) = (f.head_sha256.clone(), f.head_size) else {
        return Ok(Fetched::Later);
    };
    if !still_wanted(f, version) || pf::check_path(&f.path).is_err() {
        return Ok(Fetched::Dropped);
    }
    let at = disk_path(&folder, &f.path);
    let part = part_path(&at);
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A part file of this version from before goes on; any other starts again.
    let resumed = store
        .transfers()?
        .into_iter()
        .find(|t| t.file_id == f.id)
        .filter(|t| t.direction == TransferDirection::Getting && t.sha256 == sha);
    let mut held = match (&resumed, std::fs::metadata(&part)) {
        (Some(_), Ok(m)) => m.len().min(total.max(0) as u64),
        _ => 0,
    };
    store.transfer_started(
        &TransferStart {
            file: &f.id,
            direction: TransferDirection::Getting,
            version,
            sha256: &sha,
            total,
            done: held as i64,
        },
        now(),
    )?;
    let mut tries = 0;
    loop {
        tries += 1;
        let query = format!("version={version}");
        let reply: Reply<One<ProjectFileLink>> = server
            .route::<(), _>(
                "project_file_link",
                &[team, &p.id, &f.id],
                Some(&query),
                None,
            )
            .await;
        let link = match reply {
            Reply::Done { answer, .. } => answer.view,
            // The version is gone (`expired`: no longer kept), or isn't one to fetch: for good.
            Reply::Refused { body, .. }
                if matches!(
                    body.error.code.known(),
                    Some(Code::NotFound | Code::WrongState | Code::Expired)
                ) =>
            {
                let _ = std::fs::remove_file(&part);
                return failed(store, f, FetchFailure::Gone);
            }
            _ => return Ok(Fetched::Later),
        };
        if link.sha256.as_deref() != Some(sha.as_str()) || link.size != total {
            // The server says another version than the row: the next changes page tells which.
            return Ok(Fetched::Later);
        }
        let id = f.id.clone();
        let got = {
            let store = &mut *store;
            let range = (held, total as u64);
            bucket::get_range_into(server, &link.url, &part, range, moving.until, |n| {
                let _ = store.transfer_progress(&id, n as i64);
                if let Some(tell) = moving.progress {
                    tell(&f.path, n as i64, total);
                }
                // A Cancel meanwhile stops it.
                store.file(&id).is_ok_and(|r| still_wanted(&r, version))
            })
            .await
        };
        match got {
            Ok(n) => {
                held = n;
                break;
            }
            Err(BucketError::LinkRefused) if tries < 3 => {
                held = std::fs::metadata(&part).map_or(0, |m| m.len());
                continue;
            }
            Err(BucketError::Stopped) => {
                let _ = std::fs::remove_file(&part);
                return Ok(Fetched::Dropped);
            }
            // Its time in this pass ran out: the part file stays for the next.
            Err(BucketError::Late) => return Ok(Fetched::Later),
            Err(_) => return Ok(Fetched::Later),
        }
    }
    // The bytes are the version's, or nothing in the folder changes.
    let mtime = std::fs::metadata(&part)?;
    let check = {
        let part = part.clone();
        let mtime_ns = super::scan::mtime_ns(&mtime);
        tokio::task::spawn_blocking(move || bucket::hash_file(&part, held, mtime_ns))
            .await
            .map_err(|e| FilesError::Io(std::io::Error::other(e.to_string())))??
    };
    if held != total as u64 || check.as_deref() != Some(sha.as_str()) {
        let _ = std::fs::remove_file(&part);
        return failed(store, f, FetchFailure::BadBytes);
    }
    let _lock = lock_project(folders, &p.id)?;
    let f = store.file(&f.id)?;
    if !still_wanted(&f, version) {
        let _ = std::fs::remove_file(&part);
        store.transfer_ended(&f.id)?;
        return Ok(Fetched::Dropped);
    }
    let executable = f.executable;
    match f.presence {
        Some(Presence::Coming) => {
            if std::fs::symlink_metadata(&at).is_ok() {
                // A file appeared at the path meanwhile: the scan takes it as this machine's,
                // and the team's answer to it decides. The part stays for a later try.
                return Ok(Fetched::Later);
            }
            platform::replace_file_with(&at, &part)?;
            platform::set_executable(&at, executable)?;
            let stat = stat_of(&at, Some(sha.clone()), executable)?;
            store.arrived(&f.id, version, &stat, None, now())?;
        }
        _ => {
            let as_scanned = bucket::still(
                &at,
                f.disk_size.unwrap_or_default(),
                f.disk_mtime_ns.unwrap_or_default(),
            );
            // Changes not sent, or held back, exist only in the folder: they move aside by a
            // rename that never replaces another file, never lost.
            let held = f.sync == rules::project_file::FileSync::HeldBack;
            let moved =
                before_replacing(f.unsent() || held || !as_scanned) == Replace::MoveAsideFirst;
            if moved {
                let taken = |path: &str| folder.join(path).symlink_metadata().is_ok();
                let aside = pf::conflict_path(&f.path, "this machine", now(), taken);
                if let Err(e) = platform::move_file(&at, &disk_path(&folder, &aside)) {
                    if platform::is_busy(&e) {
                        return Ok(Fetched::Later);
                    }
                    return Err(e.into());
                }
            }
            if let Err(e) = platform::replace_file_with(&at, &part) {
                if platform::is_busy(&e) {
                    return Ok(Fetched::Later);
                }
                return Err(e.into());
            }
            platform::set_executable(&at, executable)?;
            let stat = stat_of(&at, Some(sha.clone()), executable)?;
            // The path holds the team's version now. A file moved aside is a new file of this
            // machine's, which the scan finds at its own path: this one is not sent again.
            if moved || (as_scanned && !f.unsent()) {
                store.pulled(&f.id, version, Some(&sha), Some(&stat), None, now())?;
            }
        }
    }
    store.transfer_ended(&f.id)?;
    Ok(Fetched::Done)
}

/// The fetch of the row's newest version failed for good: the store keeps why, so the version
/// isn't fetched by itself again (`rules::project_presence::fetches_again_by_itself`).
fn failed(store: &mut Store, f: &FileRow, why: FetchFailure) -> Result<Fetched, FilesError> {
    store.fetch_failed(&f.id, f.head_version, why)?;
    Ok(Fetched::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_file_sits_beside_its_target_under_a_name_the_scan_ignores() {
        let part = part_path(Path::new("/p/media/clip.mp4"));
        assert_eq!(part, Path::new("/p/media/.clip.mp4.rondun.part"));
        assert!(pf::ignored("media/.clip.mp4.rondun.part"));
        assert!(is_part("media/.clip.mp4.rondun.part"));
        assert!(!is_part("media/clip.mp4"));
    }
}
