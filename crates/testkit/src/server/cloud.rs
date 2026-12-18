//! Cloud keys and shortcuts in the test server (plan 07, 3.4, 4.3 and 6.7): enough for a
//! sandbox's files step to be tested. A cloud key acts as an agent of its maker on three groups
//! of routes: `cloud_key_scope`; its repository's `repository_project` and
//! `repository_project_set`; and the project file routes of its team, limited by
//! `rules::project::agent_reach` to its repository's project and active shortcuts. It never
//! deletes. A key whose maker left the team, or that was revoked, is refused with 401.

use super::files::one;
use super::{Answer, Caller, World, new_id, refusal};
use api::project::*;
use api::*;
use rules::project::{Reach, Scope, ShortcutState};
use rules::{Code, Millis, Refusal};

/// A cloud key: its team, repository and maker.
#[derive(Clone)]
pub(super) struct Key {
    pub id: String,
    pub team: TeamId,
    pub repository: RepositoryId,
    pub user: UserId,
    pub revoked: bool,
}

/// A shortcut of a repository.
pub(super) struct Shortcut {
    pub id: ShortcutId,
    pub repository: RepositoryId,
    pub source: ProjectId,
    pub prefix: String,
    pub state: ShortcutState,
    pub maker: UserId,
    pub created_at: Millis,
}

#[derive(Default)]
pub(super) struct Cloud {
    /// By token.
    pub keys: std::collections::HashMap<String, Key>,
    pub shortcuts: Vec<Shortcut>,
}

/// The routes a cloud key may call with its team only.
/// What a cloud key may call in a project: the contract's list, as the team server has it.
const TEAM_ROUTES: &[&str] = api::routes::CLOUD_KEY_PROJECT_ROUTES;

fn not_allowed(why: &str) -> Answer {
    refusal(Refusal::with_message(Code::NotAllowed, why))
}

impl World {
    fn shortcut_view(&self, s: &Shortcut) -> ShortcutView {
        let source = self.files.projects.get(&s.source);
        let status = rules::project::shortcut_status(
            s.state,
            self.repositories
                .get(&s.repository)
                .is_some_and(|r| self.role(&r.team, &s.maker).is_some()),
            source.is_some_and(|p| p.state == rules::project::ProjectState::Active),
        );
        ShortcutView {
            id: s.id.clone(),
            repository: s.repository.clone(),
            source: ProjectRef {
                id: s.source.clone(),
                name: source.map(|p| p.name.clone()).unwrap_or_default(),
            },
            prefix: s.prefix.clone(),
            status: status.into(),
            created_by: Some(PersonRef {
                id: s.maker.clone(),
                name: self.people.get(&s.maker).cloned().unwrap_or_default(),
            }),
            created_at: s.created_at.into(),
            actions: Vec::new(),
        }
    }

    /// A repository's scope, as `rules::project::agent_reach` reads it, now.
    fn scope_of(&self, repository: &RepositoryId) -> Scope {
        Scope {
            own: self
                .files
                .repository_project
                .get(repository)
                .map(|p| p.as_str().to_owned()),
            shortcuts: self
                .cloud
                .shortcuts
                .iter()
                .filter(|s| &s.repository == repository)
                .filter(|s| {
                    self.shortcut_view(s).status.known()
                        == Some(rules::project::ShortcutStatus::Active)
                })
                .map(|s| (s.source.as_str().to_owned(), s.prefix.clone()))
                .collect(),
        }
    }

    /// A repository's shortcuts, as `GET …/repositories/{r}/project` lists them.
    pub(super) fn repository_shortcuts(&self, repository: &RepositoryId) -> Vec<ShortcutView> {
        self.cloud
            .shortcuts
            .iter()
            .filter(|s| &s.repository == repository)
            .map(|s| self.shortcut_view(s))
            .collect()
    }

    fn key_scope(&self, key: &Key) -> CloudKeyScope {
        CloudKeyScope {
            team: key.team.clone(),
            repository: key.repository.clone(),
            repository_name: self
                .repositories
                .get(&key.repository)
                .map(|r| r.name.clone())
                .unwrap_or_default(),
            person: PersonRef {
                id: key.user.clone(),
                name: self.people.get(&key.user).cloned().unwrap_or_default(),
            },
            project: self
                .files
                .repository_project
                .get(&key.repository)
                .map(|id| ProjectRef {
                    id: id.clone(),
                    name: self.files.projects[id].name.clone(),
                }),
            shortcuts: self
                .cloud
                .shortcuts
                .iter()
                .filter(|s| s.repository == key.repository)
                .map(|s| self.shortcut_view(s))
                .collect(),
        }
    }
}

