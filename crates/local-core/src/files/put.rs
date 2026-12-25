//! Saving a file from anywhere on this machine into a project (`local_project_file_put`), any
//! size up to [`pf::TOP_FILE_BYTES`]. A file up to 1 MiB is written as any tool's write. A
//! bigger one is copied as a stream into a part file beside its place, hashed while it is
//! copied, and put in place by a rename; the core sends it in an upload. The copy is made
//! without holding the store, so a long copy never stops the core; only the last step, which
//! checks what is in the folder and records the change, holds it.
//!
//! A file in the folder is replaced only when it is what the caller saw (`seen`), and only when
//! its bytes are kept somewhere else (I1): in the blob folder for a file up to 1 MiB, with the
//! team for a big file already sent. A big file with changes not sent is never replaced.

use super::blobs::{Blobs, sha256_hex};
use super::local::{STALE_WRITE, hold_secret, write_of_agent, write_of_person};
use super::{FilesError, bucket, folder_of, locked, ready_folder};
use api::project_media::LocalFilePut;
use rules::project_file::{self as pf, VersionSource};
use rules::{Code, Millis, Refusal};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use store::{DiskChange, DiskStat, FileRow, Store};

/// The sentence for a big file in the folder whose changes aren't sent: its bytes are only here.
pub const BIG_UNSENT: &str = "The file in the folder has changes not sent to the team, and \
it is too big to keep a copy of. It stays as it is. Try again once rondun has sent it.";

fn bad(message: impl Into<String>) -> FilesError {
    FilesError::Refused(Refusal::with_message(Code::BadInput, message))
}

/// A put whose file is checked and whose place in the project is known.
#[derive(Debug)]
pub struct Planned {
    pub project: String,
    pub path: String,
    pub from: PathBuf,
    /// The size of `from` when it was checked.
    pub size: u64,
    /// Where the copy is written before it takes its place.
    pub part: PathBuf,
}

/// A big file copied into its part file.
#[derive(Debug)]
pub struct Copied {
    pub sha256: String,
    pub size: u64,
}

/// What a put does next.
#[derive(Debug)]
pub enum Put {
    /// A file up to 1 MiB: written already.
    Done(Box<FileRow>),
    /// A big file: to copy without the store, then [`finish`].
    Copy(Planned),
}

/// The part file of a put into `at`: beside it, and apart from a fetch's.
fn part_of(at: &Path) -> PathBuf {
    let name = at
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    at.with_file_name(format!(".{name}.{}.rondun.part", uuid::Uuid::new_v4()))
}

/// The file to put, as [`source`] found it.
#[derive(Debug)]
pub enum Source {
    /// Up to 1 MiB: its bytes.
    Small(Vec<u8>),
    /// A bigger one, with its size.
    Big(u64),
}

/// Before the first step, and without the store: checks the path and the file, which may be
/// anywhere on this machine and take its time to open.
pub fn source(body: &LocalFilePut) -> Result<Source, FilesError> {
    pf::check_path(&body.path)?;
    if pf::ignored(&body.path) {
        return Err(bad(format!(
            "{} is a name rondun never keeps (an editor's or a system's file).",
            body.path
        )));
    }
    let from = PathBuf::from(&body.from);
    if !from.is_absolute() {
        return Err(bad("Name the file to copy by its full path."));
    }
    let meta = std::fs::metadata(platform::long_path(&from))
        .map_err(|e| bad(format!("{} can't be read: {e}.", body.from)))?;
    if !meta.is_file() {
        return Err(bad(format!("{} isn't a plain file.", body.from)));
    }
    let size = meta.len();
    pf::check_size(i64::try_from(size).unwrap_or(i64::MAX))?;
    if size as usize <= pf::MAX_FILE_BYTES {
        let mut bytes = Vec::new();
        std::fs::File::open(platform::long_path(&from))?
            .take(pf::MAX_FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > pf::MAX_FILE_BYTES {
            return Err(bad(format!("{} grew while it was read.", body.from)));
        }
        return Ok(Source::Small(bytes));
    }
    Ok(Source::Big(size))
}

/// The first step of a put: writes a file up to 1 MiB at once, and finds a bigger one its place.
pub fn plan(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    body: &LocalFilePut,
    source: Source,
    made_by: VersionSource,
    now: Millis,
) -> Result<Put, FilesError> {
    let size = match source {
        Source::Big(size) => size,
        Source::Small(bytes) => {
            let row = write_of_person(
                store,
                folders,
                project,
                &body.path,
                &bytes,
                body.seen.as_deref(),
                made_by,
                now,
            )?;
            return Ok(Put::Done(Box::new(row)));
        }
    };
    let target = {
        let (_lock, p) = locked(store, folders, project)?;
        if p.read_only {
            return Err(FilesError::Refused(Refusal::with_message(
                Code::NotAllowed,
                "A shortcut is read only. Write in this repository's project.",
            )));
        }
        let folder = folder_of(folders, &p);
        ready_folder(store, &p, &folder)?;
        folder.join(&body.path)
    };
    Ok(Put::Copy(Planned {
        project: project.to_owned(),
        path: body.path.clone(),
        from: PathBuf::from(&body.from),
        size,
        part: part_of(&target),
    }))
}

/// The second step: copies the file into its part file as a stream, hashing it. Blocking, and
/// without the store. The part file is removed when the copy fails.
pub fn copy(planned: &Planned) -> Result<Copied, FilesError> {
    let copied = copy_into(planned);
    if copied.is_err() {
        let _ = std::fs::remove_file(platform::long_path(&planned.part));
    }
    copied
}

fn copy_into(planned: &Planned) -> Result<Copied, FilesError> {
    let from = platform::long_path(&planned.from);
    let before = std::fs::metadata(&from)?;
    let mut input = std::fs::File::open(&from)?;
    let part = platform::long_path(&planned.part);
    if let Some(parent) = part.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut output = std::fs::File::create(&part)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut size = 0u64;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        output.write_all(&buf[..n])?;
        size += n as u64;
    }
    output.sync_all()?;
    drop(output);
    let after = std::fs::metadata(&from)?;
    if size != planned.size
        || after.len() != before.len()
        || after.modified()? != before.modified()?
    {
        return Err(bad(format!(
            "{} changed while it was copied. Try again once it is saved.",
            planned.from.display()
        )));
    }
    Ok(Copied {
        sha256: checkpoint::capture::hex(&hasher.finalize()),
        size,
    })
}

