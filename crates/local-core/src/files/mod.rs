//! Project files on this machine (plan 07, sections 3.6 to 3.9 and 5): a folder of plain files
//! per project, the local history of every content in the blob folder, and the pass that scans
//! the folder, sends what changed and fetches what the team changed. The files-core area owns
//! this folder; `cloud` is the files-hook area's.
//!
//! - [`blobs`]: every content a file had on this machine, once, under its SHA-256;
//! - [`scan`]: walking a project folder without following links, and recording what changed;
//! - [`marker`]: the `.rondun-project` file that ties a folder to its project;
//! - [`push`]: what is held back, what a write sends, and how each answer is sorted;
//! - [`sync`]: one pass over a project: repair, the folder, scan, send, fetch;
//! - [`local`]: a tool's write and a session's saved plan, made without the core;
//! - [`tools`]: the MCP tools that list, read, write and show history;
//! - [`order`]: what a plan's file says about its order, and one change of it;
//! - [`find`]: what the line at a session's start names, and the search tool;
//! - [`views`]: the local socket's project routes, for the desktop app;
//! - [`resolve`]: a person's answer to the two versions of a file, asked of the team server;
//! - [`cloud`]: the files of a cloud sandbox, beside its checkout.
//! - [`bucket`], [`upload`], [`previews`]: big files sent to and fetched from the team's file
//!   storage, and pictures' previews;
//! - [`stored`]: what a file is and where its bytes are, for the views and the tools;
//! - [`links`]: the links between sessions, and which plan went along with one;
//! - `joined`, `left`, `identity`: a repository's one project here, when it joins its team's, when
//!   its team has it in another, and when the repository gets an address;
//! - [`mirror`]: two-way repo-local mirror (`.rondun/files/<project>/`) hidden via git exclude, and
//!   `seen`, what its files held when they were last read.

pub mod blobs;
pub mod bucket;
pub mod cloud;
pub mod find;
pub mod hidden;
pub(crate) mod identity;
mod joined;
mod known;
pub(crate) mod left;
pub mod links;
pub mod local;
pub mod marker;
pub mod mirror;
pub mod order;
pub mod presence;
pub mod previews;
pub mod push;
pub mod put;
pub mod resolve;
pub mod scan;
mod seen;
pub mod stored;
pub mod sync;
pub mod tools;
pub mod upload;
pub mod views;
mod waits;

pub use marker::{MARKER, Marker};

pub use identity::before_an_event;
pub use local::{MadeBy, SavedPlan, save_session_plan, write_text};
pub use sync::{PassFailure, PassOptions, PassReport, pass};

use rules::project::{FolderState, ProjectLink};
use rules::{Code, Millis, Refusal};
use std::path::{Path, PathBuf};
use store::{ProjectRow, Store, StoreError};

/// How long a change to a project's files waits for another program of this machine that holds
/// the project's lock.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Why a change to project files on this machine didn't happen.
#[derive(Debug)]
pub enum FilesError {
    /// A rule refused it: the code and the sentence for the person or the agent.
    Refused(Refusal),
    Store(StoreError),
    Io(std::io::Error),
    /// The program stops, and took away work this waited for. It says nothing of the project: the
    /// next pass goes on from what is recorded.
    CutShort,
}

impl FilesError {
    /// The refusal to answer with: a rule's own, or `local_store` for the disk and the store.
    pub fn refusal(&self) -> Refusal {
        match self {
            FilesError::Refused(r) | FilesError::Store(StoreError::Refused(r)) => r.clone(),
            FilesError::Store(StoreError::Busy) => Refusal::with_message(
                Code::LocalStore,
                "The local store is busy. Try again in a moment.",
            ),
            FilesError::Store(e) => Refusal::with_message(Code::LocalStore, e.to_string()),
            FilesError::Io(e) => Refusal::with_message(
                Code::LocalStore,
                format!("The project folder couldn't be changed: {e}"),
            ),
            FilesError::CutShort => Refusal::with_message(
                Code::LocalStore,
                "rondun is stopping on this computer. Try again in a moment.",
            ),
        }
    }
}

impl std::fmt::Display for FilesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let r = self.refusal();
        write!(f, "{}: {}", rules::ClosedList::as_str(r.code), r.message)
    }
}

impl std::error::Error for FilesError {}

impl From<Refusal> for FilesError {
    fn from(r: Refusal) -> FilesError {
        FilesError::Refused(r)
    }
}

impl From<StoreError> for FilesError {
    fn from(e: StoreError) -> FilesError {
        match e {
            StoreError::Refused(r) => FilesError::Refused(r),
            e => FilesError::Store(e),
        }
    }
}

