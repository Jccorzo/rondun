//! The local socket's project routes (plan 07, 4.6): what the desktop app shows of each project
//! on this machine, and the decisions a person makes there. Answered from the store and the
//! folder; the socket pokes the core after every write, so a pass follows at once.

use super::blobs::Blobs;
use super::{FilesError, folder_of, lock_project, locked, make_folder, put_back};
use api::local::{
    LocalFileCreate, LocalFileMove, LocalPlanView, LocalPlans, LocalSessionPlan,
    LocalSessionWorkspace, LocalSessionsSummary, PlanStepView, PlanSummary, SessionActivitySummary,
    SessionChangedFile, SessionFileTouch, SessionWorkspaceAccess,
};
use api::project::{
    FileCounts, FolderDecision, FollowSet, LocalFileContent, LocalFileDeleteResult,
    LocalFileRestore, LocalFileVersion, LocalFileVersions, LocalFileView, LocalFilesDelete,
    LocalFilesDeleted, LocalProjectFiles, LocalProjectView, LocalProjects, MissingFiles,
    ProjectRef, ProjectShare, RepositoryProjectSet, ShortcutView,
};
use api::views::{RepositoryRef, action_views};
use api::{ErrorBody, ErrorDetail, Time};
use rules::actions::{Actor, Surface};
use rules::project::{FolderChoice, FolderMove, FolderState, local_project_actions};
use rules::project_file::{self as pf, FileSync, VersionKind, VersionSource};
use rules::project_presence::Presence;
use rules::repository::Home;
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
    let copy = super::resolve::copy_view(store, f);
    let transfer = store
        .transfers()
        .ok()
        .and_then(|ts| ts.into_iter().find(|t| t.file_id == f.id));
    let stored = super::stored::local_view(blobs, f, transfer.as_ref()).map(Box::new);
    LocalFileView {
        id: api::ProjectFileId::new(&f.id),
        path: f.path.clone(),
        visibility: pf::visibility(&f.path).into(),
        word: f.word.into(),
        held: f.held.map(Into::into),
        refused,
        // A file not on this machine has the size of the team's newest version.
        size: if f.on_disk || f.presence.is_none() {
            f.disk_size
        } else {
            f.head_size
        },
        changed_at: Time(f.changed_at.0),
        conflict_of,
        seen: f.disk_sha256.clone(),
        plan_of: f.plan_of_session.as_deref().map(api::SessionId::new),
        secret,
        copy,
        stored,
    }
}

/// One project as the app shows it.
pub fn project_view(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    surface: Surface,
) -> Result<LocalProjectView, FilesError> {
    Ok(project_facts(store, folders, p, surface)?.look())
}

/// What the store knows of a project; [`ProjectFacts::look`] adds what only its folders tell. A
/// folder can keep its reader waiting, and nobody should hold the store meanwhile.
pub struct ProjectFacts {
    view: LocalProjectView,
    /// The files that should be in its folder, when that isn't as it should be.
    expected: Option<Vec<String>>,
}

impl ProjectFacts {
    pub fn look(self) -> LocalProjectView {
        let mut view = self.view;
        let folder = std::path::Path::new(&view.folder);
        view.missing = self.expected.map(|expected| {
            let gone: Vec<String> = expected
                .into_iter()
                .filter(|path| {
                    platform::long_path(&folder.join(path))
                        .symlink_metadata()
                        .is_err()
                })
                .collect();
            MissingFiles {
                count: gone.len() as i64,
                paths: gone.into_iter().take(MISSING_SHOWN).collect(),
            }
        });
        for r in &mut view.repository_details {
            if r.is_git {
                r.cloud_agents = crate::local_routes::cloud_agents_in(&r.checkouts);
            }
        }
        view
    }
}

fn team_ref(store: &mut Store, team: &str) -> api::project::TeamRef {
    let name = store.team_name(team).ok().flatten();
    api::project::TeamRef {
        id: api::TeamId::new(team),
        name: name.unwrap_or_else(|| team.to_owned()),
    }
}

