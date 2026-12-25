//! The routes only the socket has (`/v0/local/…`, `Caller::Local` in `api::routes`): the
//! tools' settings files and this machine's repositories, for the desktop app.
//!
//! - `local_tools`: each tool `connect` knows, whether it seems installed, and its connection
//!   word, read from its file and from the store's events each time;
//! - `local_repositories`: the repositories this machine's store knows;
//! - `local_tool_preview`: the whole file as connecting or disconnecting would leave it, and
//!   its hash as read. Nothing is written;
//! - `local_tool_apply`: writes that change only if the file still has the hash the person saw
//!   (`seen_sha256`). The writer checks it again under the file's lock, so a file changed in
//!   between is never written over: the answer is `409 stale` with the new preview.
//!
//! A tool with more than one file (Grok Build) is shown one file at a time: the first one the
//! change would write. Applying it moves the next one to the front.

use crate::config::SignIn;
use crate::local::{ApiAnswer, ApiCall};
use crate::setup_journal::{StoreJournal, import_old_journal};
use crate::stored::StoreLocal;
use api::local::{
    ContinueStart, DiffLine, LocalRepository, LocalRepositoryAdd, LocalRepositoryJoin, LocalStops,
    MachineSettingsChange, RepositoriesAnswer, ScanRepositoriesAnswer, SetupApply,
    SetupPreviewRequest, SetupPreviewView,
};
use api::requests::{One, ToolsAnswer};
use api::views::{TeamView, ToolView};
use api::{Current, ErrorBody, RepositoryId};
use rules::actions::Surface;
use rules::item::ItemStatus;
use rules::repository::Home;
use rules::session::Agent;
use rules::setup::{ConnectionWord, DiffSide, SetupChange};
use rules::{ClosedList, Code, Millis, Refusal};
use settings_writer::{
    AGENTS, Error, FilePreview, Journal, Machine, RealDisk, Target, UndoPreview, Writer, diff,
    hash_of,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the routes read from this machine's store.
pub trait MachineFacts: Send + Sync {
    /// The repositories the store knows.
    fn repositories(&self) -> Result<Vec<LocalRepository>, String>;
    /// The tracked repository root keys, for marking already-tracked folders during scan.
    fn repository_keys(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// The newest hook event of a tool on this machine.
    fn last_event_of(&self, agent: Agent) -> Result<Option<Millis>, String>;

    /// One of the project files routes (`api::routes::LOCAL_PROJECT_ROUTES`,
    /// `local_project_file_create` or `local_project_file_order`). `None`: this store keeps no
    /// project files.
    fn project_route(&self, _call: &ApiCall<'_>) -> Option<ApiAnswer> {
        None
    }

    /// Add a git repository or plain non-git folder from the desktop UI.
    fn add_repository(&self, _req: &LocalRepositoryAdd, _surface: Surface) -> Option<ApiAnswer> {
        None
    }

    /// Join a local repository to a team (optionally sharing its project too).
    fn join_repository(
        &self,
        _repository: &str,
        _req: &LocalRepositoryJoin,
        _surface: Surface,
    ) -> Option<ApiAnswer> {
        None
    }

    /// Move a local repository back to this machine only.
    fn leave_repository(&self, _repository: &str, _surface: Surface) -> Option<ApiAnswer> {
        None
    }

    /// Send many repositories to one place at once (`crate::join_all`).
    fn join_all(&self, _req: &api::local::LocalJoinAll, _surface: Surface) -> Option<ApiAnswer> {
        None
    }

    /// The person's answer to the card "Work on it in <team>?".
    fn answer_team_copy(
        &self,
        _repository: &str,
        _req: &api::local::LocalTeamCopyAnswer,
        _surface: Surface,
    ) -> Option<ApiAnswer> {
        None
    }

    /// Session plan, workspace access, and batch session summary routes.
    fn session_route(&self, _call: &ApiCall<'_>) -> Option<ApiAnswer> {
        None
    }

    /// Local stops, machine settings, and one-click Continue routes.
    fn continue_route(&self, call: &ApiCall<'_>) -> Option<ApiAnswer> {
        self.continue_with_server(call, &SignIn::Out)
    }
    fn continue_with_server(&self, _call: &ApiCall<'_>, _sign_in: &SignIn) -> Option<ApiAnswer> {
        None
    }

    /// Cache one team in the local store so project views show real names instead of UUIDs.
    fn cache_team(&self, _team: &TeamView) {}

    /// Keep what `GET /v0/me` said: who is signed in, and their teams.
    fn keep_me(&self, _me: &api::requests::MeAnswer) {}

    /// The team server freed space in `project` at the person's word, asked through this
    /// socket: the project's `quota_full` stop is over, and this machine forgets what the server
    /// deleted for good (see [`Freed`]).
    fn space_freed(&self, _project: &str, _freed: &Freed) {}
}

/// What the team server deleted for good, as a forwarded request asked it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Freed {
    /// `project_file_purge`: a deleted file, every version of it.
    File(String),
    /// `project_file_purge_versions`: a file's versions but the newest.
    OldVersions(String),
    /// `project_empty_deleted`: the project's deleted files (the answer names none).
    Deleted,
}

impl Freed {
    /// What a forwarded request answered 200 freed, if it is one of the three.
    pub fn of(route: &str, file: Option<&str>) -> Option<Freed> {
        match (route, file) {
            ("project_file_purge", Some(f)) => Some(Freed::File(f.to_owned())),
            ("project_file_purge_versions", Some(f)) => Some(Freed::OldVersions(f.to_owned())),
            ("project_empty_deleted", _) => Some(Freed::Deleted),
            _ => None,
        }
    }
}

pub fn remote_of(root_key: &str) -> Option<String> {
    if root_key.is_empty() || root_key.starts_with("path:") || root_key.starts_with("folder:") {
        return None;
    }
    Some(root_key.to_owned())
}

pub fn cloud_agents_in(checkouts: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for dir in checkouts {
        let root = Path::new(dir);
        if !root.join(settings_writer::cloud::INSTALL_PATH).exists() {
            continue;
        }
        let read = |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
        for agent in settings_writer::AGENTS {
            if settings_writer::cloud::connected(agent, &read) {
                let word = agent.as_str().to_owned();
                if !found.contains(&word) {
                    found.push(word);
                }
            }
        }
    }
    found
}

/// A repository as the app shows it.
fn local_repo_view(
    s: &mut store::Store,
    r: store::RepositoryRow,
    now: Millis,
) -> Result<LocalRepository, store::StoreError> {
    let folder = folder_of(&r.root_key);
    Ok(look_at_checkouts(repo_facts(s, r, now)?, folder))
}

/// What only the checkouts tell of a repository. One of them can keep its reader waiting, and
/// nobody should hold the store meanwhile. `folder`: the one its key names, for a repository
/// without a checkout.
fn look_at_checkouts(mut view: LocalRepository, folder: String) -> LocalRepository {
    let checkouts = &mut view.checkouts;
    // Prefer the primary git checkout (`.git` is a directory) over linked `git worktree`
    // folders (`.git` is a file) so launching a plan or opening a repo targets the main tree.
    if checkouts.len() > 1 {
        let preferred_idx = checkouts
            .iter()
            .position(|dir| Path::new(dir).join(".git").is_dir())
            .or_else(|| checkouts.iter().position(|dir| Path::new(dir).is_dir()));
        if let Some(idx) = preferred_idx
            && idx > 0
        {
            let primary = checkouts.remove(idx);
            checkouts.insert(0, primary);
        }
    }
    view.folder = checkouts.first().cloned().unwrap_or(folder);
    if checkouts.is_empty() && !view.folder.is_empty() {
        checkouts.push(view.folder.clone());
    }
    if view.is_git {
        view.cloud_agents = cloud_agents_in(checkouts);
    }
    view
}

fn repo_facts(
    s: &mut store::Store,
    r: store::RepositoryRow,
    now: Millis,
) -> Result<LocalRepository, store::StoreError> {
    let project = s.project_of(&r.id)?.map(|p| api::ProjectId::new(p.id));
    let is_git = !r.root_key.starts_with("folder:");
    let remote = remote_of(&r.root_key);
    let refused = refusal_of_repository(s, &r, now)?;
    Ok(LocalRepository {
        team_repository: r.team_repository_id.clone().map(RepositoryId::new),
        folder: String::new(),
        is_git,
        team: r.team_id.clone().map(api::TeamId::new),
        project,
        checkouts: s.checkouts(&r.id, now)?,
        remote,
        cloud_agents: Vec::new(),
        refused,
        moving_to: s.moving_to(&r.id, now)?.map(api::TeamId::new),
        team_copy: r.team_copy.clone().filter(|_| r.team_copy_answer.is_none()),
        repository: crate::files::views::repository_ref(r),
    })
}

/// Why the team refused the repository's last join, or its project's last share, while both
/// are on this machine only again, or its last move, while it is still in the workspace
/// (`LocalRepository::refused`).
pub(crate) fn refusal_of_repository(
    s: &mut store::Store,
    r: &store::RepositoryRow,
    now: Millis,
) -> Result<Option<api::ErrorDetail>, store::StoreError> {
    if let Some(answer) = s.join_refusal(&r.id, now)? {
        return Ok(Some(detail_of_answer(&answer)));
    }
    if let Some(body) = s.move_refusal(&r.id, now)? {
        return Ok(Some(body.error));
    }
    Ok(match s.project_of(&r.id)? {
        Some(p) if p.home == Home::Machine => p.share_refused.as_ref().and_then(detail_of_kept),
        _ => None,
    })
}

/// An outbox row's kept answer (an `ErrorBody`'s JSON) as its detail; text that isn't one is
/// the message itself.
pub(crate) fn detail_of_answer(answer: &str) -> api::ErrorDetail {
    serde_json::from_str::<ErrorBody>(answer)
        .map(|b| b.error)
        .unwrap_or_else(|_| api::ErrorDetail {
            code: Code::WrongState.into(),
            message: answer.to_owned(),
        })
}

/// A refusal the store kept as `{"code","message"}`.
pub(crate) fn detail_of_kept(v: &serde_json::Value) -> Option<api::ErrorDetail> {
    Some(api::ErrorDetail {
        code: Code::parse(v.get("code")?.as_str()?)
            .map(Into::into)
            .unwrap_or_else(|| api::OpenWord::Unknown(v["code"].as_str().unwrap_or("").into())),
        message: v.get("message")?.as_str()?.to_owned(),
    })
}

impl MachineFacts for StoreLocal {
    fn repositories(&self) -> Result<Vec<LocalRepository>, String> {
        let facts = self.with(|s, now| {
            let mut out = Vec::new();
            for r in s.repositories(now)? {
                let folder = folder_of(&r.root_key);
                out.push((repo_facts(s, r, now)?, folder));
            }
            Ok::<_, store::StoreError>(out)
        });
        let facts = facts.map_err(|e| e.to_string())?;
        Ok(facts
            .into_iter()
            .map(|(view, folder)| look_at_checkouts(view, folder))
            .collect())
    }

    fn repository_keys(&self) -> Result<Vec<String>, String> {
        self.with(|s, now| {
            Ok::<_, store::StoreError>(
                s.repositories(now)?
                    .into_iter()
                    .map(|r| r.root_key)
                    .collect(),
            )
        })
        .map_err(|e| e.to_string())
    }

    fn last_event_of(&self, agent: Agent) -> Result<Option<Millis>, String> {
        self.with(|s, now| s.last_event_of(agent, now))
            .map_err(|e| e.to_string())
    }

    fn project_route(&self, call: &ApiCall<'_>) -> Option<ApiAnswer> {
        use crate::files::views;
        let folders = self.files_folders()?.clone();
        let name = api::routes::find(call.method, call.path).map(|m| m.route.name);
        Some(match name {
            Some("local_project_file_put") => self.put_file(&folders, call),
            Some("local_projects") => {
                let now = self.clock();
                let facts = self.with(|s, _| views::projects(s, &folders, call.surface));
                files_answer(facts.map(|facts| {
                    serde_json::to_value(views::projects_answer(facts)).map(|v| with_time(v, now))
                }))
            }
            _ => self.with(|s, now| project_answer(s, &folders, call, now)),
        })
    }

    fn add_repository(&self, req: &LocalRepositoryAdd, surface: Surface) -> Option<ApiAnswer> {
        if !surface.is_person() {
            return Some(refuse(
                Code::NotAllowed,
                "Only a person adds repositories from the app.",
                None,
            ));
        }
        let project_name = req
            .project_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty());
        if req.project.is_none()
            && let Some(name) = project_name
            && let Err(error) = rules::project::check_name(name)
        {
            return Some(refuse(error.code, &error.message, None));
        }
        let inspected = match crate::repo_scan::inspect_folder(Path::new(&req.folder)) {
            Ok(i) => i,
            Err(why) => return Some(refuse(Code::BadInput, &why, None)),
        };
        let folders = self.files_folders().cloned();
        Some(self.with(|s, now| {
            let repo = match s.ensure_repository(
                &store::RepositorySpec {
                    root_key: inspected.root_key.clone(),
                    name: inspected.name.clone(),
                },
                now,
            ) {
                Ok(r) => r,
                Err(e) => return broken(&e.to_string()),
            };
            let folder_str = inspected.root.to_string_lossy().into_owned();
            if let Err(e) = s.record_checkout(&repo.id, &folder_str, now) {
                return broken(&e.to_string());
            }
            if let Some(team) = &req.team
                && repo.home == Home::Machine
            {
                let ids: Vec<String> = s
                    .items(&repo.id, now)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|i| !matches!(i.status, ItemStatus::Done | ItemStatus::Held))
                    .map(|i| i.id)
                    .collect();
                if let Err(e) = s.start_join(&repo.id, team.as_str(), &ids, now) {
                    return match e {
                        store::StoreError::Refused(r) => {
                            let body = ErrorBody::from_refusal(&r, None);
                            json(body.http_status(), &body)
                        }
                        other => broken(&other.to_string()),
                    };
                }
            }
            if let Some(folders) = &folders {
                let current_project = s.project_of(&repo.id).ok().flatten();
                let target_project_id = if let Some(pid) = &req.project {
                    let set = api::project::RepositoryProjectSet {
                        project: pid.clone(),
                        name: req.project_name.clone(),
                        seen: current_project.as_ref().map(|p| api::ProjectId::new(&p.id)),
                    };
                    match crate::files::views::repository_project(
                        s, folders, &repo.id, &set, surface,
                    ) {
                        Ok(v) => Some(v.project.id.as_str().to_owned()),
                        Err(e) => {
                            let r = e.refusal();
                            let body = ErrorBody::from_refusal(&r, None);
                            return json(body.http_status(), &body);
                        }
                    }
                } else if let Some(name) = project_name {
                    let existing = s
                        .projects()
                        .ok()
                        .and_then(|all| all.into_iter().find(|p| p.name == name));
                    let pid = existing.map(|p| p.id).unwrap_or_else(crate::files::new_id);
                    let set = api::project::RepositoryProjectSet {
                        project: api::ProjectId::new(pid),
                        name: Some(name.to_owned()),
                        seen: current_project.as_ref().map(|p| api::ProjectId::new(&p.id)),
                    };
                    match crate::files::views::repository_project(
                        s, folders, &repo.id, &set, surface,
                    ) {
                        Ok(v) => Some(v.project.id.as_str().to_owned()),
                        Err(e) => {
                            let r = e.refusal();
                            let body = ErrorBody::from_refusal(&r, None);
                            return json(body.http_status(), &body);
                        }
                    }
                } else {
                    crate::files::project_of_repository(s, folders, &repo.id, now)
                        .ok()
                        .map(|p| p.id)
                };
                if let (Some(team), Some(pid)) = (&req.team, target_project_id)
                    && let Ok(proj) = s.project(&pid)
                    && proj.home == Home::Machine
                {
                    let _ = crate::files::views::share(
                        s,
                        folders,
                        &pid,
                        &api::project::ProjectShare { team: team.clone() },
                        surface,
                    );
                }
            }
            match s
                .repository(&repo.id, now)
                .and_then(|r| local_repo_view(s, r, now))
            {
                Ok(view) => ok(&One {
                    server_time: now.into(),
                    view,
                }),
                Err(e) => broken(&e.to_string()),
            }
        }))
    }

    fn join_repository(
        &self,
        repository: &str,
        req: &LocalRepositoryJoin,
        surface: Surface,
    ) -> Option<ApiAnswer> {
        if !surface.is_person() {
            return Some(refuse(
                Code::NotAllowed,
                "Only a person joins a repository to a team.",
                None,
            ));
        }
        let folders = self.files_folders().cloned();
        Some(self.with(|s, now| {
            let repo = match s.repository(repository, now) {
                Ok(r) => r,
                Err(store::StoreError::Refused(r)) => {
                    let body = ErrorBody::from_refusal(&r, None);
                    return json(body.http_status(), &body);
                }
                Err(e) => return broken(&e.to_string()),
            };
            let teams = s.cached_teams(now).unwrap_or_default();
            let own_workspace = teams
                .iter()
                .any(|t| t.is_personal && Some(t.id.as_str()) == repo.team_id.as_deref());
            let named = teams.iter().find(|t| t.id == req.team.as_str());
            let argument = rules::moves::team_argument(
                named.map_or(req.team.as_str(), |t| t.name.as_str()),
                req.team.as_str(),
            );
            let ask = match rules::repository::join_ask(
                repo.home,
                rules::repository::JoinFrom::of(
                    repo.team_id.as_deref(),
                    own_workspace,
                    req.team.as_str(),
                    &argument,
                ),
            ) {
                Ok(ask) => ask,
                Err(r) => {
                    let body = ErrorBody::from_refusal(&r, None);
                    return json(body.http_status(), &body);
                }
            };
            if ask == rules::repository::JoinAsk::Start {
                let ids: Vec<String> = s
                    .items(&repo.id, now)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|i| !matches!(i.status, ItemStatus::Done | ItemStatus::Held))
                    .map(|i| i.id)
                    .collect();
                if let Err(e) = s.start_join(&repo.id, req.team.as_str(), &ids, now) {
                    return match e {
                        store::StoreError::Refused(r) => {
                            let body = ErrorBody::from_refusal(&r, None);
                            json(body.http_status(), &body)
                        }
                        other => broken(&other.to_string()),
                    };
                }
            }
            if req.share_project
                && let Some(folders) = &folders
                && let Ok(Some(proj)) = s.project_of(&repo.id)
                && proj.home == Home::Machine
            {
                // The repository joined either way; a share refused at once is kept on the
                // project, so the view below and the project's say why.
                if let Err(e) = crate::files::views::share(
                    s,
                    folders,
                    &proj.id,
                    &api::project::ProjectShare {
                        team: req.team.clone(),
                    },
                    surface,
                ) {
                    let _ = s.keep_share_refusal(&proj.id, &e.refusal());
                }
            }
            match s
                .repository(&repo.id, now)
                .and_then(|r| local_repo_view(s, r, now))
            {
                Ok(view) => ok(&One {
                    server_time: now.into(),
                    view,
                }),
                Err(e) => broken(&e.to_string()),
            }
        }))
    }

    fn leave_repository(&self, repository: &str, surface: Surface) -> Option<ApiAnswer> {
        if !surface.is_person() {
            return Some(refuse(
                Code::NotAllowed,
                "Only a person removes a repository from a team.",
                None,
            ));
        }
        // The store's write decides: refused while a move of it waits
        // (`rules::repository::may_leave`), as `rondun leave` is.
        Some(self.with(|s, now| {
            match s
                .leave(repository, now)
                .and_then(|r| local_repo_view(s, r, now))
            {
                Ok(view) => ok(&One {
                    server_time: now.into(),
                    view,
                }),
                Err(store::StoreError::Refused(r)) => {
                    let body = ErrorBody::from_refusal(&r, None);
                    json(body.http_status(), &body)
                }
                Err(e) => broken(&e.to_string()),
            }
        }))
    }

    fn join_all(&self, req: &api::local::LocalJoinAll, surface: Surface) -> Option<ApiAnswer> {
        let folders = self.files_folders().cloned();
        Some(self.with(|s, now| {
            let results = crate::join_all::join_all(s, folders.as_ref(), req, surface, now);
            ok(&api::local::LocalJoinAllAnswer {
                server_time: now.into(),
                results,
            })
        }))
    }

    fn answer_team_copy(
        &self,
        repository: &str,
        req: &api::local::LocalTeamCopyAnswer,
        surface: Surface,
    ) -> Option<ApiAnswer> {
        if !surface.is_person() {
            return Some(refuse(
                Code::NotAllowed,
                "Only a person answers where a repository goes.",
                None,
            ));
        }
        let history = req.history.as_ref().map(|h| h.0).unwrap_or_default();
        Some(self.with(|s, now| {
            match s
                .answer_team_copy(
                    repository,
                    req.answer.0,
                    req.team.as_ref().map(api::TeamId::as_str),
                    history,
                    now,
                )
                .and_then(|r| local_repo_view(s, r, now))
            {
                Ok(view) => ok(&One {
                    server_time: now.into(),
                    view,
                }),
                Err(store::StoreError::Refused(r)) => {
                    let body = ErrorBody::from_refusal(&r, None);
                    json(body.http_status(), &body)
                }
                Err(e) => broken(&e.to_string()),
            }
        }))
    }

    fn session_route(&self, call: &ApiCall<'_>) -> Option<ApiAnswer> {
        use crate::files::{links, views};
        fn one<T: serde::Serialize>(
            server_time: api::Time,
            view: T,
        ) -> serde_json::Result<serde_json::Value> {
            serde_json::to_value(One { server_time, view })
        }
        let folders = self.files_folders()?.clone();
        let matched = api::routes::find(call.method, call.path)?;
        let session = matched.param("session").unwrap_or_default();
        // As of when the store was read: the files may take long.
        let server_time = self.clock().into();
        // Each says what it needs from the store, and reads the files once that is let go.
        let answer = match matched.route.name {
            "local_sessions_summary" => {
                let surface = call.surface;
                let read = self.with(|s, now| views::sessions_summary(s, &folders, surface, now));
                read.map(|read| serde_json::to_value(read(&folders)))
            }
            "local_plans" => {
                let read = self.with(|s, now| views::plans(s, &folders, None, now));
                read.map(|read| serde_json::to_value(read(&folders)))
            }
            "local_session_plan" => {
                let read = self.with(|s, now| views::session_plan(s, &folders, session, now));
                read.map(|read| one(server_time, read(&folders)))
            }
            "local_session_workspace" => {
                let view = self.with(|s, now| views::session_workspace(s, &folders, session, now));
                view.map(|view| one(server_time, view))
            }
            "local_session_links" => {
                let read = self.with(|s, now| links::choices(s, &folders, session, now));
                read.map(|read| one(server_time, read(&folders)))
            }
            "local_link_decide" => {
                let Some(decision) = body::<api::local::LinkDecision>(call) else {
                    return Some(refuse(Code::BadInput, "Not a link between sessions.", None));
                };
                let read =
                    self.with(|s, now| links::decide(s, &folders, &decision, call.surface, now));
                read.map(|read| one(server_time, read(&folders)))
            }
            _ => return Some(refuse(Code::NotFound, "No such route.", None)),
        };
        Some(files_answer(answer))
    }

    fn continue_with_server(&self, call: &ApiCall<'_>, sign_in: &SignIn) -> Option<ApiAnswer> {
        let matched = api::routes::find(call.method, call.path)?;
        let param = |name: &str| matched.param(name).unwrap_or_default().to_owned();
        Some(match matched.route.name {
            "local_stops" => self.with(|s, now| match s.open_stops(now) {
                Ok(stops) => ok(&LocalStops {
                    server_time: now.into(),
                    stops,
                }),
                Err(e) => broken(&e.to_string()),
            }),
            "local_stop_notified" => {
                let id = param("stop");
                self.with(|s, now| {
                    let _ = s.stop_notified(&id, now);
                    match s.stop(&id, now) {
                        Ok(view) => ok(&One {
                            server_time: now.into(),
                            view,
                        }),
                        Err(store::StoreError::Refused(r)) => {
                            let body = ErrorBody::from_refusal(&r, None);
                            json(body.http_status(), &body)
                        }
                        Err(e) => broken(&e.to_string()),
                    }
                })
            }
            "local_stop_drop" => {
                let id = param("stop");
                self.with(|s, now| {
                    let _ = s.drop_stop(&id, now);
                    match s.stop(&id, now) {
                        Ok(view) => ok(&One {
                            server_time: now.into(),
                            view,
                        }),
                        Err(store::StoreError::Refused(r)) => {
                            let body = ErrorBody::from_refusal(&r, None);
                            json(body.http_status(), &body)
                        }
                        Err(e) => broken(&e.to_string()),
                    }
                })
            }
            "local_ledger" => {
                match crate::ledger::local_ledger(self, crate::ledger::weeks_param(call.path)) {
                    Ok(l) => ok(&l),
                    Err(r) => {
                        let body = ErrorBody::from_refusal(&r, None);
                        json(body.http_status(), &body)
                    }
                }
            }
            "local_loop_dismiss" | "local_session_pause_and_save" => {
                if !call.surface.is_person() {
                    return Some(refuse(
                        Code::NotAllowed,
                        "Only a person dismisses a loop warning or pauses a session.",
                        None,
                    ));
                }
                let id = param("session");
                let id = self
                    .with(|s, now| s.session(&id, now))
                    .map(|s| s.id)
                    .unwrap_or(id);
                let moved = if matched.route.name == "local_loop_dismiss" {
                    self.with(|s, now| s.dismiss_loop(&id, now))
                        .map_err(|e| match e {
                            store::StoreError::Refused(r) => r,
                            other => Refusal::with_message(Code::LocalStore, other.to_string()),
                        })
                } else {
                    let Some(folders) = self.files_folders().cloned() else {
                        return Some(refuse(
                            Code::Unavailable,
                            "This core keeps no local folders.",
                            None,
                        ));
                    };
                    let Some(rondun) = crate::continue_work::rondun_executable(&folders) else {
                        return Some(refuse(Code::Unavailable, "rondun isn't installed.", None));
                    };
                    crate::loops::pause_and_save(self, &crate::loops::CommandSave { rondun }, &id)
                };
                match moved {
                    Ok(w) => {
                        let now = self.clock();
                        ok(&One {
                            server_time: now.into(),
                            view: crate::loops::view(&w, now),
                        })
                    }
                    Err(r) => {
                        let body = ErrorBody::from_refusal(&r, None);
                        json(body.http_status(), &body)
                    }
                }
            }
            "local_takeover_grade" => {
                if !call.surface.is_person() {
                    return Some(refuse(
                        Code::NotAllowed,
                        "Only a person grades a restatement.",
                        None,
                    ));
                }
                let Some(req) = body::<api::local::TakeoverGrade>(call) else {
                    return Some(refuse(Code::BadInput, "Not a grade.", None));
                };
                let id = param("takeover");
                // Asked once: a second answer is kept out, and either way the ledger comes back.
                let graded = self
                    .with(|s, now| s.grade_takeover(&id, req.grade.0, now))
                    .map_err(|e| match e {
                        store::StoreError::Refused(r) => r,
                        other => Refusal::with_message(Code::LocalStore, other.to_string()),
                    })
                    .and_then(|_| crate::ledger::local_ledger(self, crate::ledger::WEEKS_DEFAULT));
                match graded {
                    Ok(l) => ok(&l),
                    Err(r) => {
                        let body = ErrorBody::from_refusal(&r, None);
                        json(body.http_status(), &body)
                    }
                }
            }
            "local_card_aside" | "local_card_back" => {
                if !call.surface.is_person() {
                    return Some(refuse(
                        Code::NotAllowed,
                        "Only a person puts a card aside or brings it back.",
                        None,
                    ));
                }
                let moved = if matched.route.name == "local_card_aside" {
                    let Some(req) = body::<api::local::LocalCardAside>(call) else {
                        return Some(refuse(Code::BadInput, "Not a card to put aside.", None));
                    };
                    self.with(|s, now| {
                        s.put_aside(
                            req.card.0,
                            &req.subject,
                            &req.mark,
                            req.until.map(|t| Millis(t.0)),
                            now,
                        )
                        .map(|_| ())
                    })
                } else {
                    let Some(req) = body::<api::local::LocalCardBack>(call) else {
                        return Some(refuse(Code::BadInput, "Not a card to bring back.", None));
                    };
                    self.with(|s, now| s.bring_back(req.card.0, &req.subject, now).map(|_| ()))
                };
                let listed = moved.and_then(|()| {
                    self.with(|s, now| {
                        crate::files::views::card_asides(s, now).map(|asides| {
                            api::local::LocalAsides {
                                server_time: now.into(),
                                asides,
                            }
                        })
                    })
                });
                match listed {
                    Ok(v) => ok(&v),
                    Err(store::StoreError::Refused(r)) => {
                        let body = ErrorBody::from_refusal(&r, None);
                        json(body.http_status(), &body)
                    }
                    Err(e) => broken(&e.to_string()),
                }
            }
            "local_settings" => self.with(|s, now| match s.settings(now) {
                Ok(v) => ok(&v),
                Err(e) => broken(&e.to_string()),
            }),
            "local_settings_change" => {
                if !call.surface.is_person() {
                    return Some(refuse(
                        Code::NotAllowed,
                        "Only a person changes machine settings.",
                        None,
                    ));
                }
                let Some(req) = body::<MachineSettingsChange>(call) else {
                    return Some(refuse(
                        Code::BadInput,
                        "Not a machine settings change request.",
                        None,
                    ));
                };
                self.with(|s, now| match s.change_settings(&req, now) {
                    Ok(Ok(saved)) => ok(&saved),
                    Ok(Err(stale_body)) => json(stale_body.http_status(), &stale_body),
                    Err(e) => broken(&e.to_string()),
                })
            }
            "local_continue_start" => {
                if !call.surface.is_person() {
                    return Some(refuse(
                        Code::NotAllowed,
                        "Only a person starts a handover.",
                        None,
                    ));
                }
                let Some(req) = body::<ContinueStart>(call) else {
                    return Some(refuse(Code::BadInput, "Not a continue request.", None));
                };
                let Some(folders) = self.files_folders().cloned() else {
                    return Some(refuse(
                        Code::Unavailable,
                        "This core keeps no local folders.",
                        None,
                    ));
                };
                let now = self.clock();
                match crate::continue_work::start_with_server(self, &folders, sign_in, &req, now) {
                    Ok(started) => ok(&started),
                    Err(r) => {
                        let body = ErrorBody::from_refusal(&r, None);
                        json(body.http_status(), &body)
                    }
                }
            }
            "local_review_start" => {
                if !call.surface.is_person() {
                    return Some(refuse(
                        Code::NotAllowed,
                        "Only a person asks for a review.",
                        None,
                    ));
                }
                let Some(req) = body::<api::local::LocalReviewStart>(call) else {
                    return Some(refuse(Code::BadInput, "Not a review request.", None));
                };
                let Some(folders) = self.files_folders().cloned() else {
                    return Some(refuse(
                        Code::Unavailable,
                        "This core keeps no local folders.",
                        None,
                    ));
                };
                let now = self.clock();
                match crate::continue_work::start_review(self, &folders, &req, now) {
                    Ok(started) => ok(&started),
                    Err(r) => {
                        let body = ErrorBody::from_refusal(&r, None);
                        json(body.http_status(), &body)
                    }
                }
            }
            "local_project_file_resolve" => {
                let Some(req) = body::<api::project::LocalFileResolve>(call) else {
                    return Some(refuse(
                        Code::BadInput,
                        "Not an answer to two versions.",
                        None,
                    ));
                };
                let Some(folders) = self.files_folders().cloned() else {
                    return Some(refuse(
                        Code::Unavailable,
                        "This core keeps no project files.",
                        None,
                    ));
                };
                let (project, copy) = (param("project"), param("file"));
                match crate::files::resolve::resolve(
                    self,
                    &folders,
                    sign_in,
                    &project,
                    &copy,
                    &req,
                    call.surface,
                ) {
                    crate::files::resolve::Answered::File(view) => {
                        let now = self.clock();
                        ok(&One {
                            server_time: now.into(),
                            view,
                        })
                    }
                    crate::files::resolve::Answered::Refused(status, body) => json(status, &body),
                }
            }
            _ => return None,
        })
    }

    fn cache_team(&self, team: &TeamView) {
        self.with(|s, now| {
            let row = store::TeamCacheRow::of_view(team, now);
            let _ = s.upsert_team(&row, now);
        });
    }

    fn space_freed(&self, project: &str, freed: &Freed) {
        let Some(folders) = self.files_folders().cloned() else {
            return;
        };
        // Under the project's lock, so no write of this machine takes a content back between
        // forgetting it and deleting its blob.
        let Ok(_lock) = crate::files::lock_project(&folders, project) else {
            return;
        };
        self.with(|s, _| {
            let _ = s.end_quota_stop(project);
            let forgotten = match freed {
                Freed::File(f) => s.forget_purged(f, true),
                Freed::OldVersions(f) => s.forget_purged(f, false),
                Freed::Deleted => s.forget_deleted(project),
            };
            if let Ok(shas) = forgotten {
                let blobs = crate::files::blobs::Blobs::new(&folders);
                for sha in shas {
                    let _ = blobs.remove(&sha);
                }
            }
        });
    }

    fn keep_me(&self, me: &api::requests::MeAnswer) {
        let _ = crate::local::Local::cache_me(self, me);
    }
}

