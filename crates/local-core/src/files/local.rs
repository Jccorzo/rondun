//! Writes made on this machine without the core: a tool's write and a session's saved plan
//! (plan 07, 4.4 and 7.4). Each takes the project's lock, checks the disk against what the
//! caller saw, keeps the new bytes in the blob folder, replaces the file whole, and records the
//! change in one transaction. The core sends it later.

use super::blobs::{Blobs, sha256_hex};
use super::{FilesError, folder_of, locked, ready_folder};
use rules::project_file::{self as pf, HeldBack, VersionSource};
use rules::{Code, Millis, Refusal};
use std::path::{Path, PathBuf};
use store::{DiskChange, DiskStat, FileRow, ProjectRow, Store};

/// Who made a write: a tool (`tool`), a saved plan (`plan`) or the folder (`folder`).
pub type MadeBy = VersionSource;

/// The sentence for a write that a person's edit raced: nothing was written.
pub const STALE_WRITE: &str = "The file changed since you read it (or you didn't read it). \
Read it again, merge your change, and write with the new `seen`.";

/// Why a write that a person asked for was refused. [`STALE_WRITE`] speaks to an agent that sent
/// the whole text, so a person gets the sentence of the code.
pub(super) fn told_to_a_person(e: FilesError) -> FilesError {
    match e {
        FilesError::Refused(r) if r.code == Code::Stale => Refusal::new(Code::Stale).into(),
        e => e,
    }
}

/// The sentence for a change of a file that a shortcut brought here.
pub(super) const READ_ONLY_HERE: &str = "This file is from another project: read only here.";

/// The sentence for a change of a file with [`pf::FileSync::Conflict`].
pub(super) const IN_CONFLICT: &str =
    "This file's two versions are being put in place. Try again in a moment.";

/// Where a session's plan was saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedPlan {
    pub project: String,
    pub file: String,
    /// The path in the project, such as `personal/plans/2026-12-13-42-add-csv-export.md`.
    pub path: String,
    /// The file on this machine.
    pub full_path: PathBuf,
}

fn bad(message: impl Into<String>) -> FilesError {
    FilesError::Refused(Refusal::with_message(Code::BadInput, message))
}

/// Creates or replaces one file of `project` with `text` (plan 07, 4.4). `seen` must be the
/// SHA-256 of what is on disk now (`None`: no file there), else `stale` and nothing is written.
/// Text that holds a secret is written, and held back from the team. The caller pokes the core.
#[allow(clippy::too_many_arguments)]
pub fn write_text(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    path: &str,
    text: &str,
    seen: Option<&str>,
    made_by: MadeBy,
    session: Option<&str>,
    now: Millis,
) -> Result<FileRow, FilesError> {
    write_bytes(
        store,
        folders,
        project,
        path,
        text.as_bytes(),
        seen,
        made_by,
        session,
        now,
    )
}

/// [`write_text`] for any bytes: a version restored from the history may be binary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn write_bytes(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    path: &str,
    bytes: &[u8],
    seen: Option<&str>,
    made_by: MadeBy,
    session: Option<&str>,
    now: Millis,
) -> Result<FileRow, FilesError> {
    let nothing = |_: &mut Store, _: &ProjectRow| Ok(());
    write_after(
        store, folders, project, path, bytes, seen, made_by, session, now, nothing,
    )
    .map(|(row, ())| row)
}

/// [`write_bytes`] for a file that a person makes or brings here: a shared plan takes no name of a
/// private one (`order::names_no_private`).
#[allow(clippy::too_many_arguments)]
pub(super) fn write_of_person(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    path: &str,
    bytes: &[u8],
    seen: Option<&str>,
    made_by: MadeBy,
    now: Millis,
) -> Result<FileRow, FilesError> {
    let may = |store: &mut Store, p: &ProjectRow| {
        super::order::names_no_private(store, folders, p, path, &String::from_utf8_lossy(bytes))
    };
    write_after(
        store, folders, project, path, bytes, seen, made_by, None, now, may,
    )
    .map(|(row, ())| row)
}

