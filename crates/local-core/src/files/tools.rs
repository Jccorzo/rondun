//! The four MCP tools of project files (plan 07, 4.4), answered from the store and the folder.
//! They work while the core is down: a write changes the folder and the store, and the core
//! sends it later.

use super::blobs::{Blobs, sha256_hex};
use super::{FilesError, folder_of, project_of_repository, write_text};
use api::Time;
use api::project::{
    FileEntry, FileHistory, FileHistoryEntry, FileHistoryInput, FileRead, FileReadInput,
    FileWriteInput, FileWritten, FilesList, FilesListInput, ProjectRef, ReadOnlyPlace,
};
use rules::project::{Reach, agent_reach};
use rules::project_file::{self as pf, HeldBack, VersionKind, VersionSource};
use rules::{Code, Millis, Refusal};
use store::{FileRow, ProjectRow, Store};

/// The sentence for a write into a project this session only reads.
pub const READ_ONLY: &str = "A shortcut is read only. Write in this repository's project.";

/// The sentence a write that holds a secret adds to its answer.
pub const HELD_SECRET: &str = "Saved on this machine. Not sent to the team: it holds a secret.";

fn refused(code: Code, message: impl Into<String>) -> FilesError {
    FilesError::Refused(Refusal::with_message(code, message))
}

/// The project a tool call is about: this repository's (made now if it has none), or another
/// one this repository has a shortcut into, by name or id.
/// What each path of it reaches is `agent_reach`'s to say.
struct Target {
    project: ProjectRow,
}

fn target(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    project: Option<&str>,
    now: Millis,
) -> Result<Target, FilesError> {
    let own = project_of_repository(store, folders, repository, now)?;
    let Some(wanted) = project.filter(|w| *w != own.name && *w != own.id) else {
        return Ok(Target { project: own });
    };
    let scope = store.scope_of(repository)?;
    let shortcuts: Vec<_> = store
        .shortcuts(repository)?
        .into_iter()
        .filter(|s| {
            (s.source_name == wanted || s.source_project_id == wanted)
                && scope
                    .shortcuts
                    .iter()
                    .any(|(src, pre)| *src == s.source_project_id && *pre == s.prefix)
        })
        .collect();
    let Some(first) = shortcuts.first() else {
        return Err(refused(
            Code::NotFound,
            format!("No project {wanted} is reachable from this repository."),
        ));
    };
    let project = store.project(&first.source_project_id)?;
    Ok(Target { project })
}

fn entry(store: &mut Store, p: &ProjectRow, f: &FileRow, read_only: bool) -> FileEntry {
    let conflict_of = f
        .conflict_of
        .as_deref()
        .and_then(|id| store.file(id).ok())
        .map(|o| o.path);
    FileEntry {
        project: p.name.clone(),
        path: f.path.clone(),
        visibility: pf::visibility(&f.path).into(),
        size: f.disk_size.unwrap_or_default(),
        changed_at: Time(f.changed_at.0),
        word: f.word.into(),
        held: f.held.map(Into::into),
        read_only,
        conflict_of,
        seen: f.disk_sha256.clone().unwrap_or_default(),
        stored: None,
    }
}

fn reach(scope: &rules::project::Scope, p: &ProjectRow, path: &str) -> Reach {
    agent_reach(scope, &p.id, path)
}

/// `sync_files_list`.
pub fn files_list(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    input: &FilesListInput,
    now: Millis,
) -> Result<FilesList, FilesError> {
    let t = target(store, folders, repository, input.project.as_deref(), now)?;
    let scope = store.scope_of(repository)?;
    if scope.own.as_deref() == Some(t.project.id.as_str()) {
        // The folder the agent is told of exists from its first look. One that went away
        // waits for its person; the list still answers.
        let folder = folder_of(folders, &t.project);
        let _lock = super::lock_project(folders, &t.project.id)?;
        let _ = super::ready_folder(store, &t.project, &folder);
    }
    let mut files = Vec::new();
    let mut more = false;
    for f in store.files(&t.project.id)? {
        if !f.on_disk {
            continue;
        }
        if input.prefix.as_deref().is_some_and(|pre| {
            !rules::project::prefix_covers(pre, &f.path) && !f.path.starts_with(pre)
        }) {
            continue;
        }
        let r = reach(&scope, &t.project, &f.path);
        if r == Reach::None {
            continue;
        }
        if files.len() >= pf::LIST_LIMIT {
            more = true;
            break;
        }
        let e = entry(store, &t.project, &f, r == Reach::Read);
        files.push(e);
    }
    let read_only = store
        .shortcuts(repository)?
        .into_iter()
        .filter(|s| {
            scope
                .shortcuts
                .iter()
                .any(|(src, pre)| *src == s.source_project_id && *pre == s.prefix)
        })
        .map(|s| ReadOnlyPlace {
            project: s.source_name,
            prefix: s.prefix,
        })
        .collect();
    let folder = folder_of(folders, &t.project);
    Ok(FilesList {
        project: ProjectRef {
            id: api::ProjectId::new(&t.project.id),
            name: t.project.name.clone(),
        },
        folder: folder
            .is_dir()
            .then(|| folder.to_string_lossy().into_owned()),
        files,
        read_only,
        more,
    })
}