/// A view of the project files, or its refusal.
fn files_answer(
    view: Result<serde_json::Result<serde_json::Value>, crate::files::FilesError>,
) -> ApiAnswer {
    match view {
        Ok(Ok(body)) => ApiAnswer { status: 200, body },
        Ok(Err(e)) => broken(&e.to_string()),
        Err(e) => {
            let body = ErrorBody::from_refusal(&e.refusal(), None);
            json(body.http_status(), &body)
        }
    }
}

/// `view` with the core's time beside its fields.
fn with_time(mut view: serde_json::Value, now: Millis) -> serde_json::Value {
    if let Some(o) = view.as_object_mut() {
        let time = serde_json::to_value(api::Time::from(now)).unwrap_or_default();
        o.insert("server_time".into(), time);
    }
    view
}

/// The answer to a project files route, from the store and the folders (plan 07, 4.6).
fn project_answer(
    s: &mut store::Store,
    folders: &platform::Folders,
    call: &ApiCall<'_>,
    now: Millis,
) -> ApiAnswer {
    use crate::files::{FilesError, order, views};
    let Some(matched) = api::routes::find(call.method, call.path) else {
        return refuse(Code::NotFound, "No such route.", None);
    };
    let param = |name: &str| matched.param(name).unwrap_or_default().to_owned();
    let one = |view: serde_json::Value| ApiAnswer {
        status: 200,
        body: with_time(view, now),
    };
    fn view<T: serde::Serialize>(
        r: Result<T, FilesError>,
    ) -> Result<serde_json::Value, FilesError> {
        r.map(|v| serde_json::to_value(v).unwrap_or_default())
    }
    fn input<T: serde::de::DeserializeOwned>(call: &ApiCall<'_>) -> Result<T, FilesError> {
        serde_json::from_value(call.body.cloned().unwrap_or_default()).map_err(|e| {
            FilesError::Refused(Refusal::with_message(
                Code::BadInput,
                format!("The request's body doesn't fit: {e}"),
            ))
        })
    }
    let surface = call.surface;
    let project = param("project");
    let answer = match matched.route.name {
        "local_project_files" => view(views::files(s, folders, &project)),
        "local_project_file_create" => input(call)
            .and_then(|b| view(views::create_file(s, folders, &project, &b, surface, now))),
        "local_project_file_move" => input(call).and_then(|b| {
            view(views::move_file(
                s,
                folders,
                &project,
                &param("file"),
                &b,
                surface,
                now,
            ))
        }),
        "local_project_file_order" => input(call).and_then(|b| {
            view(order::change(
                s,
                folders,
                &project,
                &param("file"),
                &b,
                surface,
                now,
            ))
        }),
        "local_project_file_content" => view(views::content(s, folders, &project, &param("file"))),
        "local_project_delete" => view(views::delete_project(s, folders, &project, surface)),
        "local_project_file_versions" => {
            view(views::versions(s, folders, &project, &param("file")))
        }
        "local_project_file_restore" => input(call).and_then(|b| {
            view(views::restore(
                s,
                folders,
                &project,
                &param("file"),
                &b,
                now,
            ))
        }),
        "local_project_files_delete" => input(call)
            .and_then(|b| view(views::delete_files(s, folders, &project, &b, surface, now))),
        "local_project_folder" => input(call).and_then(|b| {
            view(views::folder_decision(
                s, folders, &project, &b, surface, now,
            ))
        }),
        "local_project_follow" => {
            input(call).and_then(|b| view(views::follow(s, folders, &project, &b, surface)))
        }
        "local_project_share" => {
            input(call).and_then(|b| view(views::share(s, folders, &project, &b, surface)))
        }
        // The socket pokes the core after this request: its next pass runs at once.
        "local_project_sync" => s
            .project(&project)
            .map_err(FilesError::from)
            .and_then(|p| view(views::project_view(s, folders, &p, surface))),
        "local_repository_project" => input(call).and_then(|b| {
            view(views::repository_project(
                s,
                folders,
                &param("repository"),
                &b,
                surface,
            ))
        }),
        "local_repository_project_remove" => view(views::detach_repository_project(
            s,
            folders,
            &param("repository"),
            surface,
        )),
        "local_shortcut" => input(call).and_then(|b| {
            view(views::put_shortcut(
                s,
                &param("repository"),
                &param("shortcut"),
                &b,
                surface,
            ))
        }),
        "local_project_file_get" => view(views::get_file(s, folders, &project, &param("file"))),
        "local_project_file_free" => view(views::free_file(s, folders, &project, &param("file"))),
        "local_project_file_cancel" => {
            view(views::cancel_get(s, folders, &project, &param("file")))
        }
        "local_transfers" => view(views::transfers(s)),
        "local_files_settings" => view(views::files_settings(s)),
        "local_files_settings_change" => {
            input(call).and_then(|b| view(views::change_files_settings(s, &b)))
        }
        "local_shortcut_remove" => view(views::remove_shortcut(
            s,
            &param("repository"),
            &param("shortcut"),
            surface,
        )),
        _ => return refuse(Code::NotFound, "No such route.", None),
    };
    match answer {
        Ok(v) => one(v),
        Err(e) => {
            let r = e.refusal();
            // A stale decision carries the project as it is now, so the app shows it.
            let current = (r.code == Code::Stale)
                .then(|| s.project(&project).ok())
                .flatten()
                .and_then(|p| views::project_view(s, folders, &p, surface).ok())
                .map(|v| Current::LocalProject(Box::new(v)));
            let body = ErrorBody::from_refusal(&r, current);
            json(body.http_status(), &body)
        }
    }
}

