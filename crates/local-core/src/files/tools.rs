//! The four MCP tools of project files (plan 07, 4.4), answered from the store and the folder.
//! They work while the core is down: a write changes the folder and the store, and the core
//! sends it later.

use super::blobs::{Blobs, sha256_hex};
use super::local::write_of_agent;
use super::{FilesError, folder_of, project_of_repository, stored};
use api::Time;
use api::project::{
    FileEntry, FileHistory, FileHistoryEntry, FileHistoryInput, FileRead, FileReadInput,
    FileWriteInput, FileWritten, FilesList, FilesListInput, ProjectRef, ReadOnlyPlace,
};
use api::project_media::{
    FileFacts, FileGetInput, FileGot, FileLook, FileLookInput, LookImage, NotText,
};
use rules::plan_order::Turn;
use rules::project::{Reach, agent_reach};
use rules::project_file::{self as pf, HeldBack, VersionKind, VersionSource};
use rules::project_media::{self as pm, FileKind, PreviewSize};
use rules::project_presence::Presence;
use rules::{Code, Millis, Refusal};
use std::collections::HashMap;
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

fn entry(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    f: &FileRow,
    read_only: bool,
) -> FileEntry {
    let conflict_of = f
        .conflict_of
        .as_deref()
        .and_then(|id| store.file(id).ok())
        .map(|o| o.path);
    let disk = folder_of(folders, p).join(&f.path);
    // A file not on this machine is seen by its newest version.
    let seen = match &f.disk_sha256 {
        Some(sha) if f.on_disk => sha.clone(),
        _ if away(f) => f.head_sha256.clone().unwrap_or_default(),
        _ => String::new(),
    };
    FileEntry {
        project: p.name.clone(),
        path: f.path.clone(),
        visibility: pf::visibility(&f.path).into(),
        size: stored::size(f),
        changed_at: Time(f.changed_at.0),
        word: f.word.into(),
        held: f.held.map(Into::into),
        read_only,
        conflict_of,
        seen,
        stored: stored::entry(&Blobs::new(folders), Some(&disk), f),
        plan: None,
    }
}

/// A file in the file storage that isn't in the folder: not here, or coming.
fn away(f: &FileRow) -> bool {
    !f.on_disk && matches!(f.presence, Some(Presence::NotHere | Presence::Coming))
}

fn reach(scope: &rules::project::Scope, p: &ProjectRow, path: &str) -> Reach {
    agent_reach(scope, &p.id, path)
}