impl From<std::io::Error> for FilesError {
    fn from(e: std::io::Error) -> FilesError {
        FilesError::Io(e)
    }
}

/// Work on another thread that didn't come back. A runtime takes work away only when it stops.
impl From<tokio::task::JoinError> for FilesError {
    fn from(e: tokio::task::JoinError) -> FilesError {
        match e.is_cancelled() {
            true => FilesError::CutShort,
            false => FilesError::Io(std::io::Error::other(e.to_string())),
        }
    }
}

/// A project's folder on this machine: a name under the projects folder, or the full path a
/// cloud sandbox keeps.
pub fn folder_of(folders: &platform::Folders, project: &ProjectRow) -> PathBuf {
    let f = Path::new(&project.folder);
    if f.is_absolute() {
        f.to_path_buf()
    } else {
        folders.projects().join(f)
    }
}

/// The project's lock (`<locks>/files-<id>.lock`), held for one load-modify-save by every
/// program of this machine: the core, the MCP server, `checkpoint save` and the command.
pub(crate) fn lock_project(
    folders: &platform::Folders,
    project: &str,
) -> Result<platform::FileLock, FilesError> {
    lock_project_within(folders, project, LOCK_WAIT)
}

/// [`lock_project`], waiting at most `wait` for another program that holds it.
pub(crate) fn lock_project_within(
    folders: &platform::Folders,
    project: &str,
    wait: std::time::Duration,
) -> Result<platform::FileLock, FilesError> {
    let dir = folders.locks();
    std::fs::create_dir_all(&dir)?;
    Ok(platform::FileLock::acquire(
        &dir.join(format!("files-{project}.lock")),
        wait,
    )?)
}

/// The project's lock, and the project as it is now that this has it. While it waited, a join may
/// have moved the files to another project's folder ([`joined`]): what was read before the lock
/// would make the old folder again.
pub(crate) fn locked(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
) -> Result<(platform::FileLock, ProjectRow), FilesError> {
    locked_within(store, folders, project, LOCK_WAIT)
}

/// [`locked`], waiting at most `wait` for another program that holds it.
pub(crate) fn locked_within(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    wait: std::time::Duration,
) -> Result<(platform::FileLock, ProjectRow), FilesError> {
    // No lock file for an id nobody has.
    store.project(project)?;
    let lock = lock_project_within(folders, project, wait)?;
    match store.project(project) {
        Ok(p) => Ok((lock, p)),
        Err(StoreError::Refused(r)) if r.code == Code::NotFound => Err(Refusal::with_message(
            Code::NotFound,
            "This project has just joined another one or was removed. Look for its files again.",
        )
        .into()),
        Err(e) => Err(e.into()),
    }
}

/// Whether the folder `name` still holds files of a project that has moved out of it
/// ([`joined`]): no other project gets it before they are in their place.
pub(crate) fn still_holds(folders: &platform::Folders, name: &str) -> bool {
    Marker::read(&folders.projects().join(name)).is_some_and(|m| m.into.is_some())
}

/// The repository's project, made now if it has none (plan 07, 3.3): for what is saved, which must
/// have a place at once. Its folder may not be the one that stays ([`named_project`]).
pub fn project_of_repository(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    now: Millis,
) -> Result<ProjectRow, FilesError> {
    identity::still_the_same(store, repository)?;
    if let Some(p) = store.project_of(repository)? {
        return Ok(p);
    }
    identity::before_a_project(store, repository)?;
    Ok(store.ensure_project(
        repository,
        &|name: &str| still_holds(folders, name),
        &uuid::Uuid::new_v4().to_string(),
        now,
    )?)
}

/// The repository's project, made now if it has none, once its folder can be named
/// ([`Store::project_link`]). `None` while the project is looked up: then nothing is made that
/// would have to go away later.
pub fn named_project(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    now: Millis,
) -> Result<Option<ProjectRow>, FilesError> {
    identity::still_the_same(store, repository)?;
    let looked_up = |store: &mut Store| -> Result<bool, FilesError> {
        Ok(store.project_link(repository, now)? == ProjectLink::LookedUp)
    };
    if looked_up(store)? {
        return Ok(None);
    }
    let p = project_of_repository(store, folders, repository, now)?;
    // Made just now for a repository of a team, it is on its way there.
    Ok((!looked_up(store)?).then_some(p))
}

