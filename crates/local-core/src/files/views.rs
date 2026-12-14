//! The local socket's project routes (plan 07, 4.6): what the desktop app shows of each project
//! on this machine, and the decisions a person makes there. Answered from the store and the
//! folder; the socket pokes the core after every write, so a pass follows at once.

use super::blobs::Blobs;
use super::{FilesError, folder_of, lock_project, make_folder, put_back};
use api::project::{
    FileCounts, FolderDecision, FollowSet, LocalFileRestore, LocalFileVersion, LocalFileVersions,
    LocalFileView, LocalProjectFiles, LocalProjectView, LocalProjects, MissingFiles, ProjectRef,
    ProjectShare, RepositoryProjectSet, ShortcutView,
};
use api::views::{RepositoryRef, action_views};
use api::{ErrorBody, ErrorDetail, Time};
use rules::actions::{Actor, Surface};
use rules::project::{FolderChoice, FolderMove, FolderState, local_project_actions};
use rules::project_file::{self as pf, FileSync, VersionKind, VersionSource};
use rules::{ClosedList, Code, Millis, Refusal};
use store::{FileRow, ProjectRow, Store};

/// How many missing paths a project's view names.
const MISSING_SHOWN: usize = 20;

fn refused(code: Code, message: impl Into<String>) -> FilesError {
    FilesError::Refused(Refusal::with_message(code, message))
}

fn actor(surface: Surface) -> Actor {
    Actor {
        surface,
        role: None,
        is_holders_person: true,
        is_sender: false,
    }
}

/// One file as the app shows it. `blobs`: where to read a held secret's kind from.
pub fn file_view(store: &mut Store, blobs: &Blobs, f: &FileRow) -> LocalFileView {
    let secret = match (f.held, &f.disk_sha256) {
        (Some(pf::HeldBack::Secret | pf::HeldBack::SecretFile), Some(sha)) => blobs
            .get(sha)
            .ok()
            .and_then(|b| super::push::secret_kind(&f.path, &b)),
        _ => None,
    };
    let refused = (f.sync == FileSync::Refused)
        .then_some(f.answer.as_deref())
        .flatten()
        .and_then(|a| serde_json::from_str::<ErrorBody>(a).ok())
        .map(|b| b.error);
    let conflict_of = f
        .conflict_of
        .as_deref()
        .and_then(|id| store.file(id).ok())
        .map(|o| o.path);
    LocalFileView {
        id: api::ProjectFileId::new(&f.id),
        path: f.path.clone(),
        visibility: pf::visibility(&f.path).into(),
        word: f.word.into(),
        held: f.held.map(Into::into),
        refused,
        size: f.disk_size,
        changed_at: Time(f.changed_at.0),
        conflict_of,
        seen: f.disk_sha256.clone(),
        plan_of: f.plan_of_session.as_deref().map(api::SessionId::new),
        secret,
    }
}

/// One project as the app shows it.
pub fn project_view(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    surface: Surface,
) -> Result<LocalProjectView, FilesError> {
    let folder = folder_of(folders, p);
    let files = store.files(&p.id)?;
    let on_disk: Vec<&FileRow> = files.iter().filter(|f| f.on_disk).collect();
    let counts = FileCounts {
        files: on_disk.len() as i64,
        pending: files.iter().filter(|f| f.sync == FileSync::Pending).count() as i64,
        held_back: files
            .iter()
            .filter(|f| f.sync == FileSync::HeldBack)
            .count() as i64,
        conflicts: on_disk.iter().filter(|f| f.conflict_of.is_some()).count() as i64
            + files
                .iter()
                .filter(|f| f.sync == FileSync::Conflict)
                .count() as i64,
        refused: files.iter().filter(|f| f.sync == FileSync::Refused).count() as i64,
        incoming: files
            .iter()
            .filter(|f| f.head_version > f.base_version)
            .count() as i64,
    };
    let missing = (p.folder_state != FolderState::Ok).then(|| {
        let gone: Vec<String> = on_disk
            .iter()
            .filter(|f| {
                platform::long_path(&folder.join(&f.path))
                    .symlink_metadata()
                    .is_err()
            })
            .map(|f| f.path.clone())
            .collect();
        MissingFiles {
            count: gone.len() as i64,
            paths: gone.into_iter().take(MISSING_SHOWN).collect(),
        }
    });
    let mut repositories = Vec::new();
    let mut shortcuts = Vec::new();
    let mut share_to = None;
    for repository in store.project_repositories(&p.id)? {
        let r = store.repository(&repository, Millis::ZERO)?;
        for s in store.shortcuts(&repository)? {
            shortcuts.push(shortcut_view(&s, surface));
        }
        if p.home == rules::repository::Home::Machine
            && share_to.is_none()
            && let Some(team) = &r.team_id
        {
            // The store keeps no team names: the team is named by its id (PF22).
            share_to = Some(api::project::TeamRef {
                id: api::TeamId::new(team),
                name: team.clone(),
            });
        }
        repositories.push(RepositoryRef {
            id: api::RepositoryId::new(r.id),
            name: r.name,
            home: r.home.into(),
        });
    }
    let stopped = p.stopped.as_ref().and_then(|v| {
        Some(ErrorDetail {
            code: rules::Code::parse(v.get("code")?.as_str()?)?.into(),
            message: v.get("message")?.as_str()?.to_owned(),
        })
    });
    Ok(LocalProjectView {
        project: ProjectRef {
            id: api::ProjectId::new(&p.id),
            name: p.name.clone(),
        },
        home: p.home.into(),
        team: p.team_id.as_deref().map(api::TeamId::new),
        team_name: None,
        follow: p.follow.into(),
        folder: folder.to_string_lossy().into_owned(),
        folder_state: p.folder_state.into(),
        missing,
        repositories,
        shortcuts,
        counts,
        last_sync_at: p.last_sync_at.map(|m| Time(m.0)),
        stopped,
        share_to,
        actions: action_views(local_project_actions(
            p.follow,
            p.home,
            p.folder_state,
            &actor(surface),
        )),
    })
}