fn project_facts(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    surface: Surface,
) -> Result<ProjectFacts, FilesError> {
    let folder = folder_of(folders, p);
    let files = store.files(&p.id)?;
    let on_disk: Vec<&FileRow> = files.iter().filter(|f| f.on_disk).collect();
    // One that went before any server had it waits for nothing.
    let waits = |f: &&FileRow| {
        f.sync == FileSync::Pending && (f.on_disk || f.head_version > 0 || f.write_id.is_some())
    };
    let counts = FileCounts {
        files: on_disk.len() as i64,
        pending: files.iter().filter(waits).count() as i64,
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
        not_here: files
            .iter()
            .filter(|f| matches!(f.presence, Some(Presence::NotHere | Presence::Coming)))
            .count() as i64,
    };
    let expected = (p.folder_state != FolderState::Ok)
        .then(|| on_disk.iter().map(|f| f.path.clone()).collect());
    let mut repositories = Vec::new();
    let mut repository_details = Vec::new();
    let mut shortcuts = Vec::new();
    let mut share_to = None;
    for repository in store.project_repositories(&p.id)? {
        let r = store.repository(&repository, Millis::ZERO)?;
        let mut checkouts = store.checkouts(&r.id, Millis::ZERO)?;
        if checkouts.is_empty() {
            let fallback = crate::local_routes::folder_of(&r.root_key);
            if !fallback.is_empty() {
                checkouts.push(fallback);
            }
        }
        let is_git = !r.root_key.starts_with("folder:");
        let remote = crate::local_routes::remote_of(&r.root_key);
        for s in store.shortcuts(&repository)? {
            shortcuts.push(shortcut_view(&s, surface));
        }
        if p.home == Home::Machine
            && share_to.is_none()
            && let Some(team) = &r.team_id
        {
            share_to = Some(team_ref(store, team));
        }
        let refused = store
            .join_refusal(&r.id, Millis::ZERO)?
            .map(|a| crate::local_routes::detail_of_answer(&a));
        let link = store.project_link(&r.id, super::sync::now())?;
        repository_details.push(api::project::ProjectRepositoryDetail {
            id: api::RepositoryId::new(&r.id),
            team_repository: r.team_repository_id.clone().map(api::RepositoryId::new),
            name: r.name.clone(),
            home: r.home.into(),
            link: Some(link.into()),
            is_git,
            remote,
            checkouts,
            cloud_agents: Vec::new(),
            refused,
        });
        repositories.push(RepositoryRef {
            id: api::RepositoryId::new(r.id),
            name: r.name,
            home: r.home.into(),
            team: r.team_id.map(api::TeamId::new),
        });
    }
    // The team has its repository in another project, where these files aren't.
    let mut repository_now_in = None;
    if let Some(there) = store.now_in(&p.id)? {
        share_to = there
            .team_id
            .as_deref()
            .filter(|_| counts.files > 0)
            .map(|team| team_ref(store, team));
        repository_now_in = Some(ProjectRef {
            id: api::ProjectId::new(&there.id),
            name: there.name,
        });
    }
    // The team has the project, and files in it were saved while it was only here.
    if p.home == Home::Team
        && files
            .iter()
            .any(|f| f.held == Some(pf::HeldBack::NotShared))
        && let Some(team) = p.team_id.as_deref()
    {
        share_to = Some(team_ref(store, team));
    }
    // A project that isn't followed has no pass, so none that stopped either.
    let followed = p.follow == rules::project::Follow::On;
    let last = p.stopped.as_ref().filter(|_| followed);
    let stopped = last.and_then(|v| {
        Some(ErrorDetail {
            code: rules::Code::parse(v.get("code")?.as_str()?)?.into(),
            message: v.get("message")?.as_str()?.to_owned(),
        })
    });
    let team_name = match p.team_id.as_deref() {
        Some(tid) => store.team_name(tid).ok().flatten(),
        None => None,
    };
    let view = LocalProjectView {
        project: ProjectRef {
            id: api::ProjectId::new(&p.id),
            name: p.name.clone(),
        },
        home: p.home.into(),
        team: p.team_id.as_deref().map(api::TeamId::new),
        team_name,
        follow: p.follow.into(),
        folder: folder.to_string_lossy().into_owned(),
        folder_state: p.folder_state.into(),
        missing: None,
        repositories,
        repository_details,
        shortcuts,
        counts,
        last_sync_at: p.last_sync_at.map(|m| Time(m.0)),
        stopped,
        share_to,
        repository_now_in,
        share_refused: if p.home == Home::Machine {
            p.share_refused
                .as_ref()
                .and_then(crate::local_routes::detail_of_kept)
        } else {
            None
        },
        actions: action_views(local_project_actions(
            p.follow,
            p.home,
            p.folder_state,
            &actor(surface),
        )),
    };
    Ok(ProjectFacts { view, expected })
}

/// `local_projects`: what the store knows. The answer looks at the folders.
pub fn projects(
    store: &mut Store,
    folders: &platform::Folders,
    surface: Surface,
) -> Result<Vec<ProjectFacts>, FilesError> {
    let mut out = Vec::new();
    for p in store.projects()? {
        out.push(project_facts(store, folders, &p, surface)?);
    }
    Ok(out)
}

/// The end of [`projects`], without the store.
pub fn projects_answer(facts: Vec<ProjectFacts>) -> LocalProjects {
    LocalProjects {
        projects: facts.into_iter().map(ProjectFacts::look).collect(),
    }
}