impl StoreLocal {
    /// `local_project_file_put`: a file up to 1 MiB is written at once; a bigger one is copied
    /// into the project without holding the store, then put in place and recorded under it.
    fn put_file(&self, folders: &platform::Folders, call: &ApiCall<'_>) -> ApiAnswer {
        use crate::files::{FilesError, put, views};
        let Some(matched) = api::routes::find(call.method, call.path) else {
            return refuse(Code::NotFound, "No such route.", None);
        };
        let project = matched.param("project").unwrap_or_default().to_owned();
        let body: api::project_media::LocalFilePut =
            match serde_json::from_value(call.body.cloned().unwrap_or_default()) {
                Ok(b) => b,
                Err(e) => {
                    return refuse(
                        Code::BadInput,
                        &format!("The request's body doesn't fit: {e}"),
                        None,
                    );
                }
            };
        let made_by = if call.surface.is_person() {
            rules::project_file::VersionSource::Folder
        } else {
            rules::project_file::VersionSource::Tool
        };
        let planned = put::source(&body).and_then(|source| {
            self.with(|s, now| put::plan(s, folders, &project, &body, source, made_by, now))
        });
        let row = match planned {
            Ok(put::Put::Done(row)) => Ok(*row),
            Ok(put::Put::Copy(planned)) => put::copy(&planned).and_then(|copied| {
                self.with(|s, now| {
                    put::finish(
                        s,
                        folders,
                        &planned,
                        &copied,
                        body.seen.as_deref(),
                        made_by,
                        now,
                    )
                })
            }),
            Err(e) => Err(e),
        };
        self.with(|s, now| match row {
            Ok(row) => {
                let blobs = crate::files::blobs::Blobs::new(folders);
                let mut v =
                    serde_json::to_value(views::file_view(s, &blobs, &row)).unwrap_or_default();
                if let Some(o) = v.as_object_mut() {
                    o.insert(
                        "server_time".into(),
                        serde_json::to_value(api::Time::from(now)).unwrap_or_default(),
                    );
                }
                ApiAnswer {
                    status: 200,
                    body: v,
                }
            }
            Err(e) => {
                let r = FilesError::refusal(&e);
                let body = ErrorBody::from_refusal(&r, None);
                json(body.http_status(), &body)
            }
        })
    }
}