/// `local_projects`.
pub fn projects(
    store: &mut Store,
    folders: &platform::Folders,
    surface: Surface,
) -> Result<LocalProjects, FilesError> {
    let mut out = Vec::new();
    for p in store.projects()? {
        out.push(project_view(store, folders, &p, surface)?);
    }
    Ok(LocalProjects { projects: out })
}

/// `local_project_files`: every file on disk or waiting to be sent, by path.
pub fn files(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
) -> Result<LocalProjectFiles, FilesError> {
    let blobs = Blobs::new(folders);
    let p = store.project(project)?;
    let rows = store.files(&p.id)?;
    let mut files = Vec::new();
    let mut more = false;
    for f in rows
        .iter()
        .filter(|f| f.on_disk || f.sync != FileSync::Synced)
    {
        if files.len() >= pf::LIST_LIMIT {
            more = true;
            break;
        }
        files.push(file_view(store, &blobs, f));
    }
    Ok(LocalProjectFiles {
        project: ProjectRef {
            id: api::ProjectId::new(&p.id),
            name: p.name,
        },
        files,
        more,
    })
}

fn file_of(store: &mut Store, project: &str, file: &str) -> Result<FileRow, FilesError> {
    let f = store.file(file)?;
    if f.project_id != project {
        return Err(refused(Code::NotFound, "No such file in this project."));
    }
    Ok(f)
}

/// `local_project_file_versions`: this machine's history of one file, newest first.
pub fn versions(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    file: &str,
) -> Result<LocalFileVersions, FilesError> {
    let f = file_of(store, project, file)?;
    let blobs = Blobs::new(folders);
    let versions = store
        .versions(&f.id)?
        .into_iter()
        .map(|v| LocalFileVersion {
            n: v.n,
            kind: v.kind.into(),
            at: Time(v.at.0),
            made_by: v.made_by.into(),
            size: v.size,
            server_version: v.server_version,
            kept: v.sha256.as_deref().is_some_and(|s| blobs.has(s)),
        })
        .collect();
    Ok(LocalFileVersions {
        file: file_view(store, &blobs, &f),
        versions,
    })
}

/// `local_project_file_restore`: version `n`'s bytes become the file's content again, if the
/// disk still holds what the person saw.
pub fn restore(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    file: &str,
    body: &LocalFileRestore,
    now: Millis,
) -> Result<LocalFileView, FilesError> {
    let f = file_of(store, project, file)?;
    let v = store
        .versions(&f.id)?
        .into_iter()
        .find(|v| v.n == body.n)
        .ok_or_else(|| {
            refused(
                Code::NotFound,
                format!("No version {} of {}.", body.n, f.path),
            )
        })?;
    if v.kind == VersionKind::Delete {
        return Err(refused(
            Code::BadInput,
            "That version is a delete. Pick a version with content.",
        ));
    }
    let Some(sha) = v.sha256 else {
        return Err(refused(Code::NotFound, "That version has no content."));
    };
    let bytes = Blobs::new(folders).get(&sha).map_err(|_| {
        refused(
            Code::NotFound,
            "That version isn't kept on this machine any more.",
        )
    })?;
    let blobs = Blobs::new(folders);
    let row = super::local::write_bytes(
        store,
        folders,
        project,
        &f.path,
        &bytes,
        body.seen.as_deref(),
        VersionSource::Folder,
        None,
        now,
    )?;
    Ok(file_view(store, &blobs, &row))
}