/// `sync_files_list`.
pub fn files_list(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    session: &str,
    input: &FilesListInput,
    now: Millis,
) -> Result<FilesList, FilesError> {
    let t = target(store, folders, repository, input.project.as_deref(), now)?;
    let scope = store.scope_of(repository)?;
    let is_own = scope.own.as_deref() == Some(t.project.id.as_str());
    if is_own {
        // The folder the agent is told of exists from its first look. One that went away
        // waits for its person; the list still answers.
        let (_lock, p) = super::locked(store, folders, &t.project.id)?;
        let _ = super::ready_folder(store, &p, &folder_of(folders, &p));
    }
    let mut files = Vec::new();
    for f in store.files(&t.project.id)? {
        if !f.on_disk && !away(&f) {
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
        files.push((f, r));
    }
    // Only a plan that this session may write can be begun by it. Through a shortcut it doesn't
    // see all that a plan waits for.
    let mut plans = match is_own && !files.is_empty() {
        true => super::order::listed(store, folders, &t.project, session, now)?,
        false => HashMap::new(),
    };
    files.sort_by_key(|(f, _)| plans.get(&f.id).map_or(Turn::NoPlan, |(turn, _)| *turn));
    let more = files.len() > pf::LIST_LIMIT;
    files.truncate(pf::LIST_LIMIT);
    let files = files.into_iter().map(|(f, r)| FileEntry {
        plan: plans.remove(&f.id).map(|(_, plan)| plan),
        ..entry(store, folders, &t.project, &f, r == Reach::Read)
    });
    let files = files.collect();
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
        Some(f) if f.on_disk || away(&f) => Ok((f, r)),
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

/// The text of bytes that are UTF-8, or what they are when they aren't.
fn text_or_not(bytes: Vec<u8>) -> Result<String, Box<NotText>> {
    String::from_utf8(bytes).map_err(|e| {
        let bytes = e.into_bytes();
        let sniffed = pm::sniff(&bytes);
        // Bytes that aren't UTF-8 aren't text, whatever their start looks like.
        let kind = match sniffed.kind {
            FileKind::Text => FileKind::Other,
            k => k,
        };
        let media_type = match sniffed.kind {
            FileKind::Text => pm::UNKNOWN_MEDIA_TYPE,
            _ => sniffed.media_type,
        };
        let facts = (kind == FileKind::Picture)
            .then(|| image_size(&bytes))
            .flatten();
        not_text(
            &stored::What {
                kind,
                media_type: media_type.to_owned(),
                facts,
            },
            bytes.len() as i64,
        )
    })
}

/// A picture's size in pixels, from its header in memory.
fn image_size(bytes: &[u8]) -> Option<FileFacts> {
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    Some(FileFacts {
        width: Some(i64::from(w)),
        height: Some(i64::from(h)),
        duration_ms: None,
        pages: None,
    })
}

/// What `sync_file_read` answers for a file that isn't text.
fn not_text(w: &stored::What, size: i64) -> Box<NotText> {
    let facts = w.facts.as_ref().map(FileFacts::rules).unwrap_or_default();
    Box::new(NotText {
        kind: w.kind.into(),
        media_type: w.media_type.clone(),
        facts: w.facts.clone(),
        line: pm::not_text_line(w.kind, &w.media_type, size, &facts),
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
    let mut file = entry(store, folders, &t.project, &f, r == Reach::Read);
    let read = match input.version {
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
            let bytes = blobs.get(&sha).map_err(|_| {
                refused(
                    Code::NotFound,
                    format!("Version {n} of {} isn't kept on this machine.", f.path),
                )
            })?;
            text_or_not(bytes)
        }
        None if !f.on_disk => {
            // Not on this machine: what the team's newest version is.
            match stored::what_of_head(&f) {
                Some(w) if w.kind != FileKind::Text => Err(not_text(&w, stored::size(&f))),
                _ => {
                    return Err(refused(
                        Code::BadInput,
                        format!(
                            "This file is over 1 MiB and isn't on this machine. \
                             sync_file_get brings it to {}.",
                            full.display()
                        ),
                    ));
                }
            }
        }
        None if f.disk_sha256.is_none()
            || f.disk_size.unwrap_or_default() > pf::MAX_FILE_BYTES as i64 =>
        {
            match stored::what(&blobs, Some(&full), &f) {
                Some(w) if w.kind != FileKind::Text => Err(not_text(&w, stored::size(&f))),
                _ => {
                    return Err(refused(
                        Code::BadInput,
                        format!(
                            "This file is over 1 MiB. Open it from the folder: {}.",
                            full.display()
                        ),
                    ));
                }
            }
        }
        None => {
            let bytes = std::fs::read(platform::long_path(&full))?;
            if bytes.len() > pf::MAX_FILE_BYTES {
                return Err(refused(
                    Code::BadInput,
                    format!(
                        "This file is over 1 MiB. Open it from the folder: {}.",
                        full.display()
                    ),
                ));
            }
            // What is read is what `seen` names, even if the scan hasn't seen it yet.
            file.seen = sha256_hex(&bytes);
            text_or_not(bytes).map_err(|w| match (w, stored::what_of_head(&f)) {
                // The server's facts, when it says what this version is.
                (_, Some(head)) if head.kind != FileKind::Text && stored::is_head(&f) => {
                    not_text(&head, stored::size(&f))
                }
                (w, _) => w,
            })
        }
    };
    let source = if r == Reach::Read {
        "Shortcut read"
    } else {
        "MCP read"
    };
    let _ = store.record_session_access(session, &t.project.id, &f.path, "read", source, now);
    Ok(match read {
        Ok(text) => FileRead {
            file,
            text,
            not_text: None,
        },
        Err(not_text) => FileRead {
            file,
            text: String::new(),
            not_text: Some(*not_text),
        },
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
) -> Result<(FileWritten, Option<String>), FilesError> {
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
    let (row, told) = write_of_agent(
        store,
        folders,
        &t.project.id,
        &input.path,
        input.text.as_bytes(),
        input.seen.as_deref(),
        VersionSource::Tool,
        Some(session),
        now,
    )?;
    let is_secret = matches!(row.held, Some(HeldBack::Secret | HeldBack::SecretFile));
    let mut said: Vec<&str> = is_secret.then_some(HELD_SECRET).into_iter().collect();
    said.extend(told.iter().map(String::as_str));
    let said = (!said.is_empty()).then(|| said.join(" "));
    let file = entry(store, folders, &t.project, &row, false);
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
        file: entry(store, folders, &t.project, &f, r == Reach::Read),
        versions,
        text,
    })
}

/// The sentence of a look at a picture whose preview isn't on this machine yet.
pub const NO_PREVIEW_YET: &str = "No preview of this picture is on this machine yet; rondun \
fetches it in the background. Look again in a minute, or bring the file here with sync_file_get.";

/// What `sync_file_look` answers: the JSON, and the preview's JPEG bytes when there is one.
#[derive(Debug)]
pub struct Looked {
    pub look: FileLook,
    pub jpeg: Option<Vec<u8>>,
    /// Said beside the answer, when the preview isn't here.
    pub message: Option<&'static str>,
}

/// What a look needs from the store, taken while the store is held; its preview is read or
/// made after, without the store ([`LookPlan::finish`]): decoding a picture takes seconds.
#[derive(Debug)]
pub struct LookPlan {
    file: FileEntry,
    line: String,
    /// The preview to show, when the file has previews.
    size: Option<PreviewSize>,
    /// What the bytes are: their SHA-256, the preview cache's key.
    sha: String,
    /// Where the bytes are on this machine, when they are.
    source: Option<std::path::PathBuf>,
    bytes_size: i64,
    /// For the file in the folder: the size and time the scan read with `sha`. A file changed
    /// since gets a preview of what is there now, which the cache doesn't keep under `sha`.
    scanned: Option<(i64, i64)>,
}

/// `sync_file_look`: what a file is in one line, and for a picture, its preview. A picture in
/// the folder gets previews made here (and kept in the cache); one not here shows the preview
/// the core fetched into the cache. This tool has no network.
pub fn file_look(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    session: &str,
    input: &FileLookInput,
    now: Millis,
) -> Result<LookPlan, FilesError> {
    let t = target(store, folders, repository, input.project.as_deref(), now)?;
    let (f, r) = reachable(store, repository, &t, &input.path)?;
    let full = folder_of(folders, &t.project).join(&f.path);
    let blobs = Blobs::new(folders);
    let mut scanned = None;
    let file = entry(store, folders, &t.project, &f, r == Reach::Read);
    let size = input
        .size
        .as_ref()
        .map(|s| s.0)
        .unwrap_or(PreviewSize::Large);
    // The bytes looked at: a kept version, or the file now (in the folder, or not here).
    let (what, bytes_size, source, sha) = match input.version {
        Some(n) => {
            let v = store
                .versions(&f.id)?
                .into_iter()
                .find(|v| v.n == n)
                .ok_or_else(|| refused(Code::NotFound, format!("No version {n} of {}.", f.path)))?;
            let kept = v
                .sha256
                .as_deref()
                .and_then(|sha| blobs.path(sha).ok().filter(|p| p.is_file()).zip(Some(sha)));
            let Some((at, sha)) = kept else {
                return Err(refused(
                    Code::NotFound,
                    format!("Version {n} of {} isn't kept on this machine.", f.path),
                ));
            };
            let what = stored::what_at(&at);
            (what, v.size.unwrap_or_default(), Some(at), sha.to_owned())
        }
        None if f.on_disk => {
            scanned = Some((
                f.disk_size.unwrap_or_default(),
                f.disk_mtime_ns.unwrap_or_default(),
            ));
            (
                stored::what(&blobs, Some(&full), &f),
                f.disk_size.unwrap_or_default(),
                Some(full.clone()),
                f.disk_sha256.clone().unwrap_or_default(),
            )
        }
        None => (
            stored::what_of_head(&f),
            stored::size(&f),
            None,
            f.head_sha256.clone().unwrap_or_default(),
        ),
    };
    let what = what.unwrap_or(stored::What {
        kind: FileKind::Other,
        media_type: pm::UNKNOWN_MEDIA_TYPE.to_owned(),
        facts: None,
    });
    let facts = what
        .facts
        .as_ref()
        .map(FileFacts::rules)
        .unwrap_or_default();
    let line = pm::facts_line(what.kind, &what.media_type, bytes_size, &facts);
    let wants = pm::previews_for(what.kind, &what.media_type).contains(&size);
    let how = if r == Reach::Read {
        "Shortcut read"
    } else {
        "MCP read"
    };
    let _ = store.record_session_access(session, &t.project.id, &f.path, "read", how, now);
    Ok(LookPlan {
        file,
        line,
        size: wants.then_some(size),
        sha,
        source,
        bytes_size,
        scanned,
    })
}

impl LookPlan {
    /// The look with its preview: from the cache, or made from the bytes here and kept.
    pub fn finish(self, folders: &platform::Folders) -> Looked {
        let as_scanned = || {
            self.scanned.is_none_or(|(size, mtime)| {
                self.source
                    .as_deref()
                    .is_some_and(|at| super::bucket::still(at, size, mtime))
            })
        };
        let mut message = None;
        let jpeg = match self.size {
            None => None,
            Some(size) => {
                let fresh = as_scanned();
                match super::previews::cached(folders, &self.sha, size).filter(|_| fresh) {
                    Some(at) => std::fs::read(at).ok(),
                    // Made here, at most once per version: kept in the cache, if the file
                    // was still what was scanned all the while.
                    None => match &self.source {
                        Some(at) => match super::previews::make(at, self.bytes_size) {
                            Ok((made, _)) => {
                                if fresh && as_scanned() {
                                    super::previews::keep(folders, &self.sha, &made);
                                }
                                made.into_iter().find(|(s, _)| *s == size).map(|(_, b)| b)
                            }
                            Err(_) => None,
                        },
                        None => {
                            message = Some(NO_PREVIEW_YET);
                            None
                        }
                    },
                }
            }
        };
        Looked {
            look: FileLook {
                image: jpeg.as_ref().zip(self.size).map(|(b, size)| LookImage {
                    size: size.into(),
                    media_type: pm::PREVIEW_MEDIA_TYPE.to_owned(),
                    bytes: b.len() as i64,
                }),
                file: self.file,
                line: self.line,
            },
            jpeg,
            message,
        }
    }
}

/// `sync_file_get`: a file not on this machine is fetched into the folder (`not_here →
/// coming`); the core's next pass fetches it. Answers its full path once it is there.
pub fn file_get(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    input: &FileGetInput,
    sandbox: bool,
    now: Millis,
) -> Result<FileGot, FilesError> {
    let t = target(store, folders, repository, input.project.as_deref(), now)?;
    let (f, r) = reachable(store, repository, &t, &input.path)?;
    // A sandbox fetches no big file by itself, and a tool's call can't wait for one: the agent
    // runs the command, which fetches it in the foreground.
    let run = (sandbox && away(&f))
        .then(|| rules::project_presence::sandbox_get_command(&f.path, input.project.as_deref()));
    let row = if away(&f) && !sandbox {
        store.get_asked(&f.id)?
    } else {
        f
    };
    let full = folder_of(folders, &t.project).join(&row.path);
    let here = row.on_disk && full.is_file();
    Ok(FileGot {
        file: entry(store, folders, &t.project, &row, r == Reach::Read),
        disk_path: here.then(|| full.to_string_lossy().into_owned()),
        run,
    })
}