/// [`write_bytes`] for an agent, with what it is told of the order in a plan's text
/// (`order::told`).
#[allow(clippy::too_many_arguments)]
pub(super) fn write_of_agent(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    path: &str,
    bytes: &[u8],
    seen: Option<&str>,
    made_by: MadeBy,
    session: Option<&str>,
    now: Millis,
) -> Result<(FileRow, Vec<String>), FilesError> {
    let told = |store: &mut Store, p: &ProjectRow| {
        super::order::told(store, folders, p, path, &String::from_utf8_lossy(bytes))
    };
    write_after(
        store, folders, project, path, bytes, seen, made_by, session, now, told,
    )
}

/// Writes under the project's lock, after `first`, which may refuse.
#[allow(clippy::too_many_arguments)]
fn write_after<T>(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    path: &str,
    bytes: &[u8],
    seen: Option<&str>,
    made_by: MadeBy,
    session: Option<&str>,
    now: Millis,
    first: impl FnOnce(&mut Store, &ProjectRow) -> Result<T, FilesError>,
) -> Result<(FileRow, T), FilesError> {
    // A file that a scan found has the name its person gave it, also one that Windows can't hold.
    let there = store.file_at(project, path)?.is_some_and(|f| f.on_disk);
    if !there {
        pf::check_path(path)?;
    }
    if pf::ignored(path) {
        return Err(bad(format!(
            "{path} is a name rondun never keeps (an editor's or a system's file)."
        )));
    }
    check_size(bytes.len())?;
    let written = {
        let held = locked(store, folders, project)?;
        let first = first(store, &held.1)?;
        let row = write_locked(
            store, folders, &held, path, bytes, seen, made_by, session, now,
        )?;
        (row, first)
    };
    let _ = super::mirror::sync_project_mirrors(store, folders, project);
    Ok(written)
}

/// The size of a whole file that is read and written here.
pub(super) fn check_size(bytes: usize) -> Result<(), FilesError> {
    if bytes > pf::MAX_FILE_BYTES {
        return Err(bad(
            "The text is over 1 MiB: project files are at most 1 MiB.",
        ));
    }
    Ok(())
}