/// `local_project_files`: every file on disk, waiting to be sent, or in the file storage and not
/// on this machine, by path.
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
    for f in rows.iter().filter(|f| {
        f.on_disk || f.presence.is_some() || (p.home != Home::Machine && f.sync != FileSync::Synced)
    }) {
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

/// `local_project_file_content`: UTF-8 text preview (up to 256 KiB) of one project file for the
/// desktop viewer, reading from disk or falling back to the local blob store.
pub fn content(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    file: &str,
) -> Result<LocalFileContent, FilesError> {
    const PREVIEW_MAX: usize = 256 * 1024;
    let p = store.project(project)?;
    let f = file_of(store, project, file)?;
    let blobs = Blobs::new(folders);
    let full = folder_of(folders, &p).join(&f.path);
    // A big file is read only as far as the preview goes, never whole.
    let from_disk = || -> Option<(Vec<u8>, i64)> {
        use std::io::Read;
        let file = std::fs::File::open(platform::long_path(&full)).ok()?;
        let size = file.metadata().ok()?.len() as i64;
        let mut bytes = Vec::new();
        file.take(PREVIEW_MAX as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        Some((bytes, size))
    };
    let (bytes, full_size) = match from_disk() {
        Some((b, size)) => (Some(b), Some(size)),
        None => (None, None),
    };
    let bytes = bytes.or_else(|| {
        f.disk_sha256
            .as_deref()
            .or(f.base_sha256.as_deref())
            .and_then(|sha| blobs.get(sha).ok())
            .or_else(|| {
                store.versions(&f.id).ok().and_then(|vs| {
                    vs.into_iter()
                        .find_map(|v| v.sha256.as_deref().and_then(|sha| blobs.get(sha).ok()))
                })
            })
    });
    let file_view = file_view(store, &blobs, &f);
    let Some(bytes) = bytes else {
        return Ok(LocalFileContent {
            size: f.disk_size.unwrap_or(0),
            file: file_view,
            text: None,
            truncated: false,
            binary: false,
        });
    };
    let size = full_size.unwrap_or_else(|| i64::try_from(bytes.len()).unwrap_or(i64::MAX));
    let truncated = bytes.len() > PREVIEW_MAX;
    let slice = &bytes[..bytes.len().min(PREVIEW_MAX)];
    if slice.contains(&0) {
        return Ok(LocalFileContent {
            file: file_view,
            text: None,
            size,
            truncated,
            binary: true,
        });
    }
    match std::str::from_utf8(slice) {
        Ok(s) => Ok(LocalFileContent {
            file: file_view,
            text: Some(s.to_owned()),
            size,
            truncated,
            binary: false,
        }),
        Err(e) if truncated && e.error_len().is_none() => {
            let valid = std::str::from_utf8(&slice[..e.valid_up_to()]).unwrap_or_default();
            Ok(LocalFileContent {
                file: file_view,
                text: Some(valid.to_owned()),
                size,
                truncated: true,
                binary: false,
            })
        }
        Err(_) => Ok(LocalFileContent {
            file: file_view,
            text: None,
            size,
            truncated,
            binary: true,
        }),
    }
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

/// `local_project_files_delete`: several files deleted from the project's folder at once, each
/// recorded as a person's delete for the core to send (`local::delete_files`). Only a person.
pub fn delete_files(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    body: &LocalFilesDelete,
    surface: Surface,
    now: Millis,
) -> Result<LocalFilesDeleted, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person deletes project files from the app.",
        ));
    }
    let asked: Vec<(String, Option<String>)> = body
        .files
        .iter()
        .map(|f| (f.file.as_str().to_owned(), f.seen.clone()))
        .collect();
    let done = super::local::delete_files(store, folders, project, &asked, now)?;
    let blobs = Blobs::new(folders);
    let results = done
        .into_iter()
        .map(|(id, r)| match r {
            Ok(row) => LocalFileDeleteResult {
                id: api::ProjectFileId::new(&id),
                file: Some(file_view(store, &blobs, &row)),
                error: None,
            },
            Err(e) => LocalFileDeleteResult {
                id: api::ProjectFileId::new(&id),
                file: None,
                error: Some(ErrorBody::from_refusal(&e.refusal(), None)),
            },
        })
        .collect();
    Ok(LocalFilesDeleted { results })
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
/// pass asks the server. For one that is this team's already, the files that wait for this yes
/// (`rules::project_file::HeldBack::NotShared`) are sent, and asked again it changes nothing.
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
    let p = store.project(project)?;
    let is_its = p.home == Home::Team && p.team_id.as_deref() == Some(body.team.as_str());
    let p = if is_its {
        store.share_waiting(project)?;
        p
    } else {
        store.project_home(
            project,
            rules::project::ProjectHomeMove::Share,
            Some(body.team.as_str()),
        )?
    };
    project_view(store, folders, &p, surface)
}

/// `local_repository_project`: a repository of this machine moves to another project, or to a
/// new one (`name`). Asked again, it changes nothing. The copies in its checkouts are made after
/// the answer, by the core's next pass: a checkout can keep its reader waiting, and a person who
/// got no answer would make the project again.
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
    let p = store.repository_into(
        repository,
        body.project.as_str(),
        body.name.as_deref(),
        &|name: &str| super::still_holds(folders, name),
        body.seen.as_ref().map(|s| s.as_str()),
    )?;
    project_view(store, folders, &p, surface)
}

/// `local_repository_project_remove`: unlinks a local repository from its project without deleting
/// any files.
pub fn detach_repository_project(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    surface: Surface,
) -> Result<LocalProjectView, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person unlinks a repository from a project. Ask your person to run this.",
        ));
    }
    let p = store.detach_repository_project(repository)?;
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

/// `local_project_file_create`: create a new text file in a project from the desktop app.
pub fn create_file(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    body: &LocalFileCreate,
    surface: Surface,
    now: Millis,
) -> Result<LocalFileView, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person creates project files from the app.",
        ));
    }
    let row = super::local::write_text(
        store,
        folders,
        project,
        &body.path,
        &body.content,
        None,
        VersionSource::Folder,
        None,
        now,
    )?;
    Ok(file_view(store, &Blobs::new(folders), &row))
}

fn free_dest_path(
    store: &mut Store,
    project: &str,
    path: &str,
    folder: &std::path::Path,
) -> Result<String, FilesError> {
    if store.file_at(project, path)?.is_none() && !folder.join(path).exists() {
        return Ok(path.to_owned());
    }
    let (dir, name) = match path.rsplit_once('/') {
        Some((d, n)) => (Some(d), n),
        None => (None, path),
    };
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 2u32.. {
        let candidate = match dir {
            Some(d) => format!("{d}/{stem}-{n}{ext}"),
            None => format!("{stem}-{n}{ext}"),
        };
        if store.file_at(project, &candidate)?.is_none() && !folder.join(&candidate).exists() {
            return Ok(candidate);
        }
    }
    unreachable!("a free path is always found")
}

