//! Where repositories live: the first step of a repository rondun sees for the first time, and
//! sending the moves the person asked for (`rules::moves`).
//!
//! **New repositories.** The decision is `rules::moves::new_repository_step(signed_in,
//! setting, team_has_it, workspace_cloud)`, and it is split in two on purpose. Whoever sees the
//! repository first is often a hook: it has a 2 second budget, must fail open, and never calls
//! the server. So the hook (or `local_repository_add`) only writes the row, marked `placing`,
//! with its home `machine`. The core's next pass takes the step here:
//!
//! - signed out: every waiting repository stays on this machine (`StayHere`), and is not asked
//!   again: moving it later is the person's choice (`local_repositories_join_all`);
//! - signed in: `GET /v0/me` (the person's workspace and its cloud), then
//!   `POST /v0/me/team-copies` for the waiting addresses, then the step for each. Until both
//!   answers are known nothing is decided and nothing is sent: a repository that one of the
//!   person's teams has must never go to the workspace by itself.
//!
//! **Moves.** Each pending move is sent as `PUT /v0/teams/{from}/moves/{move}` with its id, so a
//! retry after a lost answer gets the same answer. Accepted: `Rehome` for its repositories and
//! their projects. Refused: the answer is kept (with the team's copy when the team has the
//! repository already). 402 `cloud_ended`: the move waits with the target team
//! ([`crate::cloud_wait`]). No answer: it is sent again at the next round.

use crate::cloud_wait::{CloudWaits, is_cloud_ended};
use crate::local::{Local, NewRepository};
use crate::net::{Reply, Server};
use crate::sync::Stop;
use api::requests::{MeAnswer, MoveAnswer, TeamCopiesAnswer, TeamCopiesRequest};
use api::views::TeamCopy;
use rules::Millis;
use rules::moves::{NewRepositoryStep, new_repository_step};
use rules::people::CloudAccess;

/// The most addresses one `team-copies` request asks for.
pub const TEAM_COPIES_MAX: usize = 100;

/// What one pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomePass {
    /// New repositories placed, by step.
    pub stayed: usize,
    pub joined_workspace: usize,
    pub asked: usize,
    pub moves_accepted: usize,
    pub moves_refused: usize,
}

/// Signed out: every repository that waits for its first step stays on this machine.
pub fn place_signed_out<L: Local>(local: &L) -> Result<usize, Stop> {
    let waiting = local.to_place()?;
    for r in &waiting {
        local.place(&r.id, NewRepositoryStep::StayHere, None, None)?;
    }
    Ok(waiting.len())
}

/// One pass: new repositories, then the teams whose cloud is on again, then pending moves.
pub async fn pass<L: Local>(
    local: &L,
    server: &Server,
    waits: &CloudWaits,
    now: Millis,
) -> Result<HomePass, Stop> {
    let mut done = HomePass::default();
    let waiting = local.to_place()?;
    let me = if !waiting.is_empty() || !waits.is_empty() {
        me(local, server).await?
    } else {
        None
    };
    if let Some(me) = &me {
        // The server says these teams may send again: what waits for them goes now.
        for team in &me.teams {
            let on = team
                .cloud
                .as_ref()
                .and_then(|c| c.known())
                .is_some_and(|c| c.access.may_send());
            if on {
                waits.ended_wait(&team.id);
            }
        }
        if !waiting.is_empty() {
            place(local, server, me, &waiting, &mut done).await?;
        }
    }
    send_moves(local, server, waits, now, &mut done).await?;
    Ok(done)
}

/// The person's teams. A refusal (an older server) is not a stop: nothing is decided.
pub(crate) async fn me<L: Local>(local: &L, server: &Server) -> Result<Option<MeAnswer>, Stop> {
    match server.route::<(), MeAnswer>("me", &[], None, None).await {
        Reply::Done { answer, .. } => {
            local.cache_me(&answer)?;
            Ok(Some(answer))
        }
        Reply::Refused { .. } | Reply::NotMember(_) => Ok(None),
        other => Err(stop_of(other)),
    }
}