/// The folder a repository's key names, for one whose store has no checkout yet: a repository
/// without a remote is keyed by its folder (`path:<root>`). Any other gets `""`, which the app
/// reads as "not known".
pub fn folder_of(root_key: &str) -> String {
    root_key
        .strip_prefix("path:")
        .or_else(|| root_key.strip_prefix("folder:"))
        .map(str::to_owned)
        .unwrap_or_default()
}

/// The writer's parts for this machine: the same files and journal (the store's
/// `setup_changes`) `rondun connect` uses.
pub struct Setup {
    pub machine: Machine,
    pub disk: RealDisk,
    pub journal: Box<dyn Journal + Send + Sync>,
    pub backups: Option<PathBuf>,
}

impl Setup {
    /// This person's machine, from the folders and the environment, as `connect` reads them.
    pub fn for_machine(folders: &platform::Folders) -> std::io::Result<Setup> {
        let vars = platform::Vars::from_process()?;
        let home = vars.home.clone().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "no home folder is set")
        })?;
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let store_path = folders.data().join(store::FILE_NAME);
        // The rows of the old journal file move into the store first, once, as connect does.
        import_old_journal(folders, &store_path, &|from, to| std::fs::rename(from, to))?;
        Ok(Setup {
            machine: Machine {
                home,
                windows: folders.os() == platform::Os::Windows,
                command: folders.command().to_string_lossy().into_owned(),
                codex_home: var("CODEX_HOME"),
                claude_config_dir: var("CLAUDE_CONFIG_DIR"),
                opencode_dir: var("OPENCODE_CONFIG_DIR")
                    .or_else(|| var("XDG_CONFIG_HOME").map(|p| p.join("opencode"))),
            },
            disk: RealDisk {
                locks: folders.locks(),
            },
            journal: Box::new(StoreJournal { path: store_path }),
            backups: Some(folders.backups()),
        })
    }

    fn writer(&self) -> Writer<'_> {
        Writer {
            machine: self.machine.clone(),
            disk: &self.disk,
            journal: &*self.journal,
            backups: self.backups.clone(),
        }
    }
}