/// `local_project_file_move`: move a plan or context file from one project into another.
pub fn move_file(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    file: &str,
    body: &LocalFileMove,
    surface: Surface,
    now: Millis,
) -> Result<LocalFileView, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person moves project files between projects.",
        ));
    }
    let target = body.target_project.as_str();
    if target == project {
        return Err(refused(
            Code::BadInput,
            "This file is already in that project.",
        ));
    }
    let src_proj = store.project(project)?;
    let dst_proj = store.project(target)?;
    if dst_proj.read_only {
        return Err(refused(
            Code::NotAllowed,
            "Can't move files into a read-only shortcut project.",
        ));
    }
    let row = store.file(file)?;
    if row.project_id != project {
        return Err(refused(Code::NotFound, "No such file in this project."));
    }
    let src_folder = folder_of(folders, &src_proj);
    let src_disk = src_folder.join(&row.path);
    let src_long = platform::long_path(&src_disk);
    let blobs = Blobs::new(folders);
    let bytes = match std::fs::read(&src_long) {
        Ok(b) => b,
        Err(_) => {
            let Some(sha) = row.disk_sha256.as_deref() else {
                return Err(refused(
                    Code::NotFound,
                    "This file isn't available on this computer yet.",
                ));
            };
            blobs.get(sha)?
        }
    };
    let dst_folder = folder_of(folders, &dst_proj);
    let dest_path = free_dest_path(store, target, &row.path, &dst_folder)?;
    let moved = super::local::write_bytes(
        store,
        folders,
        target,
        &dest_path,
        &bytes,
        None,
        VersionSource::Folder,
        None,
        now,
    )?;
    if let Some(sid) = row.plan_of_session.as_deref() {
        let _ = store.set_session_plan_file(sid, &moved.id);
    }
    // Remove from source project (disk + store delete record so team sync propagates cleanly).
    {
        let (_src_lock, src) = locked(store, folders, project)?;
        let src_long = platform::long_path(&folder_of(folders, &src).join(&row.path));
        match std::fs::remove_file(&src_long) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        store.record_change(
            &store::DiskChange {
                project: src_proj.id.clone(),
                path: row.path.clone(),
                new_id: super::new_id(),
                content: None,
                seen: row.disk_sha256.clone(),
                made_by: VersionSource::Folder,
                session: None,
            },
            now,
        )?;
    }
    let _ = super::mirror::sync_project_mirrors(store, folders, project);
    Ok(file_view(store, &blobs, &moved))
}

/// `local_project_delete`: remove a project from this computer, keeping linked git repositories
/// untouched.
pub fn delete_project(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    surface: Surface,
) -> Result<LocalProjectView, FilesError> {
    if !surface.is_person() {
        return Err(refused(
            Code::NotAllowed,
            "Only a person removes a project.",
        ));
    }
    let existing = store.project(project)?;
    let view = project_view(store, folders, &existing, surface)?;
    let folder = folder_of(folders, &existing);
    store.delete_project(project)?;
    let root = folders.projects();
    // Another project's files stay, whatever this one's row says of the folder.
    let is_its_own = super::marker::Marker::read(&folder).is_none_or(|m| m.project == project);
    if is_its_own && folder.starts_with(root) && folder != root {
        let _ = std::fs::remove_dir_all(platform::long_path(&folder));
    }
    Ok(view)
}

fn read_plan_markdown(
    folders: &platform::Folders,
    project: &ProjectRow,
    file: &FileRow,
) -> Option<String> {
    let full = folder_of(folders, project).join(&file.path);
    if let Ok(text) = std::fs::read_to_string(platform::long_path(&full)) {
        return Some(text);
    }
    let sha = file.disk_sha256.as_deref()?;
    let bytes = Blobs::new(folders).get(sha).ok()?;
    String::from_utf8(bytes).ok()
}

fn is_plan_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md")
        && (lower.starts_with("plans/")
            || lower.starts_with("personal/plans/")
            || lower.contains("/plans/"))
}