/// What is on disk where a project's folder should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    /// The folder, with this project's marker.
    Ours,
    /// No folder or no marker, and no file of the project was ever found there: made now.
    Absent,
    /// No folder or no marker, and files were: the disk may be unplugged, or the folder gone.
    Lost,
    /// Another project's marker, or files on their way to another project: never synced into.
    Taken,
}

/// Whether the store keeps no project `id`. A store that can't say it is an error, not a "no".
pub(crate) fn is_gone(store: &mut Store, id: &str) -> Result<bool, FilesError> {
    match store.project(id) {
        Ok(_) => Ok(false),
        Err(StoreError::Refused(r)) if r.code == Code::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn look(store: &mut Store, p: &ProjectRow, folder: &Path) -> Result<Look, FilesError> {
    match Marker::read(folder) {
        Some(m) if m.project == p.id => Ok(Look::Ours),
        Some(m) if m.into.as_ref().is_some_and(|into| *into != p.id) => Ok(Look::Taken),
        // A marker of a project this machine no longer keeps under that id (it was adopted
        // into the team's project): the folder is still this project's.
        Some(m) if p.folder_state == FolderState::Ok && is_gone(store, &m.project)? => {
            Ok(Look::Absent)
        }
        Some(_) => Ok(Look::Taken),
        None if store.files(&p.id)?.iter().any(|f| f.on_disk) => Ok(Look::Lost),
        None => Ok(Look::Absent),
    }
}

/// Makes the folder and puts this project's marker in it. Never one with files that are on their
/// way to another project.
pub(crate) fn make_folder(p: &ProjectRow, folder: &Path) -> Result<(), FilesError> {
    if let Some(m) = Marker::read(folder)
        && m.project != p.id
        && m.into.is_some_and(|into| into != p.id)
    {
        return Err(Refusal::with_message(
            Code::WrongState,
            format!(
                "{} still holds files of {}, which has joined another project. They are moved there first.",
                folder.display(),
                m.name
            ),
        )
        .into());
    }
    std::fs::create_dir_all(platform::long_path(folder))?;
    let marker = Marker {
        project: p.id.clone(),
        name: p.name.clone(),
        into: None,
    };
    if let Some(old) = Marker::read(folder)
        && old.project != p.id
    {
        std::fs::remove_file(folder.join(MARKER))?;
    }
    marker.place(folder)?;
    Ok(())
}

/// Before a write by a tool or a plan: the folder is in place (made if it never was), and no
/// person's decision is waiting.
pub(crate) fn ready_folder(
    store: &mut Store,
    p: &ProjectRow,
    folder: &Path,
) -> Result<(), FilesError> {
    let refused = || {
        FilesError::Refused(Refusal::with_message(
            Code::WrongState,
            "The project folder needs a person's decision first. Tell your person: rondun files status.",
        ))
    };
    if p.folder_state != FolderState::Ok {
        return Err(refused());
    }
    match look(store, p, folder)? {
        Look::Ours => Ok(()),
        Look::Absent => make_folder(p, folder),
        Look::Lost | Look::Taken => Err(refused()),
    }
}

/// Writes again every file the store says is on disk and isn't, from the blob folder, and
/// records what it wrote. Returns how many it couldn't (no blob kept: the fetch brings them).
pub(crate) fn put_back(
    store: &mut Store,
    blobs: &blobs::Blobs,
    rows: &[store::FileRow],
    folder: &Path,
    now: Millis,
) -> Result<usize, FilesError> {
    let mut missing = 0;
    for f in rows.iter().filter(|f| f.on_disk) {
        let at = platform::long_path(&folder.join(&f.path));
        if at.symlink_metadata().is_ok() {
            continue;
        }
        let Some(sha) = &f.disk_sha256 else {
            missing += 1;
            continue;
        };
        let Ok(bytes) = blobs.get(sha) else {
            missing += 1;
            continue;
        };
        sync::write_whole(&at, &bytes, f.executable)?;
        let meta = std::fs::symlink_metadata(&at)?;
        store.record_change(
            &store::DiskChange {
                project: f.project_id.clone(),
                path: f.path.clone(),
                new_id: uuid::Uuid::new_v4().to_string(),
                content: Some(store::DiskStat {
                    sha256: Some(sha.clone()),
                    size: meta.len() as i64,
                    mtime_ns: scan::mtime_ns(&meta),
                    executable: platform::is_executable(&meta).unwrap_or(f.executable),
                }),
                seen: Some(sha.clone()),
                made_by: rules::project_file::VersionSource::Folder,
                session: None,
            },
            now,
        )?;
    }
    Ok(missing)
}

/// A new id for a file, a write, a project or a shortcut this machine makes (UUID v4).
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
