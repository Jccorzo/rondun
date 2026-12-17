//! Moving many repositories of this machine to one place at once (`local_repositories_join_all`,
//! `rondun join <team> --all`, `rondun move <team>`): the one list the person ticked.
//!
//! Each repository is decided on its own, so one that is refused does not stop the others:
//!
//! - on this machine: it joins the place (`rules::repository::join_ask`), carrying what
//!   `rules::moves::join_carries` allows, and its project is shared with it when asked;
//! - in the person's own workspace, the place a team: it moves (`rules::moves::move_check` with
//!   what this machine knows, then a pending move the core sends). The repositories of one
//!   project move together, as one move; every other repository is a move of its own;
//! - in that place already, or on its way there: nothing new is started;
//! - anything else is refused with the words of the rule that refuses it. A team whose cloud
//!   ended is refused before anything is kept (`rules::moves::move_check_here`, `may_join_here`):
//!   its words say the repository was not moved, as nothing waits to be sent (CW15).
//!
//! The answer says what was started; the joins and moves go on in the background.

use api::ErrorDetail;
use api::local::{LocalJoinAll, LocalJoinResult};
use api::views::TeamCopy;
use api::{ErrorBody, RepositoryId};
use rules::actions::Surface;
use rules::moves::{JoinAllOutcome, MoveFacts, move_check, move_check_here};
use rules::people::{CloudAccess, Role};
use rules::repository::{Home, JoinAsk, JoinFrom, join_ask};
use rules::{Millis, Refusal};
use std::collections::BTreeMap;
use store::{RepositoryRow, Store, StoreError};

fn result(repository: &str, outcome: JoinAllOutcome) -> LocalJoinResult {
    LocalJoinResult {
        repository: RepositoryId::new(repository),
        outcome: outcome.into(),
        refused: None,
        team_copy: None,
    }
}

fn refused(repository: &str, why: &Refusal, copy: Option<TeamCopy>) -> LocalJoinResult {
    LocalJoinResult {
        refused: Some(ErrorDetail {
            code: why.code.into(),
            message: why.message.clone(),
        }),
        team_copy: copy,
        ..result(repository, JoinAllOutcome::Refused)
    }
}

fn refusal_of(e: StoreError) -> Refusal {
    match e {
        StoreError::Refused(r) => r,
        other => Refusal::with_message(rules::Code::LocalStore, other.to_string()),
    }
}