fn prompt_mentions_path(prompt: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(idx) = prompt[start..].find(needle) {
        let abs = start + idx;
        let before_ok = abs == 0
            || !prompt[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
        let after = abs + needle.len();
        let after_ok = after == prompt.len()
            || !prompt[after..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '\\'));
        if before_ok && after_ok {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

fn normalize_slashes(s: &str) -> String {
    s.replace('\\', "/")
}

fn home_prefix() -> Option<String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| {
            normalize_slashes(&h.to_string_lossy())
                .trim_end_matches('/')
                .to_owned()
        })
        .filter(|h| !h.is_empty())
}

fn find_plan_in_prompts(
    store: &mut Store,
    folders: &platform::Folders,
    session: &store::SessionRow,
    now: Millis,
) -> Result<Option<(ProjectRow, FileRow)>, FilesError> {
    let prompts = store.prompts(&session.id, now)?;
    if prompts.is_empty() {
        return Ok(None);
    }
    let own_project = store.project_of(&session.repository_id)?;
    let mut projects: Vec<ProjectRow> = Vec::new();
    if let Some(own) = own_project.clone() {
        projects.push(own);
    }
    for p in store.projects()? {
        if !projects.iter().any(|x| x.id == p.id) {
            projects.push(p);
        }
    }
    let home = home_prefix();
    let own_id = own_project.as_ref().map(|p| p.id.as_str());
    for prompt_raw in prompts.iter().rev() {
        let prompt = normalize_slashes(prompt_raw);
        for proj in &projects {
            let proj_dir = normalize_slashes(&folder_of(folders, proj).to_string_lossy())
                .trim_end_matches('/')
                .to_owned();
            let tilde_dir = home.as_deref().and_then(|h| {
                proj_dir
                    .strip_prefix(h)
                    .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                    .map(|rest| format!("~{rest}"))
            });
            let is_own = own_id == Some(proj.id.as_str());
            let mut files: Vec<FileRow> = store
                .files(&proj.id)?
                .into_iter()
                .filter(|f| f.on_disk && f.path.to_ascii_lowercase().ends_with(".md"))
                .collect();
            // Match longer paths first so specific paths win before shorter suffixes.
            files.sort_by_key(|a| std::cmp::Reverse(a.path.len()));
            for f in files {
                let rel = normalize_slashes(&f.path);
                let full = format!("{proj_dir}/{rel}");
                let mirror_rel = format!(".rondun/files/{}/{rel}", proj.folder);
                let matched_full = prompt_mentions_path(&prompt, &full);
                let matched_mirror = prompt_mentions_path(&prompt, &mirror_rel);
                let matched_tilde = tilde_dir
                    .as_deref()
                    .is_some_and(|td| prompt_mentions_path(&prompt, &format!("{td}/{rel}")));
                let matched_rel =
                    is_own && is_plan_path(&rel) && prompt_mentions_path(&prompt, &rel);
                if matched_full || matched_mirror || matched_tilde || matched_rel {
                    return Ok(Some((proj.clone(), f)));
                }
            }
        }
    }
    Ok(None)
}

fn find_plan_for_single_session(
    store: &mut Store,
    folders: &platform::Folders,
    session: &store::SessionRow,
    now: Millis,
) -> Result<Option<(ProjectRow, FileRow)>, FilesError> {
    if let Some(f) = store.session_plan_file(&session.id)?
        && let Ok(proj) = store.project(&f.project_id)
    {
        return Ok(Some((proj, f)));
    }
    if let Some(claim) = store.held_claim(&session.id, now)?
        && let Some(proj) = store.project_of(&session.repository_id)?
    {
        let blobs = Blobs::new(folders);
        let _ = super::find::read_plan_items(store, &blobs, &proj.id);
        if let Some(f) = store
            .item_plans(&proj.id, &claim.item_id)?
            .into_iter()
            .next()
        {
            return Ok(Some((proj, f)));
        }
    }
    for row in store.session_access(&session.id)? {
        if is_plan_path(&row.path)
            && let Ok(proj) = store.project(&row.project_id)
            && let Some(f) = store
                .files(&proj.id)?
                .into_iter()
                .find(|f| f.on_disk && f.path == row.path)
        {
            return Ok(Some((proj, f)));
        }
    }
    find_plan_in_prompts(store, folders, session, now)
}

fn find_plan_for_session(
    store: &mut Store,
    folders: &platform::Folders,
    session: &store::SessionRow,
    now: Millis,
) -> Result<Option<(ProjectRow, FileRow)>, FilesError> {
    if let Some(found) = find_plan_for_single_session(store, folders, session, now)? {
        return Ok(Some(found));
    }
    // Follow the handover chain (`to_session -> from_session`) so a continued session inherits the
    // original session's linked plan automatically.
    let mut cur_id = session.id.clone();
    for _ in 0..8 {
        let Some(t) = store.takeover_of_session(&cur_id, now)? else {
            break;
        };
        if t.from_session == cur_id {
            break;
        }
        let Ok(prev) = store.session(&t.from_session, now) else {
            break;
        };
        if let Some(found) = find_plan_for_single_session(store, folders, &prev, now)? {
            return Ok(Some(found));
        }
        cur_id = prev.id;
    }
    Ok(None)
}

fn is_launch_boilerplate(title: &str) -> bool {
    let t = title.trim();
    t.starts_with("Read and implement the plan at")
        || t.starts_with("Read the plan draft at")
        || t.starts_with("Another coding agent (")
        || t.starts_with("Continue this work from ")
}

fn inherited_handover_title(store: &mut Store, session_id: &str, now: Millis) -> Option<String> {
    let mut cur_id = session_id.to_owned();
    for _ in 0..8 {
        let t = store.takeover_of_session(&cur_id, now).ok()??;
        if t.from_session == cur_id {
            return None;
        }
        let prev = store.session(&t.from_session, now).ok()?;
        if let Some(title) = prev
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !is_launch_boilerplate(s))
        {
            return Some(title.to_owned());
        }
        cur_id = prev.id;
    }
    None
}

fn extract_plan_heading(markdown: &str, file_path: &str) -> Option<String> {
    let heading = markdown
        .lines()
        .map(str::trim)
        .find_map(|line| {
            line.strip_prefix("# ")
                .map(str::trim)
                .filter(|h| !h.is_empty())
        })
        .map(str::to_owned)
        .or_else(|| {
            let file = file_path.rsplit('/').next().unwrap_or(file_path);
            let stem = file.strip_suffix(".md").unwrap_or(file).trim();
            (!stem.is_empty()).then(|| stem.replace('-', " "))
        })?;
    let mut out: String = heading.chars().take(80).collect();
    if heading.chars().count() > 80 {
        out.push('…');
    }
    Some(out)
}

/// The titles a board's sessions get in place of a generic plan-launch or handover prompt, or of
/// none: the `# Heading` of the session's plan, else the title of the session it continues.
#[derive(Default)]
pub struct BoardTitles(Vec<TitleOf>);

/// Where one session's title is.
struct TitleOf {
    session: api::SessionId,
    /// The file of its plan, and the project it is in.
    plan: Option<(ProjectRow, FileRow)>,
    /// The title of the session it continues.
    inherited: Option<String>,
}