/// [`write_bytes`] for a caller that has the project's lock, from [`locked`], and has checked the
/// path and the size. The caller brings the mirrors up to date once it has let go of the lock.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_locked(
    store: &mut Store,
    folders: &platform::Folders,
    (_lock, p): &(platform::FileLock, ProjectRow),
    path: &str,
    bytes: &[u8],
    seen: Option<&str>,
    made_by: MadeBy,
    session: Option<&str>,
    now: Millis,
) -> Result<FileRow, FilesError> {
    let project = p.id.as_str();
    if p.read_only {
        return Err(FilesError::Refused(Refusal::with_message(
            Code::NotAllowed,
            "A shortcut is read only. Write in this repository's project.",
        )));
    }
    let folder = folder_of(folders, p);
    ready_folder(store, p, &folder)?;
    let row = store.file_at(project, path)?;
    // On a disk that ignores case, the file keeps the name it has.
    let path = match &row {
        Some(r) if r.on_disk && pf::path_key(&r.path) == pf::path_key(path) => r.path.clone(),
        _ => path.to_owned(),
    };
    let disk = folder.join(&path);
    let long = platform::long_path(&disk);
    let blobs = Blobs::new(folders);
    let meta = match std::fs::symlink_metadata(&long) {
        Ok(m) if m.is_file() => Some(m),
        Ok(_) => return Err(bad(format!("{path} isn't a plain file."))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let meta_is_there = meta.is_some();
    // A big file in the folder is never read whole: it is hashed as a stream, and replaced
    // only when the team has its bytes (I1). A file not on this machine is seen by its
    // version's SHA-256.
    let (now_sha, on_disk) = match meta {
        None => {
            let away = row
                .as_ref()
                .filter(|r| !r.on_disk && r.presence.is_some() && !r.head_deleted);
            (away.and_then(|r| r.head_sha256.clone()), None)
        }
        Some(m) if m.len() as usize <= pf::MAX_FILE_BYTES => {
            let bytes = std::fs::read(&long)?;
            (Some(sha256_hex(&bytes)), Some((bytes, m)))
        }
        Some(m) => {
            let (size, mtime) = (m.len() as i64, super::scan::mtime_ns(&m));
            let as_recorded = row.as_ref().is_some_and(|r| {
                r.on_disk
                    && r.disk_sha256.is_some()
                    && r.disk_size == Some(size)
                    && r.disk_mtime_ns == Some(mtime)
            });
            let now_sha = if as_recorded {
                row.as_ref().and_then(|r| r.disk_sha256.clone())
            } else {
                super::bucket::hash_file(&disk, size as u64, mtime)?
            };
            if now_sha.is_some()
                && now_sha.as_deref() == seen
                && (!as_recorded || row.as_ref().is_some_and(FileRow::unsent))
            {
                return Err(FilesError::Refused(Refusal::with_message(
                    Code::WrongState,
                    super::put::BIG_UNSENT,
                )));
            }
            (now_sha, None)
        }
    };
    if now_sha.as_deref() != seen {
        return Err(FilesError::Refused(Refusal::with_message(
            Code::Stale,
            STALE_WRITE,
        )));
    }
    let executable = row.as_ref().is_some_and(|r| r.executable);
    // What is on disk now, if the scan hasn't seen it yet: recorded first, so it is in the
    // history and the blob folder before it is replaced (I1).
    let mut recorded = row.as_ref().and_then(|r| r.disk_sha256.clone());
    if let Some((bytes, meta)) = &on_disk
        && recorded != now_sha
        && bytes.len() <= pf::MAX_FILE_BYTES
    {
        blobs.put(bytes)?;
        store.record_change(
            &DiskChange {
                project: project.to_owned(),
                path: path.clone(),
                new_id: uuid::Uuid::new_v4().to_string(),
                content: Some(DiskStat {
                    sha256: now_sha.clone(),
                    size: bytes.len() as i64,
                    mtime_ns: super::scan::mtime_ns(meta),
                    executable: platform::is_executable(meta).unwrap_or(executable),
                }),
                seen: recorded.clone(),
                made_by: VersionSource::Folder,
                session: None,
            },
            now,
        )?;
        recorded = now_sha.clone();
    }
    let sha = blobs.put(bytes)?;
    if let Some(parent) = long.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let old = on_disk.as_ref().map(|(bytes, _)| bytes.as_slice());
    // A big file was read as a stream, and the team has its bytes.
    let is_big = old.is_none() && meta_is_there;
    if is_big {
        platform::replace_file(&long, bytes)?;
    } else if !platform::replace_file_if(&long, bytes, |there| holds(there, old))? {
        // An editor or a tool that takes no lock of rondun saved it since it was read above.
        return Err(FilesError::Refused(Refusal::with_message(
            Code::Stale,
            STALE_WRITE,
        )));
    }
    let mut record = || -> Result<FileRow, FilesError> {
        let meta = std::fs::symlink_metadata(&long)?;
        // Somebody may have saved it since. With the date of their text, this one would hide theirs
        // from the scans that go by the date.
        let is_ours = holds(&long, Some(bytes)).unwrap_or(false);
        let mtime_ns = if is_ours {
            super::scan::mtime_ns(&meta)
        } else {
            0
        };
        let written = store.record_change(
            &DiskChange {
                project: project.to_owned(),
                path: path.clone(),
                new_id: uuid::Uuid::new_v4().to_string(),
                content: Some(DiskStat {
                    sha256: Some(sha.clone()),
                    size: bytes.len() as i64,
                    mtime_ns,
                    executable,
                }),
                seen: recorded.clone(),
                made_by,
                session: session.map(str::to_owned),
            },
            now,
        )?;
        Ok(written)
    };
    let written = match record() {
        Ok(written) => written,
        // Whoever asked is told that nothing was saved, so nothing is.
        Err(e) if !is_big => {
            let _ = put_back(&long, old, bytes);
            return Err(e);
        }
        Err(e) => return Err(e),
    };
    let row = hold_secret(store, written, &path, bytes)?;
    if let Some(session_id) = session {
        let source = match made_by {
            VersionSource::Plan => "Saved plan",
            VersionSource::Tool => "MCP write",
            VersionSource::Folder => "File write",
            VersionSource::Team => "Team sync",
        };
        let _ = store.record_session_access(session_id, project, &row.path, "write", source, now);
    }
    Ok(row)
}

/// Whether the file at `at` holds these bytes; `None`: whether no file is there.
fn holds(at: &Path, bytes: Option<&[u8]>) -> std::io::Result<bool> {
    match std::fs::read(at) {
        Ok(there) => Ok(bytes == Some(there.as_slice())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(bytes.is_none()),
        Err(e) => Err(e),
    }
}

/// Gives a file its `old` bytes again, or takes it away when there were none, while it still holds
/// the `new` ones.
fn put_back(at: &Path, old: Option<&[u8]>, new: &[u8]) -> std::io::Result<()> {
    let still = |there: &Path| holds(there, Some(new));
    match old {
        Some(old) => platform::replace_file_if(at, old, still)?,
        None => platform::remove_file_if(at, still)?,
    };
    Ok(())
}

/// Holds a pending file back when its name or its bytes hold a secret (plan 07, 9.2), so the
/// writer learns it at once. The send checks again before every send.
pub(crate) fn hold_secret(
    store: &mut Store,
    row: FileRow,
    path: &str,
    bytes: &[u8],
) -> Result<FileRow, FilesError> {
    if row.write_id.is_some() || row.sync != pf::FileSync::Pending {
        return Ok(row);
    }
    let why = if checkpoint::redact::always_left_out(path).is_some() {
        HeldBack::SecretFile
    } else if checkpoint::redact::Redactor::new()
        .holds_secret(&String::from_utf8_lossy(bytes))
        .is_some()
    {
        HeldBack::Secret
    } else {
        return Ok(row);
    };
    Ok(store.hold(&row.id, why)?)
}

/// Writes this session's plan into its repository's project folder, as one personal file
/// (plan 07, 7.4). Does nothing when the text equals what was saved last, whoever changed the file
/// since: the session has nothing new to say. A saved plan someone else edited is never
/// overwritten: the session's next change of it goes on in a new file, `…-2.md`. Nor is one that
/// went on in another session by a link: that session works on it.
pub fn save_session_plan(
    store: &mut Store,
    folders: &platform::Folders,
    session: &str,
    text: &str,
    now: Millis,
) -> Result<Option<SavedPlan>, FilesError> {
    let s = store.session(session, now)?;
    let project = super::project_of_repository(store, folders, &s.repository_id, now)?;
    let folder = folder_of(folders, &project);
    let sha = sha256_hex(text.as_bytes());
    let mut path = None;
    // The plans that this text goes on from in a new file: each one's path, and what was saved.
    let mut goes_on_from = Vec::new();
    let plan = store.session_plan_file(&s.id)?;
    if plan.is_none() {
        // A conversation opened again: the tool's transcript still holds what was planned before.
        for f in store.earlier_plan_files(&s.id)? {
            if last_saved(store, folders, &f)?.is_some_and(|old| is_same_plan(&old, text)) {
                return Ok(None);
            }
            goes_on_from.push((f.path, None));
        }
    }
    if let Some(f) = plan {
        let last = store
            .versions(&f.id)?
            .into_iter()
            .find(|v| v.made_by == VersionSource::Plan)
            .and_then(|v| v.sha256);
        let disk = std::fs::read(platform::long_path(&folder.join(&f.path)))
            .ok()
            .map(|b| sha256_hex(&b));
        if disk.is_some() && last.as_deref() == Some(sha.as_str()) {
            return Ok(None);
        }
        if disk.is_some() && disk == last && !went_on_elsewhere(store, &s.id, &f.id, now)? {
            let row = write_text(
                store,
                folders,
                &project.id,
                &f.path,
                text,
                disk.as_deref(),
                VersionSource::Plan,
                Some(&s.id),
                now,
            )?;
            return Ok(Some(saved(&folder, &project.id, row)));
        }
        // The person edited it, or removed it, or it went on in another session: the plan goes
        // on in a new file.
        path = Some(next_free(store, &project.id, &f.path, &folder)?);
        goes_on_from.push((f.path, last));
    }
    let path = match path {
        Some(p) => p,
        None => {
            let date = &pf::utc_minute(s.started_at)[..10];
            let name = match store.held_claim(&s.id, now)? {
                Some(c) => {
                    let item = store.item(&c.item_id, now)?;
                    pf::item_plan_name(item.number, &item.title)
                }
                None => s.handle.clone(),
            };
            let mut p = pf::plan_path(date, &name);
            if store.file_at(&project.id, &p)?.is_some() || folder.join(&p).exists() {
                p = format!("{}-{}.md", p.trim_end_matches(".md"), s.handle);
            }
            if store.file_at(&project.id, &p)?.is_some() || folder.join(&p).exists() {
                p = next_free(store, &project.id, &p, &folder)?;
            }
            p
        }
    };
    // When a plan waits for a person's yes, so does the file it goes on in.
    for (from, was) in &goes_on_from {
        let text = (text.len() as i64, Some(sha.as_str()));
        store.wait_along(&project.id, from, was.as_deref(), &[text])?;
    }
    let row = write_text(
        store,
        folders,
        &project.id,
        &path,
        text,
        None,
        VersionSource::Plan,
        Some(&s.id),
        now,
    )?;
    store.set_session_plan_file(&s.id, &row.id)?;
    Ok(Some(saved(&folder, &project.id, row)))
}

/// Whether a link took this plan from the session to another one, and none brought it back.
fn went_on_elsewhere(
    store: &mut Store,
    session: &str,
    file: &str,
    now: Millis,
) -> Result<bool, FilesError> {
    let links = store.session_links(now)?;
    // A link of an earlier stop: the plan came back with its session.
    let left = |l: &store::LinkRow| {
        l.from.id == session && l.back_at.is_none() && l.plan_file.as_deref() == Some(file)
    };
    if !links.iter().any(left) {
        return Ok(false);
    }
    let came = store.linked_plans(session)?;
    let last = came.iter().find(|plan| !plan.went_back);
    Ok(last.is_none_or(|plan| plan.file != file))
}

/// The text of a plan's file as a session saved it last.
fn last_saved(
    store: &mut Store,
    folders: &platform::Folders,
    file: &FileRow,
) -> Result<Option<String>, FilesError> {
    let mut versions = store.versions(&file.id)?.into_iter();
    let last = versions.find(|v| v.made_by == VersionSource::Plan);
    let bytes = last
        .and_then(|v| v.sha256)
        .and_then(|sha| Blobs::new(folders).get(&sha).ok());
    Ok(bytes.and_then(|b| String::from_utf8(b).ok()))
}

/// Whether two saved plans say the same: all but the line that names the session, its item and
/// the time (`checkpoint::session_plan::render`).
fn is_same_plan(a: &str, b: &str) -> bool {
    let said = |text: &str| -> Vec<String> {
        let lines = text.lines().filter(|l| !l.starts_with("Session s_"));
        lines.map(str::to_owned).collect()
    };
    said(a) == said(b)
}

fn saved(folder: &Path, project: &str, row: FileRow) -> SavedPlan {
    SavedPlan {
        project: project.to_owned(),
        full_path: folder.join(&row.path),
        file: row.id,
        path: row.path,
    }
}

/// `a.md` → the first of `a-2.md`, `a-3.md`… that no file has, here or on disk.
fn next_free(
    store: &mut Store,
    project: &str,
    path: &str,
    folder: &Path,
) -> Result<String, FilesError> {
    let stem = path.trim_end_matches(".md");
    // A path already ending in `-<n>` goes on from n.
    let (base, from) = match stem.rsplit_once('-') {
        Some((b, n)) if n.parse::<u32>().is_ok_and(|n| n >= 2) => {
            (b, n.parse::<u32>().unwrap_or(2) + 1)
        }
        _ => (stem, 2),
    };
    for n in from.. {
        let p = format!("{base}-{n}.md");
        if store.file_at(project, &p)?.is_none() && !folder.join(&p).exists() {
            return Ok(p);
        }
    }
    unreachable!("a free name is always found")
}

/// The sentence for a file the person asked to delete that changed on disk since they saw it.
pub const STALE_DELETE: &str = "This file changed since you saw it. It was not deleted.";

/// Deletes several files of `project` from its folder, as a person deleting them on disk would
/// (`local_project_files_delete`): each is removed and its delete recorded, under the project's
/// lock, and the core sends the deletes to the team. The sending loop is then the one writer of
/// the team's files from this machine, so a delete never races it: a write already on its way is
/// sent first, and a team version made meanwhile makes the delete `stale` and comes back
/// (plan 07, 5.5). Each file is deleted or refused on its own:
///
/// - the disk must hold what the person saw (`seen`, or for a file over 1 MiB the size and time
///   the scan read), else `stale` and the file stays: an edit not scanned yet is never lost;
/// - a file already gone from the folder answers as it is now, so asking again after no answer
///   deletes nothing twice;
/// - a file of a shortcut is read only, and a file whose two versions are being put in place
///   waits for that.
///
/// The caller pokes the core.
pub fn delete_files(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    files: &[(String, Option<String>)],
    now: Millis,
) -> Result<Vec<DeleteOutcome>, FilesError> {
    let ids: Vec<&str> = files.iter().map(|(id, _)| id.as_str()).collect();
    pf::check_delete_many(&ids)?;
    let mut out = Vec::with_capacity(files.len());
    {
        let (_lock, p) = locked(store, folders, project)?;
        if p.read_only {
            return Err(FilesError::Refused(Refusal::with_message(
                Code::NotAllowed,
                "A shortcut is read only. Delete in this repository's project.",
            )));
        }
        let folder = folder_of(folders, &p);
        ready_folder(store, &p, &folder)?;
        for (id, seen) in files {
            let one = delete_one(store, &folder, project, id, seen.as_deref(), now);
            out.push((id.clone(), one));
        }
    }
    let _ = super::mirror::sync_project_mirrors(store, folders, project);
    Ok(out)
}

/// One file asked of [`delete_files`]: its id, and its row as deleted or why it stays.
pub type DeleteOutcome = (String, Result<FileRow, FilesError>);

/// One file of [`delete_files`]; the caller holds the project's lock.
fn delete_one(
    store: &mut Store,
    folder: &Path,
    project: &str,
    id: &str,
    seen: Option<&str>,
    now: Millis,
) -> Result<FileRow, FilesError> {
    let refused = |code, message: &str| FilesError::Refused(Refusal::with_message(code, message));
    let row = store
        .file(id)
        .ok()
        .filter(|r| r.project_id == project)
        .ok_or_else(|| refused(Code::NotFound, "No such file in this project."))?;
    if row.held == Some(HeldBack::ReadOnly) {
        return Err(refused(Code::NotAllowed, READ_ONLY_HERE));
    }
    if row.sync == rules::project_file::FileSync::Conflict {
        return Err(refused(Code::WrongState, IN_CONFLICT));
    }
    let disk = folder.join(&row.path);
    let long = platform::long_path(&disk);
    let meta = match std::fs::symlink_metadata(&long) {
        Ok(m) if m.is_file() => Some(m),
        Ok(_) => return Err(bad(format!("{} isn't a plain file.", row.path))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if row.disk_sha256.as_deref() != seen && row.on_disk {
        return Err(refused(Code::Stale, STALE_DELETE));
    }
    if let Some(meta) = &meta {
        // What the person saw must be what is there now: an edit the scan hasn't read yet
        // stays, and is sent.
        let same = match seen {
            Some(sha) => sha256_hex(&std::fs::read(&long)?) == sha,
            None => {
                row.disk_size == Some(meta.len() as i64)
                    && row.disk_mtime_ns == Some(super::scan::mtime_ns(meta))
            }
        };
        if !same || !row.on_disk {
            return Err(refused(Code::Stale, STALE_DELETE));
        }
        std::fs::remove_file(&long)?;
        super::sync::remove_empty_parents(folder, &disk);
    }
    if !row.on_disk {
        // Asked again after no answer, or gone already: nothing more to record.
        return Ok(row);
    }
    Ok(store.record_change(
        &DiskChange {
            project: project.to_owned(),
            path: row.path.clone(),
            new_id: uuid::Uuid::new_v4().to_string(),
            content: None,
            seen: row.disk_sha256.clone(),
            made_by: VersionSource::Folder,
            session: None,
        },
        now,
    )?)
}