/// `local_project_folder`: the person's decision on a missing folder, or on many files gone at
/// once. `seen` must be the state the person saw, else `stale`.
pub fn folder_decision(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    body: &FolderDecision,
    surface: Surface,
    now: Millis,
) -> Result<LocalProjectView, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person decides this. Ask your person to run this.",
        ));
    }
    let _lock = lock_project(folders, project)?;
    let p = store.project(project)?;
    let seen = body.seen.0;
    if p.folder_state != seen {
        return Err(FilesError::Refused(Refusal::new(Code::Stale)));
    }
    let folder = folder_of(folders, &p);
    match body.decision.0 {
        FolderChoice::PutBack => {
            make_folder(&p, &folder)?;
            let rows = store.files(&p.id)?;
            put_back(store, &Blobs::new(folders), &rows, &folder, now)?;
            store.folder_move(&p.id, FolderMove::PutBack, seen)?;
        }
        FolderChoice::DeleteThem => {
            // The deletes are recorded now, so the next scan doesn't stop at the same guard.
            for f in store.files(&p.id)? {
                if f.on_disk
                    && platform::long_path(&folder.join(&f.path))
                        .symlink_metadata()
                        .is_err()
                {
                    store.record_change(
                        &store::DiskChange {
                            project: p.id.clone(),
                            path: f.path.clone(),
                            new_id: uuid::Uuid::new_v4().to_string(),
                            content: None,
                            seen: f.disk_sha256.clone(),
                            made_by: VersionSource::Folder,
                            session: None,
                        },
                        now,
                    )?;
                }
            }
            store.folder_move(&p.id, FolderMove::DeleteThem, seen)?;
            make_folder(&p, &folder)?;
        }
    }
    let p = store.project(project)?;
    project_view(store, folders, &p, surface)
}

/// `local_project_follow`.
pub fn follow(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    body: &FollowSet,
    surface: Surface,
) -> Result<LocalProjectView, FilesError> {
    let p = store.set_follow(project, body.follow.0, &actor(surface))?;
    project_view(store, folders, &p, surface)
}

/// `local_project_share`: a project of this machine starts its way to a team. The core's next
/// pass asks the server.
pub fn share(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    body: &ProjectShare,
    surface: Surface,
) -> Result<LocalProjectView, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person shares a project. Ask your person to run this.",
        ));
    }
    let p = store.project_home(
        project,
        rules::project::ProjectHomeMove::Share,
        Some(body.team.as_str()),
    )?;
    project_view(store, folders, &p, surface)
}

/// `local_repository_project`: a repository of this machine moves to another project, or to a
/// new one (`name`).
pub fn repository_project(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    body: &RepositoryProjectSet,
    surface: Surface,
) -> Result<LocalProjectView, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person moves a repository to another project. Ask your person to run this.",
        ));
    }
    let to = body.project.as_str();
    if store.project(to).is_err() {
        let Some(name) = &body.name else {
            return Err(refused(
                Code::NotFound,
                "No such project. Give a name to make it.",
            ));
        };
        rules::project::check_name(name)?;
        let taken: Vec<String> = store.projects()?.into_iter().map(|p| p.folder).collect();
        let mut folder = name.clone();
        let mut n = 2;
        while taken.contains(&folder) {
            folder = rules::project::next_name(name, n);
            n += 1;
        }
        store.create_project(to, name, &folder)?;
    }
    let p = store.set_repository_project(repository, to, body.seen.as_ref().map(|s| s.as_str()))?;
    project_view(store, folders, &p, surface)
}

/// A shortcut as the app shows it. The store keeps neither its maker nor its time: those are
/// the server's, for a team repository.
pub fn shortcut_view(s: &store::ShortcutRow, surface: Surface) -> ShortcutView {
    ShortcutView {
        id: api::ShortcutId::new(&s.id),
        repository: api::RepositoryId::new(&s.repository_id),
        source: ProjectRef {
            id: api::ProjectId::new(&s.source_project_id),
            name: s.source_name.clone(),
        },
        prefix: s.prefix.clone(),
        status: s.status.into(),
        created_by: None,
        created_at: Time(0),
        actions: action_views(rules::project::shortcut_actions(
            s.status,
            true,
            &actor(surface),
        )),
    }
}

/// `local_shortcut`: a repository of this machine reads a part of another project.
pub fn put_shortcut(
    store: &mut Store,
    repository: &str,
    shortcut: &str,
    body: &api::project::ShortcutPut,
    surface: Surface,
) -> Result<ShortcutView, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person makes a shortcut. Ask your person to run this.",
        ));
    }
    let s = store.put_shortcut(shortcut, repository, body.source.as_str(), &body.prefix)?;
    Ok(shortcut_view(&s, surface))
}

/// `local_shortcut_remove`.
pub fn remove_shortcut(
    store: &mut Store,
    repository: &str,
    shortcut: &str,
    surface: Surface,
) -> Result<ShortcutView, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person removes a shortcut. Ask your person to run this.",
        ));
    }
    let s = store.remove_shortcut(shortcut)?;
    if s.repository_id != repository {
        return Err(refused(
            Code::NotFound,
            "No such shortcut in this repository.",
        ));
    }
    Ok(shortcut_view(&s, surface))
}