/// The socket's own routes: the writer's parts, or why there are none, and the store's facts.
pub struct LocalRoutes {
    pub setup: Result<Setup, String>,
    pub facts: Arc<dyn MachineFacts>,
    pub now: fn() -> Millis,
}

impl LocalRoutes {
    /// The answer to a `/v0/local/…` request, or `None` for any other.
    pub fn answer(&self, call: &ApiCall<'_>) -> Option<ApiAnswer> {
        let matched = api::routes::find(call.method, call.path)?;
        let name = matched.route.name;
        let tool = || matched.param("tool").and_then(Agent::parse);
        Some(match name {
            "local_tools" => self.with_setup(|s| self.tools(s)),
            "local_repositories" => match self.facts.repositories() {
                Ok(repositories) => ok(&RepositoriesAnswer {
                    server_time: (self.now)().into(),
                    repositories,
                }),
                Err(e) => broken(&e),
            },
            "local_repositories_scan" => {
                let home = self
                    .setup
                    .as_ref()
                    .ok()
                    .map(|s| s.machine.home.clone())
                    .or_else(|| platform::Vars::from_process().ok().and_then(|v| v.home));
                let Some(home) = home else {
                    return Some(broken("no home folder is set"));
                };
                let tracked_keys: HashSet<String> = self
                    .facts
                    .repository_keys()
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                let tracked_folders: HashSet<String> = self
                    .facts
                    .repositories()
                    .unwrap_or_default()
                    .into_iter()
                    .flat_map(|r| {
                        let norm = r.folder.replace('\\', "/");
                        [r.folder, norm]
                    })
                    .filter(|f| !f.is_empty())
                    .collect();
                let folders = crate::repo_scan::scan_home(&home, &tracked_keys, &tracked_folders);
                ok(&ScanRepositoriesAnswer {
                    server_time: (self.now)().into(),
                    folders,
                })
            }
            "local_repository_add" => {
                let Some(r) = body::<LocalRepositoryAdd>(call) else {
                    return Some(refuse(
                        Code::BadInput,
                        "Not an add-repository request.",
                        None,
                    ));
                };
                self.facts
                    .add_repository(&r, call.surface)
                    .unwrap_or_else(|| refuse(Code::Unavailable, "This core keeps no store.", None))
            }
            "local_repository_join" => {
                let Some(repo_id) = matched.param("repository") else {
                    return Some(refuse(Code::NotFound, "No such repository.", None));
                };
                let Some(r) = body::<LocalRepositoryJoin>(call) else {
                    return Some(refuse(
                        Code::BadInput,
                        "Not a join-repository request.",
                        None,
                    ));
                };
                self.facts
                    .join_repository(repo_id, &r, call.surface)
                    .unwrap_or_else(|| refuse(Code::Unavailable, "This core keeps no store.", None))
            }
            "local_repository_leave" => {
                let Some(repo_id) = matched.param("repository") else {
                    return Some(refuse(Code::NotFound, "No such repository.", None));
                };
                self.facts
                    .leave_repository(repo_id, call.surface)
                    .unwrap_or_else(|| refuse(Code::Unavailable, "This core keeps no store.", None))
            }
            "local_repositories_join_all" => {
                let Some(r) = body::<api::local::LocalJoinAll>(call) else {
                    return Some(refuse(
                        Code::BadInput,
                        "Not a list of repositories to move.",
                        None,
                    ));
                };
                self.facts
                    .join_all(&r, call.surface)
                    .unwrap_or_else(|| refuse(Code::Unavailable, "This core keeps no store.", None))
            }
            "local_repository_team_copy" => {
                let Some(repo_id) = matched.param("repository") else {
                    return Some(refuse(Code::NotFound, "No such repository.", None));
                };
                let Some(r) = body::<api::local::LocalTeamCopyAnswer>(call) else {
                    return Some(refuse(Code::BadInput, "Not an answer to the card.", None));
                };
                self.facts
                    .answer_team_copy(repo_id, &r, call.surface)
                    .unwrap_or_else(|| refuse(Code::Unavailable, "This core keeps no store.", None))
            }
            "local_sessions_summary"
            | "local_plans"
            | "local_session_plan"
            | "local_session_workspace"
            | "local_session_links"
            | "local_link_decide" => self.facts.session_route(call).unwrap_or_else(|| {
                refuse(Code::Unavailable, "This core keeps no project files.", None)
            }),
            // The socket pokes the core after this request: its next round begins at once.
            "local_sync" => ok(&api::local::LocalSyncAnswer {
                server_time: (self.now)().into(),
            }),
            "local_stops"
            | "local_stop_notified"
            | "local_stop_drop"
            | "local_ledger"
            | "local_takeover_grade"
            | "local_loop_dismiss"
            | "local_session_pause_and_save"
            | "local_settings"
            | "local_card_aside"
            | "local_card_back"
            | "local_settings_change"
            | "local_continue_start"
            | "local_review_start"
            | "local_project_file_resolve" => self
                .facts
                .continue_route(call)
                .unwrap_or_else(|| refuse(Code::Unavailable, "This core keeps no store.", None)),
            "local_tool_preview" => {
                let Some(agent) = tool() else {
                    return Some(refuse(Code::NotFound, "No such tool.", None));
                };
                let Some(r) = body::<SetupPreviewRequest>(call) else {
                    return Some(refuse(Code::BadInput, "Not a preview request.", None));
                };
                self.with_setup(|s| match only_home(r.folder.as_deref()) {
                    Some(no) => no,
                    None => match shown(s, agent, r.change.0) {
                        Ok(p) => ok(&One {
                            server_time: (self.now)().into(),
                            view: p.view,
                        }),
                        Err(e) => refused(&e, None),
                    },
                })
            }
            "local_tool_apply" => {
                let Some(agent) = tool() else {
                    return Some(refuse(Code::NotFound, "No such tool.", None));
                };
                let Some(r) = body::<SetupApply>(call) else {
                    return Some(refuse(Code::BadInput, "Not an apply request.", None));
                };
                self.with_setup(|s| match only_home(r.folder.as_deref()) {
                    Some(no) => no,
                    None => self.apply(s, agent, &r),
                })
            }
            "local_tool_approve" => {
                let Some(agent) = tool() else {
                    return Some(refuse(Code::NotFound, "No such tool.", None));
                };
                self.with_setup(|s| self.approve(s, agent))
            }
            "local_project_file_create"
            | "local_project_file_move"
            | "local_project_file_order"
            | "local_project_file_content"
            | "local_project_delete" => self.facts.project_route(call).unwrap_or_else(|| {
                refuse(Code::Unavailable, "This core keeps no project files.", None)
            }),
            _ if api::routes::LOCAL_PROJECT_ROUTES.contains(&name)
                || api::routes::LOCAL_BIG_FILE_ROUTES.contains(&name) =>
            {
                self.facts.project_route(call).unwrap_or_else(|| {
                    refuse(Code::Unavailable, "This core keeps no project files.", None)
                })
            }
            _ => return None,
        })
    }