/// The step for each waiting repository, once the person's teams and the teams that have each
/// address are known.
async fn place<L: Local>(
    local: &L,
    server: &Server,
    me: &MeAnswer,
    waiting: &[NewRepository],
    done: &mut HomePass,
) -> Result<(), Stop> {
    let workspace = me.teams.iter().find(|t| t.is_personal);
    let mut copies: Vec<TeamCopy> = Vec::new();
    for chunk in waiting.chunks(TEAM_COPIES_MAX) {
        let req = TeamCopiesRequest {
            root_keys: chunk.iter().map(|r| r.root_key.clone()).collect(),
        };
        match server
            .route::<_, TeamCopiesAnswer>("team_copies", &[], None, Some(&req))
            .await
        {
            Reply::Done { answer, .. } => copies.extend(answer.copies),
            // An older server: it has no workspace either, so everything stays here. With a
            // workspace, nothing is decided until the answer is known.
            Reply::Refused { .. } | Reply::NotMember(_) if workspace.is_none() => {}
            Reply::Refused { .. } | Reply::NotMember(_) => return Ok(()),
            other => return Err(stop_of(other)),
        }
    }
    let setting = local.new_repositories()?;
    // A cloud this version doesn't know, or an older server's answer without one: refuse
    // nothing (`api::views::CloudView::known`).
    let workspace_cloud = workspace
        .and_then(|w| w.cloud.as_ref())
        .and_then(|c| c.known())
        .map_or(CloudAccess::Free, |c| c.access);
    for r in waiting {
        // The answer is by team name: the first is the one the card names.
        let copy = copies
            .iter()
            .find(|c| c.root_key == r.root_key && !is_personal(me, &c.team));
        let mut step = new_repository_step(true, setting, copy.is_some(), workspace_cloud);
        if step == NewRepositoryStep::JoinWorkspace && workspace.is_none() {
            // A server without a workspace for the person: nowhere to go.
            step = NewRepositoryStep::StayHere;
        }
        local.place(&r.id, step, workspace.map(|w| &w.id), copy)?;
        match step {
            NewRepositoryStep::StayHere => done.stayed += 1,
            NewRepositoryStep::JoinWorkspace => done.joined_workspace += 1,
            NewRepositoryStep::AskTeam => done.asked += 1,
        }
    }
    Ok(())
}

fn is_personal(me: &MeAnswer, team: &api::TeamId) -> bool {
    me.teams.iter().any(|t| &t.id == team && t.is_personal)
}

async fn send_moves<L: Local>(
    local: &L,
    server: &Server,
    waits: &CloudWaits,
    now: Millis,
    done: &mut HomePass,
) -> Result<(), Stop> {
    for m in local.pending_moves()? {
        let to = &m.request.to_team;
        if !waits.may_send(to, now) {
            continue;
        }
        let reply: Reply<MoveAnswer> = server
            .route(
                "move",
                &[m.from.as_str(), m.id.as_str()],
                None,
                Some(&m.request),
            )
            .await;
        match reply {
            Reply::Done { answer, .. } => {
                local.move_answered(&m.id, &answer)?;
                waits.ended_wait(to);
                done.moves_accepted += 1;
            }
            Reply::Refused { body, .. } if is_cloud_ended(&body) => {
                waits.ended(to, body, now);
            }
            // "Not a member" of the target is the move's own answer (`move_check`), not this
            // machine leaving the workspace.
            Reply::Refused { body, .. } | Reply::NotMember(body) => {
                local.move_refused(&m.id, &body)?;
                done.moves_refused += 1;
            }
            other => return Err(stop_of(other)),
        }
    }
    Ok(())
}

/// Why a pass stops, for an answer that is not the one asked for.
fn stop_of<T>(reply: Reply<T>) -> Stop {
    match reply {
        Reply::SignedOut => Stop::SignedOut,
        Reply::UpdateRequired(body) => Stop::UpdateRequired(Box::new(body)),
        Reply::NoAnswer(why) => Stop::NoAnswer(why),
        Reply::Refused { body, .. } | Reply::NotMember(body) => Stop::NoAnswer(body.error.message),
        Reply::Done { .. } => Stop::NoAnswer("an answer out of order".into()),
    }
}