/// The file at `path` that this session reaches, or `not_found`.
fn reachable(
    store: &mut Store,
    repository: &str,
    t: &Target,
    path: &str,
) -> Result<(FileRow, Reach), FilesError> {
    let scope = store.scope_of(repository)?;
    let r = reach(&scope, &t.project, path);
    let not_found = || refused(Code::NotFound, format!("No project file {path}."));
    if r == Reach::None {
        return Err(not_found());
    }
    match store.file_at(&t.project.id, path)? {
        Some(f) if f.on_disk => Ok((f, r)),
        _ => Err(not_found()),
    }
}

fn text_of(bytes: Vec<u8>, full_path: &std::path::Path) -> Result<String, FilesError> {
    String::from_utf8(bytes).map_err(|_| {
        refused(
            Code::BadInput,
            format!(
                "This file isn't text. Open it from the folder: {}.",
                full_path.display()
            ),
        )
    })
}

/// `sync_file_read`.
pub fn file_read(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    session: &str,
    input: &FileReadInput,
    now: Millis,
) -> Result<FileRead, FilesError> {
    let t = target(store, folders, repository, input.project.as_deref(), now)?;
    let (f, r) = reachable(store, repository, &t, &input.path)?;
    let full = folder_of(folders, &t.project).join(&f.path);
    let blobs = Blobs::new(folders);
    let mut file = entry(store, &t.project, &f, r == Reach::Read);
    let bytes = match input.version {
        Some(n) => {
            let v = store
                .versions(&f.id)?
                .into_iter()
                .find(|v| v.n == n)
                .ok_or_else(|| refused(Code::NotFound, format!("No version {n} of {}.", f.path)))?;
            let Some(sha) = v.sha256 else {
                return Err(refused(
                    Code::NotFound,
                    format!("Version {n} of {} is a delete: it has no text.", f.path),
                ));
            };
            blobs.get(&sha).map_err(|_| {
                refused(
                    Code::NotFound,
                    format!("Version {n} of {} isn't kept on this machine.", f.path),
                )
            })?
        }
        None => {
            if f.disk_sha256.is_none() {
                return Err(refused(
                    Code::BadInput,
                    format!(
                        "This file is over 1 MiB. Open it from the folder: {}.",
                        full.display()
                    ),
                ));
            }
            let bytes = std::fs::read(platform::long_path(&full))?;
            // What is read is what `seen` names, even if the scan hasn't seen it yet.
            file.seen = sha256_hex(&bytes);
            bytes
        }
    };
    let text = text_of(bytes, &full)?;
    let source = if r == Reach::Read {
        "Shortcut read"
    } else {
        "MCP read"
    };
    let _ = store.record_session_access(session, &t.project.id, &f.path, "read", source, now);
    Ok(FileRead {
        file,
        text,
        not_text: None,
    })
}

/// `sync_file_write`. Only the session's own project; the change is sent by the core.
pub fn file_write(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    session: &str,
    input: &FileWriteInput,
    now: Millis,
) -> Result<(FileWritten, Option<&'static str>), FilesError> {
    // Only this repository's project is written: any other one, under a shortcut or not, is
    // refused before anything is looked up or made.
    let own = project_of_repository(store, folders, repository, now)?;
    if input
        .project
        .as_deref()
        .is_some_and(|p| p != own.name && p != own.id)
    {
        return Err(refused(Code::NotAllowed, READ_ONLY));
    }
    let t = Target { project: own };
    let created = store
        .file_at(&t.project.id, &input.path)?
        .is_none_or(|f| !f.on_disk);
    let row = write_text(
        store,
        folders,
        &t.project.id,
        &input.path,
        &input.text,
        input.seen.as_deref(),
        VersionSource::Tool,
        Some(session),
        now,
    )?;
    let said =
        matches!(row.held, Some(HeldBack::Secret | HeldBack::SecretFile)).then_some(HELD_SECRET);
    let file = entry(store, &t.project, &row, false);
    Ok((FileWritten { file, created }, said))
}

/// `sync_file_history`.
pub fn file_history(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    input: &FileHistoryInput,
    now: Millis,
) -> Result<FileHistory, FilesError> {
    let t = target(store, folders, repository, input.project.as_deref(), now)?;
    let (f, r) = reachable(store, repository, &t, &input.path)?;
    let blobs = Blobs::new(folders);
    let versions = store.versions(&f.id)?;
    let text = match input.version {
        Some(n) => {
            let v = versions
                .iter()
                .find(|v| v.n == n)
                .ok_or_else(|| refused(Code::NotFound, format!("No version {n} of {}.", f.path)))?;
            match &v.sha256 {
                Some(sha) => {
                    let full = folder_of(folders, &t.project).join(&f.path);
                    Some(text_of(blobs.get(sha)?, &full)?)
                }
                None => None,
            }
        }
        None => None,
    };
    let versions = versions
        .into_iter()
        .map(|v| FileHistoryEntry {
            version: v.n,
            kind: v.kind.into(),
            at: Time(v.at.0),
            made_by: v.made_by.into(),
            size: v.size,
            seen: (v.kind == VersionKind::Write).then(|| v.sha256.unwrap_or_default()),
        })
        .collect();
    Ok(FileHistory {
        file: entry(store, &t.project, &f, r == Reach::Read),
        versions,
        text,
    })
}