    fn with_setup(&self, f: impl FnOnce(&Setup) -> ApiAnswer) -> ApiAnswer {
        match &self.setup {
            Ok(s) => f(s),
            Err(e) => broken(e),
        }
    }

    fn tools(&self, s: &Setup) -> ApiAnswer {
        let w = s.writer();
        let mut tools = Vec::new();
        for agent in AGENTS {
            let last = match self.facts.last_event_of(agent) {
                Ok(last) => last,
                Err(e) => return broken(&e),
            };
            let words: Vec<(ConnectionWord, PathBuf)> = w
                .status(agent)
                .into_iter()
                .map(|f| {
                    let since = f.change.as_ref().map_or(Millis(i64::MIN), |c| c.changed_ms);
                    let word = f.word(last.is_some_and(|at| at > since));
                    (word, f.target.file)
                })
                .collect();
            let Some((word, file)) = words.into_iter().max_by_key(|(w, _)| first_shown(*w)) else {
                continue;
            };
            tools.push(ToolView {
                tool: agent.into(),
                connection: word.into(),
                found: settings_writer::installed(agent, &s.machine),
                file: file.to_string_lossy().into_owned(),
            });
        }
        ok(&ToolsAnswer {
            server_time: (self.now)().into(),
            tools,
        })
    }