/// The last step: under the project's lock, checks that the folder holds what the caller saw,
/// puts the copy in place by a rename and records the change. The core sends it next.
pub fn finish(
    store: &mut Store,
    folders: &platform::Folders,
    planned: &Planned,
    copied: &Copied,
    seen: Option<&str>,
    made_by: VersionSource,
    now: Millis,
) -> Result<FileRow, FilesError> {
    let done = finish_in_place(store, folders, planned, copied, seen, made_by, now);
    let _ = std::fs::remove_file(platform::long_path(&planned.part));
    done
}

fn finish_in_place(
    store: &mut Store,
    folders: &platform::Folders,
    planned: &Planned,
    copied: &Copied,
    seen: Option<&str>,
    made_by: VersionSource,
    now: Millis,
) -> Result<FileRow, FilesError> {
    let project = planned.project.as_str();
    let (_lock, p) = locked(store, folders, project)?;
    let folder = folder_of(folders, &p);
    ready_folder(store, &p, &folder)?;
    let row = store.file_at(project, &planned.path)?;
    // On a disk that ignores case, the file keeps the name it has.
    let path = match &row {
        Some(r) if r.on_disk && pf::path_key(&r.path) == pf::path_key(&planned.path) => {
            r.path.clone()
        }
        _ => planned.path.clone(),
    };
    let target = folder.join(&path);
    let long = platform::long_path(&target);
    let executable = row.as_ref().is_some_and(|r| r.executable);
    let mut recorded = row
        .as_ref()
        .filter(|r| r.on_disk)
        .and_then(|r| r.disk_sha256.clone());
    match std::fs::symlink_metadata(&long) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // A file in the file storage and not on this machine: `seen` is its version's.
            let away = row
                .as_ref()
                .filter(|r| !r.on_disk && r.presence.is_some() && !r.head_deleted);
            if seen != away.and_then(|r| r.head_sha256.as_deref()) {
                return Err(stale());
            }
        }
        Err(e) => return Err(e.into()),
        Ok(m) if !m.is_file() => return Err(bad(format!("{path} isn't a plain file."))),
        Ok(m) => {
            let size = m.len() as i64;
            let mtime = super::scan::mtime_ns(&m);
            let as_recorded = row.as_ref().is_some_and(|r| {
                r.on_disk && r.disk_size == Some(size) && r.disk_mtime_ns == Some(mtime)
            }) && recorded.is_some();
            let now_sha = if as_recorded {
                recorded.clone()
            } else if size as usize <= pf::MAX_FILE_BYTES {
                let bytes = std::fs::read(&long)?;
                Some(sha256_hex(&bytes))
            } else {
                bucket::hash_file(&target, size as u64, mtime)?
            };
            if now_sha.as_deref() != seen {
                return Err(stale());
            }
            let big = size as usize > pf::MAX_FILE_BYTES;
            let unsent = !as_recorded || row.as_ref().is_some_and(FileRow::unsent);
            if big && unsent {
                return Err(FilesError::Refused(Refusal::with_message(
                    Code::WrongState,
                    BIG_UNSENT,
                )));
            }
            if !as_recorded {
                // A small file the scan hasn't seen yet: kept and recorded first (I1).
                let bytes = std::fs::read(&long)?;
                let sha = Blobs::new(folders).put(&bytes)?;
                if Some(&sha) != now_sha.as_ref() {
                    return Err(stale());
                }
                store.record_change(
                    &DiskChange {
                        project: project.to_owned(),
                        path: path.clone(),
                        new_id: uuid::Uuid::new_v4().to_string(),
                        content: Some(DiskStat {
                            sha256: Some(sha.clone()),
                            size,
                            mtime_ns: mtime,
                            executable: platform::is_executable(&m).unwrap_or(executable),
                        }),
                        seen: recorded.clone(),
                        made_by: VersionSource::Folder,
                        session: None,
                    },
                    now,
                )?;
                recorded = Some(sha);
            }
        }
    }
    // A rename keeps the date. Read afterwards, it could be that of what somebody saved right then,
    // and would hide it from the scans that go by the date.
    let part = platform::long_path(&planned.part);
    let mtime_ns = super::scan::mtime_ns(&std::fs::symlink_metadata(&part)?);
    platform::replace_file_with(&long, &part)?;
    let written = store.record_change(
        &DiskChange {
            project: project.to_owned(),
            path: path.clone(),
            new_id: uuid::Uuid::new_v4().to_string(),
            content: Some(DiskStat {
                sha256: Some(copied.sha256.clone()),
                size: copied.size as i64,
                mtime_ns,
                executable,
            }),
            seen: recorded,
            made_by,
            session: None,
        },
        now,
    )?;
    // A big file's bytes are never scanned for secrets: only its name is checked.
    hold_secret(store, written, &path, &[])
}