/// The answer to a request made with a cloud key, or `None` when the token isn't one.
pub(super) fn route(
    w: &mut World,
    m: &api::routes::Matched<'_>,
    token: Option<&str>,
    body: &[u8],
    now: Millis,
) -> Option<Answer> {
    let key = token.and_then(|t| w.cloud.keys.get(t)).cloned()?;
    let name = m.route.name;
    if key.revoked || w.role(&key.team, &key.user).is_none() {
        return Some(refusal(Refusal::new(Code::SignedOut)));
    }
    if name == "cloud_key_scope" {
        return Some(one(200, w.key_scope(&key), now));
    }
    let team = m.param("team").map(TeamId::new);
    if team.as_ref() != Some(&key.team) {
        return Some(not_allowed("A cloud key reaches its own team only."));
    }
    let repository_route = name == "repository_project" || name == "repository_project_set";
    if repository_route {
        if m.param("repository") != Some(key.repository.as_str()) {
            return Some(not_allowed("A cloud key reaches its own repository only."));
        }
    } else if !TEAM_ROUTES.contains(&name) {
        return Some(not_allowed("A cloud key can't do this."));
    }
    let scope = w.scope_of(&key.repository);
    if !repository_route {
        let project = m.param("project").unwrap_or("");
        let reached = scope.own.as_deref() == Some(project)
            || scope.shortcuts.iter().any(|(source, _)| source == project);
        if !reached {
            return Some(refusal(Refusal::new(Code::NotFound)));
        }
        if name == "project_file_write" {
            let path = serde_json::from_slice::<ProjectFileWrite>(body)
                .map(|r| r.path)
                .unwrap_or_default();
            if rules::project::agent_reach(&scope, project, &path) != Reach::Write {
                return Some(not_allowed("This file is read only here."));
            }
        }
    }
    let caller = Caller {
        // No machine of the server: a conflict copy is named `cloud`.
        machine: MachineId::new(format!("cloud-key-{}", key.id)),
        user: key.user.clone(),
        scope: Some(scope),
    };
    let team = key.team.clone();
    Some(
        super::files::route(w, &caller, &team, m, body, now)
            .unwrap_or_else(|| refusal(Refusal::new(Code::NotFound))),
    )
}

impl super::FakeServer {
    /// Makes a cloud key of `person` for a repository of `team`. Returns its token.
    pub fn add_cloud_key(
        &self,
        person: &super::TestPerson,
        team: &TeamId,
        repository: &RepositoryId,
    ) -> String {
        let token = format!("asc_{}", new_id().replace('-', ""));
        self.with(|w| {
            w.cloud.keys.insert(
                token.clone(),
                Key {
                    id: new_id(),
                    team: team.clone(),
                    repository: repository.clone(),
                    user: person.id.clone(),
                    revoked: false,
                },
            )
        });
        token
    }

    /// Revokes a cloud key: its next request gets 401.
    pub fn revoke_cloud_key(&self, token: &str) {
        self.with(|w| {
            if let Some(k) = w.cloud.keys.get_mut(token) {
                k.revoked = true;
            }
        });
    }

    /// Makes a shortcut of a repository to another project of its team, as `maker` would.
    /// Returns its id.
    pub fn add_shortcut(
        &self,
        maker: &super::TestPerson,
        repository: &RepositoryId,
        source: &ProjectId,
        prefix: &str,
    ) -> ShortcutId {
        let id = ShortcutId::new(new_id());
        let now = self.clock.now();
        self.with(|w| {
            w.cloud.shortcuts.push(Shortcut {
                id: id.clone(),
                repository: repository.clone(),
                source: source.clone(),
                prefix: prefix.to_owned(),
                state: ShortcutState::Active,
                maker: maker.id.clone(),
                created_at: now,
            })
        });
        id
    }

    /// Removes a shortcut.
    pub fn remove_shortcut(&self, id: &ShortcutId) {
        self.with(|w| {
            for s in w.cloud.shortcuts.iter_mut().filter(|s| &s.id == id) {
                s.state = ShortcutState::Removed;
            }
        });
    }

    /// Makes a repository of a team, as a member's join would. Returns its id.
    pub fn add_repository(&self, team: &TeamId, name: &str) -> RepositoryId {
        let id = RepositoryId::new(new_id());
        self.with(|w| {
            w.repositories.insert(
                id.clone(),
                super::Repo {
                    team: team.clone(),
                    root_key: new_id(),
                    name: name.to_owned(),
                    lease: rules::repository::LEASE_DEFAULT,
                    idle_lease: rules::repository::IDLE_LEASE_DEFAULT,
                    checkpoints: rules::repository::Settings::default().checkpoints,
                    events: Vec::new(),
                },
            )
        });
        id
    }

    /// Attaches a repository to a project, as a member would.
    pub fn set_repository_project(&self, repository: &RepositoryId, project: &ProjectId) {
        self.with(|w| {
            w.files
                .repository_project
                .insert(repository.clone(), project.clone())
        });
    }
}