    fn apply(&self, s: &Setup, agent: Agent, r: &SetupApply) -> ApiAnswer {
        let change = r.change.0;
        let now = shown(s, agent, change);
        let p = match now {
            Ok(p) => p,
            Err(e) => return refused(&e, None),
        };
        if r.seen_sha256 != p.view.file_sha256 {
            return stale(p.view);
        }
        let w = s.writer();
        let written = match &p.file {
            Shown::Connect(f) => w.apply_file(f, (self.now)()).map(|_| ()),
            Shown::Disconnect(u) => w
                .undo_seen(
                    &u.target,
                    hash_of(u.before.as_deref()).as_deref(),
                    (self.now)(),
                )
                .map(|_| ()),
        };
        match written {
            Ok(()) => {}
            Err(Error::ChangedSincePreview { .. }) => {
                return match shown(s, agent, change) {
                    Ok(p) => stale(p.view),
                    Err(e) => refused(&e, None),
                };
            }
            Err(e) => return refused(&e, None),
        }
        if agent == Agent::Codex && change == SetupChange::Connect {
            let codex_home = crate::codex_trust::codex_home_of(&s.machine);
            if let Shown::Connect(f) = &p.file {
                let _ = crate::codex_trust::trust_codex_hooks(&codex_home, &f.target.file);
            }
        }
        self.tool_answer(s, agent)
    }

    fn approve(&self, s: &Setup, agent: Agent) -> ApiAnswer {
        if agent == Agent::Codex {
            let codex_home = crate::codex_trust::codex_home_of(&s.machine);
            let hooks_file = settings_writer::targets(Agent::Codex, &s.machine)
                .into_iter()
                .next()
                .map(|t| t.file)
                .unwrap_or_else(|| codex_home.join("hooks.json"));
            if let Err(msg) = crate::codex_trust::trust_codex_hooks(&codex_home, &hooks_file) {
                return refuse(Code::Unavailable, &msg, None);
            }
        }
        self.tool_answer(s, agent)
    }

    fn tool_answer(&self, s: &Setup, agent: Agent) -> ApiAnswer {
        let tools = self.tools(s);
        if tools.status != 200 {
            return tools;
        }
        let view = serde_json::from_value::<ToolsAnswer>(tools.body)
            .ok()
            .and_then(|t| t.tools.into_iter().find(|t| t.tool.known() == Some(agent)));
        match view {
            Some(view) => ok(&One {
                server_time: (self.now)().into(),
                view,
            }),
            None => refuse(Code::NotFound, "No such tool.", None),
        }
    }
}