/// Which titles `board` gets, as far as the store says it.
pub fn board_titles(
    store: &mut Store,
    folders: &platform::Folders,
    board: &api::requests::Board,
    now: Millis,
) -> BoardTitles {
    let mut found = Vec::new();
    for sv in &board.sessions {
        let should_enrich = sv
            .title
            .as_deref()
            .is_none_or(|t| t.trim().is_empty() || is_launch_boilerplate(t));
        if !should_enrich {
            continue;
        }
        let Ok(session) = store.session(sv.id.as_str(), now) else {
            continue;
        };
        let plan = find_plan_for_session(store, folders, &session, now)
            .ok()
            .flatten();
        let inherited = inherited_handover_title(store, &session.id, now);
        if plan.is_some() || inherited.is_some() {
            found.push(TitleOf {
                session: sv.id.clone(),
                plan,
                inherited,
            });
        }
    }
    BoardTitles(found)
}

impl BoardTitles {
    /// Whether a plan is to be read for one of them.
    pub fn need_files(&self) -> bool {
        self.0.iter().any(|t| t.plan.is_some())
    }

    /// Puts what the store knows on the board.
    pub fn put(&self, board: &mut api::requests::Board) {
        for t in &self.0 {
            set_title(board, &t.session, t.inherited.clone());
        }
    }

    /// Reads the plans and puts their headings on the board. Called without the store.
    pub fn read(self, folders: &platform::Folders, board: &mut api::requests::Board) {
        for t in self.0 {
            let heading = t.plan.and_then(|(project, file)| {
                let text = read_plan_markdown(folders, &project, &file)?;
                extract_plan_heading(&text, &file.path)
            });
            set_title(board, &t.session, heading);
        }
    }
}

fn set_title(board: &mut api::requests::Board, id: &api::SessionId, title: Option<String>) {
    if let Some(title) = title
        && let Some(sv) = board.sessions.iter_mut().find(|s| s.id == *id)
    {
        sv.title = Some(title);
    }
}

fn plan_summary_of(parsed: &pf::ParsedPlan) -> PlanSummary {
    let c = parsed.counts();
    PlanSummary {
        done: c.done,
        in_progress: c.in_progress,
        pending: c.pending,
        dropped: c.dropped,
        current_step: c.current_step,
    }
}

/// `local_session_plan`: the parsed plan steps and markdown for one session. The store says which
/// file it is; what this returns reads it and is called without the store.
pub fn session_plan(
    store: &mut Store,
    folders: &platform::Folders,
    session_id: &str,
    now: Millis,
) -> Result<impl FnOnce(&platform::Folders) -> LocalSessionPlan + use<>, FilesError> {
    let session = store.session(session_id, now)?;
    let plan = find_plan_for_session(store, folders, &session, now)?;
    Ok(move |folders: &platform::Folders| session_plan_of(folders, &session, plan))
}

fn session_plan_of(
    folders: &platform::Folders,
    session: &store::SessionRow,
    plan: Option<(ProjectRow, FileRow)>,
) -> LocalSessionPlan {
    let Some((project, file)) = plan else {
        return LocalSessionPlan {
            session: api::SessionId::new(&session.id),
            project: None,
            file_path: None,
            approved: None,
            summary: None,
            steps: Vec::new(),
            markdown: None,
        };
    };
    let markdown = read_plan_markdown(folders, &project, &file);
    let (approved, summary, steps) = match markdown.as_deref() {
        Some(text) => {
            let parsed = pf::parse_plan_steps(text);
            let sum = plan_summary_of(&parsed);
            let steps = parsed
                .steps
                .into_iter()
                .map(|s| PlanStepView {
                    text: s.text,
                    status: s.status.into(),
                })
                .collect();
            (parsed.approved, Some(sum), steps)
        }
        None => (None, None, Vec::new()),
    };
    LocalSessionPlan {
        session: api::SessionId::new(&session.id),
        project: Some(api::ProjectId::new(&project.id)),
        file_path: Some(file.path),
        approved,
        summary,
        steps,
        markdown,
    }
}

/// `local_session_workspace`: which project folders a session can access and which project files
/// it has read or written.
pub fn session_workspace(
    store: &mut Store,
    folders: &platform::Folders,
    session_id: &str,
    now: Millis,
) -> Result<LocalSessionWorkspace, FilesError> {
    let session = store.session(session_id, now)?;
    let scope = store.scope_of(&session.repository_id)?;
    let mut workspaces = Vec::new();
    if let Some(own_id) = &scope.own
        && let Ok(p) = store.project(own_id)
    {
        workspaces.push(SessionWorkspaceAccess {
            project: ProjectRef {
                id: api::ProjectId::new(&p.id),
                name: p.name.clone(),
            },
            folder: folder_of(folders, &p).to_string_lossy().into_owned(),
            prefix: String::new(),
            access: "write".into(),
            via: "Repository project".into(),
        });
    }
    for (src_id, prefix) in &scope.shortcuts {
        if let Ok(p) = store.project(src_id) {
            workspaces.push(SessionWorkspaceAccess {
                project: ProjectRef {
                    id: api::ProjectId::new(&p.id),
                    name: p.name.clone(),
                },
                folder: folder_of(folders, &p).to_string_lossy().into_owned(),
                prefix: prefix.clone(),
                access: "read".into(),
                via: "Read-only shortcut".into(),
            });
        }
    }
    let activity = store
        .session_access(&session.id)?
        .into_iter()
        .map(|row| SessionFileTouch {
            project: ProjectRef {
                id: api::ProjectId::new(&row.project_id),
                name: row.project_name,
            },
            path: row.path,
            access: row.access,
            source: row.source,
            at: Time(row.at.0),
        })
        .collect();
    let touched = store.touched(&session.id, now)?;
    let saved = checkpoint::Shelf::new(folders.checkpoints()).newest(&session.id, now);
    let counted_at = saved.as_ref().map(|s| s.facts.saved_at);
    let changed = changed_files(
        touched,
        saved.as_ref().map_or(&[][..], |s| &s.facts.code.changed),
    );
    Ok(LocalSessionWorkspace {
        session: api::SessionId::new(&session.id),
        workspaces,
        activity,
        changed,
        counted_at,
    })
}