/// A put of a big file already at its place in the project (`from` is the file itself): it is
/// read as it is now, as a stream, and recorded, so the next pass sends it. A sandbox's agent
/// asks this for a file its passes leave unread (`HeldBack::AskToSend`). Blocking.
pub fn read_in_place(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    path: &str,
    now: Millis,
) -> Result<FileRow, FilesError> {
    pf::check_path(path)?;
    let p = store.project(project)?;
    if p.read_only {
        return Err(FilesError::Refused(Refusal::with_message(
            Code::NotAllowed,
            "A shortcut is read only. Write in this repository's project.",
        )));
    }
    let folder = folder_of(folders, &p);
    let at = folder.join(path);
    let m = std::fs::symlink_metadata(platform::long_path(&at))
        .map_err(|e| bad(format!("{path} can't be read: {e}.")))?;
    if !m.is_file() {
        return Err(bad(format!("{path} isn't a plain file.")));
    }
    let size = i64::try_from(m.len()).unwrap_or(i64::MAX);
    pf::check_size(size)?;
    let mtime = super::scan::mtime_ns(&m);
    let Some(sha) = bucket::hash_file(&at, m.len(), mtime)? else {
        return Err(stale());
    };
    // Read above without the lock: a file as big as this one takes its time.
    let (_lock, p) = locked(store, folders, project)?;
    if folder_of(folders, &p) != folder {
        return Err(stale());
    }
    let row = store.file_at(project, path)?;
    if let Some(r) = row.as_ref().filter(|r| r.on_disk)
        && r.disk_sha256.as_deref() == Some(sha.as_str())
        && r.disk_size == Some(size)
        && r.disk_mtime_ns == Some(mtime)
    {
        return Ok(r.clone());
    }
    let mut small = Vec::new();
    if size as usize <= pf::MAX_FILE_BYTES {
        // A small file is kept in the blob folder before a row points to it (I1).
        small = std::fs::read(platform::long_path(&at))?;
        if Blobs::new(folders).put(&small)? != sha {
            return Err(stale());
        }
    }
    let executable =
        platform::is_executable(&m).unwrap_or_else(|| row.as_ref().is_some_and(|r| r.executable));
    let written = store.record_change(
        &DiskChange {
            project: project.to_owned(),
            path: row.as_ref().map_or(path.to_owned(), |r| r.path.clone()),
            new_id: uuid::Uuid::new_v4().to_string(),
            content: Some(DiskStat {
                sha256: Some(sha),
                size,
                mtime_ns: mtime,
                executable,
            }),
            seen: row
                .as_ref()
                .filter(|r| r.on_disk)
                .and_then(|r| r.disk_sha256.clone()),
            made_by: VersionSource::Folder,
            session: None,
        },
        now,
    )?;
    hold_secret(store, written, path, &small)
}

fn stale() -> FilesError {
    FilesError::Refused(Refusal::with_message(Code::Stale, STALE_WRITE))
}

/// [`put`] for an agent, with what it is told of the order in a plan's text. A bigger file is no
/// text that anybody reads as a plan.
pub fn put_of_agent(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    body: &LocalFilePut,
    made_by: VersionSource,
    now: Millis,
) -> Result<(FileRow, Vec<String>), FilesError> {
    if let Source::Small(bytes) = source(body)? {
        let (path, seen) = (&body.path, body.seen.as_deref());
        return write_of_agent(
            store, folders, project, path, &bytes, seen, made_by, None, now,
        );
    }
    let row = put(store, folders, project, body, made_by, now)?;
    Ok((row, Vec::new()))
}

/// A whole put, for a caller that may hold the store while a big file is copied (tests).
pub fn put(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    body: &LocalFilePut,
    made_by: VersionSource,
    now: Millis,
) -> Result<FileRow, FilesError> {
    match plan(store, folders, project, body, source(body)?, made_by, now)? {
        Put::Done(row) => Ok(*row),
        Put::Copy(planned) => {
            let copied = copy(&planned)?;
            finish(
                store,
                folders,
                &planned,
                &copied,
                body.seen.as_deref(),
                made_by,
                now,
            )
        }
    }
}