/// Starts what the list asks for, one repository at a time; the outcome of each, in the order
/// asked. `folders`: where project files are kept, to share projects; `None` shares none.
pub fn join_all(
    s: &mut Store,
    folders: Option<&platform::Folders>,
    req: &LocalJoinAll,
    surface: Surface,
    now: Millis,
) -> Vec<LocalJoinResult> {
    let team = req.team.as_str();
    let history = req.history.as_ref().map(|h| h.0).unwrap_or_default();
    let teams = s.cached_teams(now).unwrap_or_default();
    let target = teams.iter().find(|t| t.id == team);
    let to_name = target.map_or(team, |t| t.name.as_str()).to_owned();
    let to_personal = target.is_some_and(|t| t.is_personal);
    let target_cloud = target
        .and_then(|t| t.cloud.as_ref())
        .and_then(|c| c.known())
        .map_or(CloudAccess::Free, |c| c.access);
    let mut out: BTreeMap<String, LocalJoinResult> = BTreeMap::new();
    // Repositories of the person's own workspace that move, by the group they move in.
    let mut moving: BTreeMap<String, Vec<RepositoryRow>> = BTreeMap::new();
    for id in &req.repositories {
        let id = id.as_str();
        let repo = match s.repository(id, now) {
            Ok(r) => r,
            Err(e) => {
                out.insert(id.into(), refused(id, &refusal_of(e), None));
                continue;
            }
        };
        if !surface.is_person() {
            let why = move_check(&MoveFacts {
                by_person: false,
                ..facts(&to_name, target_cloud)
            })
            .expect_err("only a person moves");
            out.insert(id.into(), refused(id, &why, None));
            continue;
        }
        if s.moving_to(id, now).ok().flatten().as_deref() == Some(team) {
            out.insert(id.into(), result(id, JoinAllOutcome::AlreadyThere));
            continue;
        }
        let own_workspace = teams
            .iter()
            .any(|t| Some(t.id.as_str()) == repo.team_id.as_deref() && t.is_personal);
        let in_workspace =
            repo.home == Home::Team && repo.team_id.as_deref() != Some(team) && own_workspace;
        if in_workspace {
            let group = match s.project_of(id) {
                Ok(Some(p)) => format!("project:{}", p.id),
                _ => format!("repository:{id}"),
            };
            moving.entry(group).or_default().push(repo);
            continue;
        }
        let argument = rules::moves::team_argument(&to_name, team);
        let from = JoinFrom::of(repo.team_id.as_deref(), own_workspace, team, &argument);
        let ask = match join_ask(repo.home, from) {
            Ok(ask) => ask,
            Err(why) => {
                // In a real team: the words of the move's rule say what may move.
                let why = if repo.home == Home::Team {
                    move_check(&MoveFacts {
                        from_own_workspace: false,
                        ..facts(&to_name, target_cloud)
                    })
                    .err()
                    .unwrap_or(why)
                } else {
                    why
                };
                out.insert(id.into(), refused(id, &why, None));
                continue;
            }
        };
        if ask == JoinAsk::AlreadyThere {
            out.insert(id.into(), result(id, JoinAllOutcome::AlreadyThere));
            continue;
        }
        // Refused before anything is kept, so its words say it was not moved (CW15).
        if let Err(why) = rules::moves::may_join_here(target_cloud, &to_name) {
            out.insert(id.into(), refused(id, &why, None));
            continue;
        }
        let open = s
            .items(id, now)
            .unwrap_or_default()
            .into_iter()
            .filter(|i| {
                !matches!(
                    i.status,
                    rules::item::ItemStatus::Done | rules::item::ItemStatus::Held
                )
            })
            .map(|i| i.id)
            .collect::<Vec<_>>();
        if let Err(e) = s.start_join_with(id, team, &open, history, now) {
            out.insert(id.into(), refused(id, &refusal_of(e), None));
            continue;
        }
        if req.share_projects
            && let Some(folders) = folders
            && let Ok(Some(project)) = s.project_of(id)
            && project.home == Home::Machine
        {
            // The repository joined either way; a share refused at once is kept on the
            // project, so its views say why.
            if let Err(e) = crate::files::views::share(
                s,
                folders,
                &project.id,
                &api::project::ProjectShare {
                    team: req.team.clone(),
                },
                surface,
            ) {
                let _ = s.keep_share_refusal(&project.id, &e.refusal());
            }
        }
        out.insert(id.into(), result(id, JoinAllOutcome::Joining));
    }
    for (group, repos) in moving {
        let ids: Vec<String> = repos.iter().map(|r| r.id.clone()).collect();
        let from = repos[0].team_id.clone().unwrap_or_default();
        let from_owner = teams
            .iter()
            .any(|t| t.id == from && t.is_personal && t.role == Role::Owner);
        let left_behind = match group.strip_prefix("project:") {
            Some(project) => {
                let all = s.project_repositories(project).unwrap_or_default();
                let behind = all
                    .iter()
                    .any(|r| !req.repositories.iter().any(|a| a.as_str() == r));
                if behind {
                    s.project(project).ok().map(|p| p.name)
                } else {
                    None
                }
            }
            None => None,
        };
        let copy = repos
            .iter()
            .filter_map(|r| r.team_copy.clone())
            .find(|c| c.team.as_str() == team);
        // Refused here, nothing is kept: a cloud that ended says it was not moved (CW15).
        let checked = move_check_here(&MoveFacts {
            from_own_workspace: from_owner,
            to_personal,
            to_role: target.map(|t| t.role),
            project_left_behind: left_behind.as_deref(),
            target_has_it: copy.is_some(),
            ..facts(&to_name, target_cloud)
        });
        let started = checked.and_then(|()| {
            s.start_move(
                &uuid::Uuid::new_v4().to_string(),
                &ids,
                team,
                history,
                &[],
                now,
            )
            .map(|_| ())
            .map_err(refusal_of)
        });
        for id in &ids {
            let r = match &started {
                Ok(()) => result(id, JoinAllOutcome::Moving),
                Err(why) => refused(id, why, copy.clone()),
            };
            out.insert(id.clone(), r);
        }
    }
    req.repositories
        .iter()
        .filter_map(|id| out.remove(id.as_str()))
        .collect()
}

/// The facts of a move as this machine knows them, before what each case sets: a person, from
/// the own workspace, into a team they are a member of, with nothing the server alone knows
/// (names taken, bytes).
fn facts(to_name: &str, target_cloud: CloudAccess) -> MoveFacts<'_> {
    MoveFacts {
        by_person: true,
        from_own_workspace: true,
        same_team: false,
        to_personal: false,
        to_role: Some(Role::Member),
        to_name,
        project_left_behind: None,
        target_has_it: false,
        project_name_taken: None,
        target_bytes: 0,
        moving_bytes: 0,
        target_cloud,
    }
}

/// The answer of a refused join or move, as an error body.
pub fn body_of(r: &LocalJoinResult) -> Option<ErrorBody> {
    r.refused.as_ref().map(|e| ErrorBody {
        error: e.clone(),
        current: None,
        team_copy: r.team_copy.clone().map(Box::new),
        retry_after_ms: None,
    })
}