/// The repository files a session changed: the ones it edited, newest first, then the others
/// its newest checkpoint holds, in its order (by path). Each has the checkpoint's line counts
/// when the checkpoint lists it. With no checkpoint (no git, or not a repository) the edited
/// files come without counts.
fn changed_files(
    touched: Vec<(String, Millis)>,
    saved: &[checkpoint::capture::Changed],
) -> Vec<SessionChangedFile> {
    let counts = |path: &str| {
        saved
            .iter()
            .find(|c| c.path == path)
            .map_or((None, None), |c| (c.added, c.removed))
    };
    let mut out: Vec<SessionChangedFile> = touched
        .into_iter()
        .map(|(path, at)| {
            let (added, removed) = counts(&path);
            SessionChangedFile {
                path,
                at: Some(at.into()),
                added,
                removed,
            }
        })
        .collect();
    for c in saved {
        if !out.iter().any(|f| f.path == c.path) {
            out.push(SessionChangedFile {
                path: c.path.clone(),
                at: None,
                added: c.added,
                removed: c.removed,
            });
        }
    }
    out
}

/// `local_plans`: every plan this machine has, the one changed last first. A plan is a Markdown
/// file under a `plans/` folder of a project, or the file a session's plan was saved to or that
/// a session works from ([`find_plan_for_session`]). Each names the tools whose sessions wrote
/// or carried it, so the app can list the plans of every tool in one place. The store says which
/// files they are; what this returns reads them and is called without the store.
pub fn plans(
    store: &mut Store,
    folders: &platform::Folders,
    now: Millis,
) -> Result<impl FnOnce(&platform::Folders) -> LocalPlans + use<>, FilesError> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut session_ids = BTreeSet::new();
    for repo in store.repositories(now)? {
        for s in store.open_sessions(&repo.id, now)? {
            session_ids.insert(s.id);
        }
    }
    for row in store.all_session_access(now)? {
        session_ids.insert(row.session_id);
    }
    let projects = store.projects()?;
    let mut files_of = Vec::with_capacity(projects.len());
    for p in &projects {
        let files = store.files(&p.id)?;
        for f in &files {
            if let Some(sid) = &f.plan_of_session {
                session_ids.insert(sid.clone());
            }
        }
        files_of.push(files);
    }
    // Each file's sessions: the one the plan was saved from, and the ones that continued it.
    let mut sessions_of: BTreeMap<String, Vec<store::SessionRow>> = BTreeMap::new();
    for sid in session_ids {
        let Ok(s) = store.session(&sid, now) else {
            continue;
        };
        if let Some((_, file)) = find_plan_for_session(store, folders, &s, now)? {
            sessions_of.entry(file.id).or_default().push(s);
        }
    }

    let mut found = Vec::new();
    for (p, files) in projects.into_iter().zip(files_of) {
        let mut of_project = Vec::new();
        for f in files {
            let sessions = sessions_of.remove(&f.id).unwrap_or_default();
            let is_plan =
                is_plan_path(&f.path) || f.plan_of_session.is_some() || !sessions.is_empty();
            if is_plan && f.on_disk && f.conflict_of.is_none() {
                of_project.push((f, sessions));
            }
        }
        found.push((p, of_project));
    }
    Ok(move |folders: &platform::Folders| plans_of(folders, found, now))
}

/// Plan files by project, each with the sessions that wrote or carried it.
type PlanFiles = Vec<(ProjectRow, Vec<(FileRow, Vec<store::SessionRow>)>)>;

fn plans_of(folders: &platform::Folders, found: PlanFiles, now: Millis) -> LocalPlans {
    let mut plans = Vec::new();
    for (p, files) in found {
        for (f, mut sessions) in files {
            let text = read_plan_markdown(folders, &p, &f);
            let parsed = text
                .as_deref()
                .map(pf::parse_plan_steps)
                .unwrap_or_default();
            sessions.sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
            let mut agents: Vec<api::OpenWord<rules::session::Agent>> = Vec::new();
            for s in &sessions {
                let agent = s.agent.into();
                if !agents.contains(&agent) {
                    agents.push(agent);
                }
            }
            // The session to open: one still open before an ended one, then the newest event.
            let session = sessions
                .iter()
                .max_by_key(|s| (s.ended_at.is_none(), s.last_event_at, s.id.as_str()))
                .map(|s| api::SessionId::new(&s.id));
            plans.push(LocalPlanView {
                project: ProjectRef {
                    id: api::ProjectId::new(&p.id),
                    name: p.name.clone(),
                },
                file: api::ProjectFileId::new(&f.id),
                title: pf::plan_title(&f.path, text.as_deref()),
                visibility: pf::visibility(&f.path).into(),
                approved: parsed.approved,
                summary: plan_summary_of(&parsed),
                session,
                agents,
                changed_at: Time(f.changed_at.0),
                path: f.path,
            });
        }
    }
    plans.sort_by(|a, b| {
        (std::cmp::Reverse(a.changed_at), &a.project.name, &a.path).cmp(&(
            std::cmp::Reverse(b.changed_at),
            &b.project.name,
            &b.path,
        ))
    });
    LocalPlans {
        server_time: Time(now.0),
        plans,
    }
}