/// Which word wins for a tool with more than one file: the one that needs the person first.
fn first_shown(w: ConnectionWord) -> u8 {
    match w {
        ConnectionWord::Connected => 0,
        ConnectionWord::WaitingFirstEvent => 1,
        ConnectionWord::NeedsApproval => 2,
        ConnectionWord::SwitchedOff => 3,
        ConnectionWord::NotConnected => 4,
        ConnectionWord::Changed => 5,
    }
}

/// The file a change would write, as the writer read it.
enum Shown {
    Connect(FilePreview),
    Disconnect(UndoPreview),
}

struct Previewed {
    view: SetupPreviewView,
    file: Shown,
}

/// The preview of `change` for `agent`: the first of its files the change writes, or its first
/// file when there is nothing to write. A file that can't be read is the answer.
fn shown(s: &Setup, agent: Agent, change: SetupChange) -> Result<Previewed, Error> {
    let w = s.writer();
    let file = match change {
        SetupChange::Connect => {
            let mut files = Vec::new();
            for f in w.preview(agent).files {
                files.push(f?);
            }
            let i = files.iter().position(|f| !f.already).unwrap_or(0);
            if files.is_empty() {
                return Err(no_file(agent));
            }
            Shown::Connect(files.swap_remove(i))
        }
        SetupChange::Disconnect => {
            let mut files = Vec::new();
            for f in w.undo_preview(agent) {
                files.push(f?);
            }
            let i = files
                .iter()
                .position(|u| u.after.as_deref() != u.before.as_deref())
                .unwrap_or(0);
            if files.is_empty() {
                return Err(no_file(agent));
            }
            Shown::Disconnect(files.swap_remove(i))
        }
    };
    let (target, before, after, backup): (&Target, _, _, _) = match &file {
        Shown::Connect(f) => (
            &f.target,
            f.before.as_deref(),
            Some(f.after.as_slice()),
            // The copy is made only when an existing file is written.
            (f.before.is_some() && !f.already)
                .then_some(s.backups.as_ref())
                .flatten()
                .map(|d| d.to_string_lossy().into_owned()),
        ),
        Shown::Disconnect(u) => (&u.target, u.before.as_deref(), u.after.as_deref(), None),
    };
    let view = SetupPreviewView {
        tool: agent.into(),
        change: change.into(),
        folder: None,
        file: target.file.to_string_lossy().into_owned(),
        file_sha256: hash_of(before),
        lines: whole(before, after),
        backup,
    };
    Ok(Previewed { view, file })
}

fn no_file(agent: Agent) -> Error {
    Error::Refused {
        file: PathBuf::new(),
        refusal: Refusal::with_message(
            Code::NotFound,
            format!("{} has no settings file rondun writes.", agent.label()),
        ),
    }
}

/// The whole file as it would be, line by line: kept, added and removed lines.
fn whole(before: Option<&[u8]>, after: Option<&[u8]>) -> Vec<DiffLine> {
    let text = |b: Option<&[u8]>| String::from_utf8_lossy(b.unwrap_or_default()).into_owned();
    let (before, after) = (text(before), text(after));
    // Enough context that no line is left out.
    let context = before.lines().count() + after.lines().count() + 1;
    diff::diff(&before, &after, context)
        .into_iter()
        .filter_map(|l| {
            let (side, text) = match l {
                diff::Line::Same(_, t) => (DiffSide::Same, t),
                diff::Line::Added(_, t) => (DiffSide::Added, t),
                diff::Line::Removed(_, t) => (DiffSide::Removed, t),
                diff::Line::Gap => return None,
            };
            Some(DiffLine {
                side: side.into(),
                text,
            })
        })
        .collect()
}

/// Why a project's own settings file is never written: `connect` writes the tool's user
/// settings, which hold for every folder on this machine; a file inside a repository goes to
/// everyone who clones it, and their tools would call a command they may not have
/// (docs/open-questions.md, D1). The app shows this message under the preview.
pub fn project_file_refused(folder: &str) -> String {
    format!(
        "rondun changes only the tool's own settings file in your home folder, which holds for every folder on this computer. A settings file inside {folder} would go to everyone who clones that repository, and their tools would call rondun even if they don't have it."
    )
}

fn only_home(folder: Option<&str>) -> Option<ApiAnswer> {
    folder.map(|f| refuse(Code::BadInput, &project_file_refused(f), None))
}

fn body<T: serde::de::DeserializeOwned>(call: &ApiCall<'_>) -> Option<T> {
    serde_json::from_value(call.body.cloned().unwrap_or_default()).ok()
}

fn stale(current: SetupPreviewView) -> ApiAnswer {
    refuse(
        Code::Stale,
        Code::Stale.label(),
        Some(Current::Preview(current)),
    )
}

/// A writer's error in the API's words.
fn refused(e: &Error, current: Option<Current>) -> ApiAnswer {
    let message = e.to_string();
    match e {
        Error::Unreadable { .. } => refuse(Code::BadInput, &message, current),
        Error::Io { err, .. } if err.kind() == std::io::ErrorKind::PermissionDenied => {
            refuse(Code::NotAllowed, &message, current)
        }
        Error::Io { .. } => broken(&message),
        Error::ChangedSincePreview { .. } => refuse(Code::Stale, &message, current),
        Error::Edited { .. } | Error::Busy { .. } => refuse(Code::WrongState, &message, current),
        Error::Refused { refusal, .. } => {
            let mut r = refusal.clone();
            if !e.file().as_os_str().is_empty() {
                r.message = message;
            }
            let body = ErrorBody::from_refusal(&r, current);
            json(body.http_status(), &body)
        }
    }
}

fn refuse(code: Code, message: &str, current: Option<Current>) -> ApiAnswer {
    let body = ErrorBody::from_refusal(&Refusal::with_message(code, message), current);
    json(body.http_status(), &body)
}

/// Something on this machine failed: a 500 the app shows with its reason.
fn broken(why: &str) -> ApiAnswer {
    json(
        500,
        &ErrorBody {
            error: api::ErrorDetail {
                code: api::OpenWord::Unknown("local_settings".into()),
                message: why.to_owned(),
            },
            current: None,
            team_copy: None,
            retry_after_ms: None,
        },
    )
}

fn ok<T: serde::Serialize>(v: &T) -> ApiAnswer {
    json(200, v)
}

fn json<T: serde::Serialize>(status: u16, value: &T) -> ApiAnswer {
    ApiAnswer {
        status,
        body: serde_json::to_value(value).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_keyed_by_its_folder_has_that_folder() {
        assert_eq!(folder_of("path:/work/shop"), "/work/shop");
        assert_eq!(folder_of("github.com/acme/shop"), "");
    }

    /// A file the system won't let us write (read-only, or its folder is) is 403 not_allowed;
    /// one that isn't JSON is 400 bad_input; a change of it made after the preview is 409.
    #[test]
    fn the_writers_errors_in_the_apis_words() {
        let file = PathBuf::from("/home/ana/.claude/settings.json");
        let denied = Error::Io {
            file: file.clone(),
            err: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        };
        let a = refused(&denied, None);
        assert_eq!(a.status, 403);
        assert_eq!(a.body["error"]["code"], "not_allowed");
        let not_json = Error::Unreadable {
            file: file.clone(),
            why: settings_writer::Unreadable::NotJson("expected value".into()),
        };
        assert_eq!(refused(&not_json, None).status, 400);
        let changed = Error::ChangedSincePreview { file };
        assert_eq!(refused(&changed, None).status, 409);
    }

    #[test]
    fn the_whole_file_is_shown_with_no_gap() {
        let before = (1..=20).map(|i| format!("{i}\n")).collect::<String>();
        let after = before.replace("10\n", "ten\n");
        let lines = whole(Some(before.as_bytes()), Some(after.as_bytes()));
        assert_eq!(lines.len(), 21);
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.side.known() != Some(DiffSide::Same))
                .count(),
            2
        );
    }
}