/// `local_sessions_summary`: batch plan progress and live project file usage across all local
/// sessions for the desktop Sessions view. The store says which plans they have; what this returns
/// reads them and is called without the store.
pub fn sessions_summary(
    store: &mut Store,
    folders: &platform::Folders,
    now: Millis,
) -> Result<impl FnOnce(&platform::Folders) -> LocalSessionsSummary + use<>, FilesError> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut session_ids = BTreeSet::new();
    for repo in store.repositories(now)? {
        for s in store.open_sessions(&repo.id, now)? {
            session_ids.insert(s.id);
        }
    }
    let mut writes_by_session: BTreeMap<String, Vec<ProjectRef>> = BTreeMap::new();
    let mut reads_by_session: BTreeMap<String, Vec<ProjectRef>> = BTreeMap::new();
    for row in store.all_session_access(now)? {
        session_ids.insert(row.session_id.clone());
        let pref = ProjectRef {
            id: api::ProjectId::new(&row.project_id),
            name: row.project_name,
        };
        let target = if row.access == "write" {
            writes_by_session.entry(row.session_id).or_default()
        } else {
            reads_by_session.entry(row.session_id).or_default()
        };
        if !target.iter().any(|p| p.id == pref.id) {
            target.push(pref);
        }
    }
    for p in store.projects()? {
        for f in store.files(&p.id)? {
            if let Some(sid) = f.plan_of_session {
                session_ids.insert(sid);
            }
        }
    }

    let mut found = Vec::new();
    for sid in session_ids {
        let Ok(s) = store.session(&sid, now) else {
            continue;
        };
        let plan = find_plan_for_session(store, folders, &s, now)?;
        let summary = SessionActivitySummary {
            plan: None,
            writing_projects: writes_by_session.remove(&sid).unwrap_or_default(),
            reading_projects: reads_by_session.remove(&sid).unwrap_or_default(),
            session: api::SessionId::new(sid),
        };
        found.push((summary, plan));
    }
    let asides = card_asides(store, now)?;
    Ok(move |folders: &platform::Folders| {
        let mut sessions = Vec::new();
        for (mut s, plan) in found {
            s.plan = plan
                .and_then(|(project, file)| read_plan_markdown(folders, &project, &file))
                .map(|md| plan_summary_of(&pf::parse_plan_steps(&md)))
                .filter(|sum| sum.done + sum.in_progress + sum.pending + sum.dropped > 0);
            if s.plan.is_some() || !s.writing_projects.is_empty() || !s.reading_projects.is_empty()
            {
                sessions.push(s);
            }
        }
        LocalSessionsSummary {
            server_time: Time(now.0),
            sessions,
            asides,
        }
    })
}

/// Every card put aside, as the store keeps it (`local_card_aside`, `local_card_back` and the
/// sessions summary). Whether each is still aside is for the reader to decide.
pub fn card_asides(
    store: &mut Store,
    now: Millis,
) -> Result<Vec<api::local::CardAside>, store::StoreError> {
    Ok(store
        .asides(now)?
        .into_iter()
        .map(|a| api::local::CardAside {
            card: a.card.into(),
            subject: a.subject,
            mark: a.mark,
            until: a.until.map(Into::into),
            at: a.at.into(),
        })
        .collect())
}

/// `local_project_file_get`: a file in the file storage and not on this machine is fetched
/// (`not_here → coming`). The socket pokes the core: its next pass fetches it.
pub fn get_file(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    file: &str,
) -> Result<LocalFileView, FilesError> {
    let f = file_of(store, project, file)?;
    let row = store.get_asked(&f.id)?;
    Ok(file_view(store, &Blobs::new(folders), &row))
}

/// `local_project_file_free`: the file leaves this machine; the team keeps it. Refused for a
/// file with changes not sent.
pub fn free_file(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    file: &str,
) -> Result<LocalFileView, FilesError> {
    let f = file_of(store, project, file)?;
    let p = store.project(project)?;
    let row = super::presence::free(store, folders, &p, &f.id)?;
    Ok(file_view(store, &Blobs::new(folders), &row))
}

/// `local_project_file_cancel`: a fetch stops, and what was fetched of it goes.
pub fn cancel_get(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    file: &str,
) -> Result<LocalFileView, FilesError> {
    let f = file_of(store, project, file)?;
    let p = store.project(project)?;
    let row = super::presence::cancel(store, folders, &p, &f.id)?;
    Ok(file_view(store, &Blobs::new(folders), &row))
}

/// `local_transfers`: every transfer of big files on this machine now, oldest first.
pub fn transfers(store: &mut Store) -> Result<api::project_media::LocalTransfers, FilesError> {
    Ok(api::project_media::LocalTransfers {
        transfers: store
            .transfers()?
            .iter()
            .map(super::stored::transfer_view)
            .collect(),
    })
}

fn settings_view(s: store::FilesSettingsRow) -> api::project_media::LocalFilesSettings {
    api::project_media::LocalFilesSettings {
        version: s.version,
        fetch_up_to: s.fetch_up_to,
        fetch_up_to_min: rules::project_presence::FETCH_UP_TO_MIN,
        fetch_up_to_max: rules::project_presence::FETCH_UP_TO_MAX,
    }
}

/// `local_files_settings`: this machine's settings of project files.
pub fn files_settings(
    store: &mut Store,
) -> Result<api::project_media::LocalFilesSettings, FilesError> {
    Ok(settings_view(store.files_settings()?))
}

/// `local_files_settings_change`: "fetch by itself up to". Another `seen_version` than the one
/// now is `stale`.
pub fn change_files_settings(
    store: &mut Store,
    body: &api::project_media::LocalFilesSettingsChange,
) -> Result<api::project_media::LocalFilesSettings, FilesError> {
    Ok(settings_view(store.change_files_settings(
        body.seen_version,
        body.fetch_up_to,
    )?))
}
