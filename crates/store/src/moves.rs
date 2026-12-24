//! Where a repository's home goes after it is made (`rules::moves`): a new repository's first
//! step, the card "Work on it in <team>?" and its answer, and moves from the person's own
//! workspace to a team.
//!
//! A move is a row of `moves` with the repositories it takes, sent by the core as
//! `PUT /v0/teams/{from}/moves/{id}` until the server answers. Its upload state is moved by
//! `rules::repository::upload_step` in a write that checks the old state in its `WHERE`. An
//! accepted move takes `rules::repository::HomeMove::Rehome` for each of its repositories and
//! `rules::project::ProjectHomeMove::Rehome` for their projects, in the same write, each with
//! the old team in its `WHERE`: an answer that comes twice, or after the person left, changes
//! nothing.
//!
//! Outbox rows queued before a repository moved are left as they are. They carry no team: the
//! core sends them under the repository's team when it sends them, and a row that was already
//! on its way under the old team is read by the server at the old path, which it sends on to
//! the repository's team now.

use crate::repositories::{self, RepositoryRow};
use crate::{Result, Store};
use api::ErrorBody;
use api::requests::{MoveAnswer, MoveRequest, ProjectName};
use api::views::TeamCopy;
use rules::attention::TeamCopyAnswer;
use rules::moves::{MoveHistory, NewRepositoryStep};
use rules::project::{ProjectHomeMove, project_home_step};
use rules::repository::{Home, HomeMove, UploadState, home_step, upload_step};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};

/// A move of repositories from the person's own workspace to a team, as this machine keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct MoveRow {
    /// The move's id: the `{move}` of its path. The same id gets the same answer.
    pub id: String,
    pub from_team: String,
    pub to_team: String,
    pub history: MoveHistory,
    /// Its repositories, as they are now.
    pub repositories: Vec<RepositoryRow>,
    pub project_names: Vec<ProjectName>,
    pub upload: UploadState,
    /// The server's refusal, once refused.
    pub answer: Option<ErrorBody>,
    pub at: Millis,
}

impl MoveRow {
    /// What the core sends: the repositories by the server's ids.
    pub fn request(&self) -> MoveRequest {
        MoveRequest {
            to_team: api::TeamId::new(&self.to_team),
            repositories: self
                .repositories
                .iter()
                .map(|r| api::RepositoryId::new(r.team_repository_id.as_deref().unwrap_or(&r.id)))
                .collect(),
            history: self.history.into(),
            project_names: self.project_names.clone(),
        }
    }
}

/// A `moves` row's columns, as read: from, to, history, project names, upload, answer, at.
type MoveColumns = (String, String, String, String, String, Option<String>, i64);

fn move_row(tx: &Transaction<'_>, id: &str) -> Result<Option<MoveRow>> {
    let row: Option<MoveColumns> = tx
        .query_row(
            "SELECT from_team, to_team, history, project_names, upload, answer, at
             FROM moves WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((from_team, to_team, history, names, upload, answer, at)) = row else {
        return Ok(None);
    };
    let ids: Vec<String> = tx
        .prepare_cached(
            "SELECT repository_id FROM move_repositories WHERE move_id = ?1 ORDER BY repository_id",
        )?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut repositories = Vec::new();
    for r in ids {
        repositories.push(repositories::get(tx, &r)?);
    }
    Ok(Some(MoveRow {
        id: id.to_owned(),
        from_team,
        to_team,
        history: crate::error::word(&history)?,
        repositories,
        project_names: serde_json::from_str(&names)?,
        upload: crate::error::word(&upload)?,
        answer: answer.map(|a| serde_json::from_str(&a)).transpose()?,
        at: Millis(at),
    }))
}

/// The pending move that takes this repository, if any.
pub(crate) fn pending_move_of(tx: &Transaction<'_>, repository: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT m.id FROM moves m JOIN move_repositories r ON r.move_id = m.id
             WHERE r.repository_id = ?1 AND m.upload = 'pending' ORDER BY m.at LIMIT 1",
            [repository],
            |r| r.get(0),
        )
        .optional()?)
}

/// Settles a pending move: `pending → accepted | refused` (`rules::repository::upload_step`),
/// in a write that checks `upload = 'pending'`. Whether it moved.
fn settle_move(
    tx: &Transaction<'_>,
    id: &str,
    answer: UploadState,
    body: Option<&ErrorBody>,
    now: Millis,
) -> Result<bool> {
    let current: Option<String> = tx
        .query_row("SELECT upload FROM moves WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    let current: UploadState = crate::error::word(
        &current.ok_or_else(|| Refusal::with_message(Code::NotFound, "No such move."))?,
    )?;
    let to = upload_step(current, answer)?;
    if to == current {
        return Ok(false);
    }
    let body = body.map(serde_json::to_string).transpose()?;
    let n = tx.execute(
        "UPDATE moves SET upload = ?1, answer = ?2, settled_at = ?3
         WHERE id = ?4 AND upload = ?5",
        params![to.as_str(), body, now.0, id, current.as_str()],
    )?;
    Ok(n == 1)
}

/// `HomeMove::Rehome` of one repository from `from` to `to`, with the old team in the `WHERE`,
/// and `ProjectHomeMove::Rehome` of its project the same way, with the name the project has in
/// the new team when the server said it. Whether the repository moved.
pub(crate) fn rehome_in(
    tx: &Transaction<'_>,
    repository: &str,
    from: &str,
    to: &str,
    project_names: &[api::project::ProjectRef],
) -> Result<bool> {
    let repo = repositories::get(tx, repository)?;
    if repo.home != Home::Team || repo.team_id.as_deref() != Some(from) {
        return Ok(false);
    }
    let next = home_step(repo.home, HomeMove::Rehome)?;
    let n = tx.execute(
        "UPDATE repositories SET home = ?1, team_id = ?2, version = version + 1
         WHERE id = ?3 AND home = ?4 AND team_id = ?5",
        params![next.as_str(), to, repository, repo.home.as_str(), from],
    )?;
    if n != 1 {
        return Ok(false);
    }
    let project: Option<(String, String)> = tx
        .query_row(
            "SELECT p.id, p.home FROM projects p JOIN project_repositories r ON r.project_id = p.id
             WHERE r.repository_id = ?1 AND p.team_id = ?2",
            params![repository, from],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((project, home)) = project {
        let home: Home = crate::error::word(&home)?;
        if let Ok(next) = project_home_step(home, ProjectHomeMove::Rehome) {
            let name = project_names
                .iter()
                .find(|p| p.id.as_str() == project)
                .map(|p| p.name.clone());
            tx.execute(
                "UPDATE projects SET home = ?1, team_id = ?2, name = coalesce(?3, name)
                 WHERE id = ?4 AND home = ?5 AND team_id = ?6",
                params![next.as_str(), to, name, project, home.as_str(), from],
            )?;
        }
    }
    Ok(true)
}

/// Every pending move that takes this repository is settled as refused with `body` (the
/// server said "not a member": the repository leaves whatever is pending).
pub(crate) fn refuse_moves_of(
    tx: &Transaction<'_>,
    repository: &str,
    body: &ErrorBody,
    now: Millis,
) -> Result<()> {
    while let Some(id) = pending_move_of(tx, repository)? {
        settle_move(tx, &id, UploadState::Refused, Some(body), now)?;
    }
    Ok(())
}

impl Store {
    /// The repositories rondun saw for the first time and the core has not placed yet.
    pub fn repositories_to_place(&mut self, now: Millis) -> Result<Vec<RepositoryRow>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare(&format!(
                "SELECT {} FROM repositories WHERE placing = 1 ORDER BY name, id",
                repositories::COLUMNS
            ))?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(repositories::from_row(r)?);
            }
            Ok(out)
        })
    }

    /// Takes a new repository's first step (`rules::moves::new_repository_step`), in one write
    /// guarded by `placing = 1`: a repository placed already, or one the person joined or left
    /// meanwhile, is left as it is.
    ///
    /// - `StayHere`: it stays on this machine.
    /// - `JoinWorkspace`: its join to `workspace` starts in the same write, carrying everything
    ///   (`rules::moves::join_carries` into the person's own workspace). Offline it waits as
    ///   `joining`.
    /// - `AskTeam`: it stays here, and the row keeps `copy` for the card.
    pub fn place_repository(
        &mut self,
        repository: &str,
        step: NewRepositoryStep,
        workspace: Option<&str>,
        copy: Option<&TeamCopy>,
        now: Millis,
    ) -> Result<RepositoryRow> {
        self.write(now, |tx| {
            let repo = repositories::get(tx, repository)?;
            if !repo.placing || repo.home != Home::Machine {
                return Ok(repo);
            }
            match (step, workspace, copy) {
                (NewRepositoryStep::JoinWorkspace, Some(workspace), _) => {
                    let open = open_items(tx, repository)?;
                    crate::team::join_in(tx, repository, workspace, &open, MoveHistory::All, now)?;
                    crate::project_links::goes_along(tx, repository, workspace)?;
                }
                (NewRepositoryStep::AskTeam, _, Some(copy)) => {
                    tx.execute(
                        "UPDATE repositories SET placing = 0, team_copy = ?1,
                           team_copy_answer = NULL
                         WHERE id = ?2 AND placing = 1",
                        params![serde_json::to_string(copy)?, repository],
                    )?;
                }
                _ => {
                    tx.execute(
                        "UPDATE repositories SET placing = 0 WHERE id = ?1 AND placing = 1",
                        [repository],
                    )?;
                }
            }
            repositories::get(tx, repository)
        })
    }

    /// The person's answer to the card "Work on it in <team>?" (`TeamCopyAnswer`), kept so the
    /// card is not asked again. `Team` joins `team` (or the team of the copy the row keeps) with
    /// `history`, as a join from this machine would; a repository in the person's own
    /// workspace whose move was refused because that team has it leaves the workspace on this
    /// machine first (its past stays in the workspace). `Machine` keeps it here.
    pub fn answer_team_copy(
        &mut self,
        repository: &str,
        answer: TeamCopyAnswer,
        team: Option<&str>,
        history: MoveHistory,
        now: Millis,
    ) -> Result<RepositoryRow> {
        self.write(now, |tx| {
            let mut repo = repositories::get(tx, repository)?;
            if answer == TeamCopyAnswer::Team {
                let Some(team) = team
                    .map(str::to_owned)
                    .or_else(|| repo.team_copy.as_ref().map(|c| c.team.as_str().to_owned()))
                else {
                    return Err(Refusal::with_message(
                        Code::BadInput,
                        "Say which team to work on it in.",
                    )
                    .into());
                };
                if repo.home == Home::Team && repo.team_id.as_deref() != Some(&team) {
                    if pending_move_of(tx, repository)?.is_some() {
                        return Err(rules::repository::may_leave(true)
                            .expect_err("a pending move refuses")
                            .into());
                    }
                    crate::team::leave_in(tx, repository, Some(&team))?;
                    repo = repositories::get(tx, repository)?;
                }
                if !(repo.home == Home::Joining && repo.team_id.as_deref() == Some(&team)) {
                    let open = open_items(tx, repository)?;
                    crate::team::join_in(tx, repository, &team, &open, history, now)?;
                }
            }
            tx.execute(
                "UPDATE repositories SET team_copy_answer = ?1, placing = 0 WHERE id = ?2",
                params![answer.as_str(), repository],
            )?;
            repositories::get(tx, repository)
        })
    }

    /// Records a move of `repositories` (ids of this machine) from the team they are in, the
    /// person's own workspace, to `to_team`. The core sends it. The same id again answers the
    /// move already kept. A repository that is not in a team, is in another team than the
    /// others, or is in a pending move is refused, and nothing is kept.
    pub fn start_move(
        &mut self,
        id: &str,
        repositories: &[String],
        to_team: &str,
        history: MoveHistory,
        project_names: &[ProjectName],
        now: Millis,
    ) -> Result<MoveRow> {
        self.write(now, |tx| {
            if let Some(row) = move_row(tx, id)? {
                return Ok(row);
            }
            if repositories.is_empty() {
                return Err(Refusal::with_message(
                    Code::BadInput,
                    "Name the repositories to move.",
                )
                .into());
            }
            let mut from: Option<String> = None;
            for r in repositories {
                let repo = repositories::get(tx, r)?;
                let Some(team) = repo.team_id.filter(|_| repo.home == Home::Team) else {
                    return Err(Refusal::new(Code::WrongState).into());
                };
                if from.as_ref().is_some_and(|f| *f != team) {
                    return Err(Refusal::new(Code::BadInput).into());
                }
                if pending_move_of(tx, r)?.is_some() {
                    return Err(rules::repository::may_leave(true)
                        .expect_err("a pending move refuses")
                        .into());
                }
                from = Some(team);
            }
            let from = from.unwrap_or_default();
            tx.execute(
                "INSERT INTO moves (id, from_team, to_team, history, project_names, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    from,
                    to_team,
                    history.as_str(),
                    serde_json::to_string(project_names)?,
                    now.0
                ],
            )?;
            for r in repositories {
                tx.execute(
                    "INSERT INTO move_repositories (move_id, repository_id) VALUES (?1, ?2)
                     ON CONFLICT DO NOTHING",
                    params![id, r],
                )?;
            }
            move_row(tx, id)?.ok_or_else(|| Refusal::new(Code::NotFound).into())
        })
    }

    /// A move by its id.
    pub fn move_row(&mut self, id: &str, now: Millis) -> Result<Option<MoveRow>> {
        self.read(now, |tx| move_row(tx, id))
    }

    /// The moves that wait for the server, oldest first.
    pub fn pending_moves(&mut self, now: Millis) -> Result<Vec<MoveRow>> {
        self.read(now, |tx| {
            let ids: Vec<String> = tx
                .prepare("SELECT id FROM moves WHERE upload = 'pending' ORDER BY at, id")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut out = Vec::new();
            for id in ids {
                out.extend(move_row(tx, &id)?);
            }
            Ok(out)
        })
    }

    /// The team a repository is moving to while its move waits for the server.
    pub fn moving_to(&mut self, repository: &str, now: Millis) -> Result<Option<String>> {
        self.read(now, |tx| {
            Ok(match pending_move_of(tx, repository)? {
                Some(id) => move_row(tx, &id)?.map(|m| m.to_team),
                None => None,
            })
        })
    }

    /// Why the newest move of this repository was refused, while it is still in the team that
    /// move would have taken it out of. A newer move ends it.
    pub fn move_refusal(&mut self, repository: &str, now: Millis) -> Result<Option<ErrorBody>> {
        self.read(now, |tx| {
            let newest: Option<String> = tx
                .query_row(
                    "SELECT m.id FROM moves m JOIN move_repositories r ON r.move_id = m.id
                     WHERE r.repository_id = ?1 ORDER BY m.at DESC, m.rowid DESC LIMIT 1",
                    [repository],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(row) = newest.map(|id| move_row(tx, &id)).transpose()?.flatten() else {
                return Ok(None);
            };
            let here = repositories::get(tx, repository)?;
            Ok(match row.answer {
                Some(body) if here.team_id.as_deref() == Some(row.from_team.as_str()) => Some(body),
                _ => None,
            })
        })
    }

    /// Whether a move of this repository waits for the server (`rules::repository::may_leave`).
    pub fn move_pending(&mut self, repository: &str, now: Millis) -> Result<bool> {
        self.read(now, |tx| Ok(pending_move_of(tx, repository)?.is_some()))
    }

    /// The server accepted a move: it is settled, and each of its repositories and their
    /// projects take `Rehome` to the team of the answer, in one write. Repeating it changes
    /// nothing.
    pub fn move_answered(&mut self, id: &str, answer: &MoveAnswer, now: Millis) -> Result<MoveRow> {
        self.write(now, |tx| {
            let row = move_row(tx, id)?.ok_or_else(|| Refusal::new(Code::NotFound))?;
            settle_move(tx, id, UploadState::Accepted, None, now)?;
            for r in &row.repositories {
                rehome_in(
                    tx,
                    &r.id,
                    &row.from_team,
                    answer.team.as_str(),
                    &answer.projects,
                )?;
                tx.execute(
                    "UPDATE repositories SET team_copy = NULL, team_copy_answer = NULL
                     WHERE id = ?1",
                    [&r.id],
                )?;
            }
            move_row(tx, id)?.ok_or_else(|| Refusal::new(Code::NotFound).into())
        })
    }

    /// The server refused a move: it keeps the answer. When the team has a repository already,
    /// the answer carries the team's copy: the repository of the same address keeps it for the
    /// card, unanswered.
    pub fn move_refused(&mut self, id: &str, body: &ErrorBody, now: Millis) -> Result<MoveRow> {
        self.write(now, |tx| {
            let row = move_row(tx, id)?.ok_or_else(|| Refusal::new(Code::NotFound))?;
            if settle_move(tx, id, UploadState::Refused, Some(body), now)?
                && let Some(copy) = &body.team_copy
            {
                let json = serde_json::to_string(copy.as_ref())?;
                for r in row
                    .repositories
                    .iter()
                    .filter(|r| r.root_key == copy.root_key)
                {
                    tx.execute(
                        "UPDATE repositories SET team_copy = ?1, team_copy_answer = NULL
                         WHERE id = ?2",
                        params![json, r.id],
                    )?;
                }
            }
            move_row(tx, id)?.ok_or_else(|| Refusal::new(Code::NotFound).into())
        })
    }

    /// The server says a repository is in `to` now (the board's `RepositoryRef::team`): it
    /// moved from another of the person's machines or from the browser. `Rehome` with the old
    /// team in the `WHERE`; a pending move of it to the same team was done by the server
    /// already, so it is settled as accepted and its other repositories follow (a move is all
    /// or nothing). Whether the repository moved.
    pub fn rehome(&mut self, repository: &str, from: &str, to: &str, now: Millis) -> Result<bool> {
        self.write(now, |tx| {
            let moved = rehome_in(tx, repository, from, to, &[])?;
            let there = repositories::get(tx, repository)?.team_id.as_deref() == Some(to);
            if there
                && let Some(id) = pending_move_of(tx, repository)?
                && let Some(row) = move_row(tx, &id)?
                && row.to_team == to
            {
                settle_move(tx, &id, UploadState::Accepted, None, now)?;
                for r in &row.repositories {
                    rehome_in(tx, &r.id, &row.from_team, to, &[])?;
                }
            }
            Ok(moved)
        })
    }

    /// Whether a join left this session behind (its repository's join did not carry it, or the
    /// server skipped it): its checkpoints are never sent to the team.
    pub fn left_behind(&mut self, session: &str, now: Millis) -> Result<bool> {
        self.read(now, |tx| {
            Ok(tx
                .query_row(
                    "SELECT carried FROM join_sessions WHERE session_id = ?1",
                    [session],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
                == Some(0))
        })
    }
}

/// The ids of a repository's open items, as a join lists them: not done, not held back.
pub(crate) fn open_items(tx: &Transaction<'_>, repository: &str) -> Result<Vec<String>> {
    use rules::item::ItemStatus;
    Ok(tx
        .prepare_cached(
            "SELECT id FROM temp.item_now WHERE repository_id = ?1 AND status NOT IN (?2, ?3)
             ORDER BY created_at, id",
        )?
        .query_map(
            params![
                repository,
                ItemStatus::Done.as_str(),
                ItemStatus::Held.as_str()
            ],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    use api::requests::{JoinAnswer, JoinRequest};
    use rules::session::HookEvent;

    fn copy(team: &str, root_key: &str) -> TeamCopy {
        TeamCopy {
            team: api::TeamId::new(team),
            team_name: "Acme".into(),
            repository: api::views::RepositoryRef {
                id: api::RepositoryId::new("acme-repo"),
                name: "app".into(),
                home: Home::Team.into(),
                team: Some(api::TeamId::new(team)),
            },
            root_key: root_key.into(),
        }
    }

    fn workspace(s: &mut Store) {
        s.save_teams(
            &[crate::TeamCacheRow {
                id: "ws".into(),
                name: "My workspace".into(),
                role: rules::people::Role::Owner,
                is_personal: true,
                updated_at: T0,
                cloud: None,
            }],
            T0,
        )
        .unwrap();
    }

    /// A repository in the workspace `ws`, joined and answered.
    fn in_workspace(s: &mut Store) -> RepositoryRow {
        workspace(s);
        let r = repo(s);
        let seq = s.start_join(&r.id, "ws", &[], T0).unwrap();
        let answer = JoinAnswer {
            server_time: api::Time(T0.0),
            repository: api::RepositoryId::new("srv-app"),
            items: vec![],
            skipped: vec![],
        };
        s.join_answered(seq, &answer, T0).unwrap()
    }

    #[test]
    fn a_new_repository_waits_to_be_placed_and_is_placed_once() {
        let mut s = store();
        workspace(&mut s);
        let r = repo(&mut s);
        assert!(r.placing);
        assert_eq!(s.repositories_to_place(T0).unwrap().len(), 1);
        let here = s
            .place_repository(&r.id, NewRepositoryStep::StayHere, Some("ws"), None, T0)
            .unwrap();
        assert!(!here.placing);
        assert_eq!(here.home, Home::Machine);
        assert!(s.repositories_to_place(T0).unwrap().is_empty());
        // Placed already: a later step changes nothing.
        let again = s
            .place_repository(
                &r.id,
                NewRepositoryStep::JoinWorkspace,
                Some("ws"),
                None,
                T0,
            )
            .unwrap();
        assert_eq!(again.home, Home::Machine);
    }

    #[test]
    fn a_new_repository_joins_the_workspace_with_everything_in_the_same_write() {
        let mut s = store();
        workspace(&mut s);
        let r = repo(&mut s);
        let joined = s
            .place_repository(
                &r.id,
                NewRepositoryStep::JoinWorkspace,
                Some("ws"),
                None,
                T0,
            )
            .unwrap();
        assert_eq!(joined.home, Home::Joining);
        assert_eq!(joined.team_id.as_deref(), Some("ws"));
        assert!(!joined.placing);
        let rows = s.pending(&r.id, 10, T0).unwrap();
        let req: JoinRequest = serde_json::from_value(rows[0].body.clone()).unwrap();
        assert_eq!(req.history, Some(MoveHistory::All.into()));
    }

    #[test]
    fn a_team_that_has_it_is_kept_for_the_card_until_the_person_answers() {
        let mut s = store();
        let r = repo(&mut s);
        let asked = s
            .place_repository(
                &r.id,
                NewRepositoryStep::AskTeam,
                None,
                Some(&copy("acme", &r.root_key)),
                T0,
            )
            .unwrap();
        assert_eq!(asked.home, Home::Machine);
        assert_eq!(asked.team_copy.as_ref().unwrap().team.as_str(), "acme");
        assert_eq!(asked.team_copy_answer, None);
        let kept = s
            .answer_team_copy(
                &r.id,
                TeamCopyAnswer::Machine,
                None,
                MoveHistory::FromNow,
                T0,
            )
            .unwrap();
        assert_eq!(kept.home, Home::Machine);
        assert_eq!(kept.team_copy_answer, Some(TeamCopyAnswer::Machine));

        let mut s = store();
        let r = repo(&mut s);
        s.place_repository(
            &r.id,
            NewRepositoryStep::AskTeam,
            None,
            Some(&copy("acme", &r.root_key)),
            T0,
        )
        .unwrap();
        let joined = s
            .answer_team_copy(&r.id, TeamCopyAnswer::Team, None, MoveHistory::All, T0)
            .unwrap();
        assert_eq!(joined.home, Home::Joining);
        assert_eq!(joined.team_id.as_deref(), Some("acme"));
        assert_eq!(joined.team_copy_answer, Some(TeamCopyAnswer::Team));
    }

    #[test]
    fn an_accepted_move_rehomes_the_repository_and_its_project_once() {
        let mut s = store();
        let r = in_workspace(&mut s);
        s.conn()
            .execute_batch(&format!(
                "INSERT INTO projects (id, name, home, team_id, folder)
                   VALUES ('p1', 'app', 'team', 'ws', 'app');
                 INSERT INTO project_repositories (repository_id, project_id) VALUES ('{}', 'p1');",
                r.id
            ))
            .unwrap();
        let m = s
            .start_move(
                "m1",
                std::slice::from_ref(&r.id),
                "acme",
                MoveHistory::FromNow,
                &[],
                T0,
            )
            .unwrap();
        assert_eq!(m.from_team, "ws");
        assert_eq!(m.request().repositories[0].as_str(), "srv-app");
        assert_eq!(s.moving_to(&r.id, T0).unwrap().as_deref(), Some("acme"));
        assert!(s.move_pending(&r.id, T0).unwrap());
        // The same id answers the same; a second move of it waits for the first.
        assert_eq!(
            s.start_move(
                "m1",
                std::slice::from_ref(&r.id),
                "acme",
                MoveHistory::FromNow,
                &[],
                T0
            )
            .unwrap()
            .id,
            "m1"
        );
        let err = s
            .start_move(
                "m2",
                std::slice::from_ref(&r.id),
                "acme",
                MoveHistory::All,
                &[],
                T0,
            )
            .unwrap_err();
        assert_eq!(err.code(), Some(Code::WrongState));
        let answer = MoveAnswer {
            server_time: api::Time(T0.0),
            team: api::TeamId::new("acme"),
            repositories: vec![],
            projects: vec![api::project::ProjectRef {
                id: api::ProjectId::new("p1"),
                name: "app-2".into(),
            }],
        };
        let done = s.move_answered("m1", &answer, T0).unwrap();
        assert_eq!(done.upload, UploadState::Accepted);
        let moved = s.repository(&r.id, T0).unwrap();
        assert_eq!(moved.team_id.as_deref(), Some("acme"));
        assert_eq!(moved.home, Home::Team);
        let p = s.project("p1").unwrap();
        assert_eq!(
            (p.team_id.as_deref(), p.name.as_str()),
            (Some("acme"), "app-2")
        );
        // Twice: nothing changes, and the old team in the WHERE finds no row.
        let version = moved.version;
        s.move_answered("m1", &answer, T0).unwrap();
        assert_eq!(s.repository(&r.id, T0).unwrap().version, version);
        assert!(!s.rehome(&r.id, "ws", "other", T0).unwrap());
        assert_eq!(s.moving_to(&r.id, T0).unwrap(), None);
    }

    #[test]
    fn a_refused_move_keeps_the_answer_and_the_teams_copy() {
        let mut s = store();
        let r = in_workspace(&mut s);
        s.start_move(
            "m1",
            std::slice::from_ref(&r.id),
            "acme",
            MoveHistory::FromNow,
            &[],
            T0,
        )
        .unwrap();
        let mut body = ErrorBody::from_refusal(
            &Refusal::with_message(Code::WrongState, "Acme has this repository already."),
            None,
        );
        body.team_copy = Some(Box::new(copy("acme", &r.root_key)));
        let m = s.move_refused("m1", &body, T0).unwrap();
        assert_eq!(m.upload, UploadState::Refused);
        assert_eq!(
            s.move_refusal(&r.id, T0).unwrap().map(|b| b.error.message),
            Some(body.error.message.clone())
        );
        assert_eq!(m.answer.as_ref().unwrap().error.message, body.error.message);
        let after = s.repository(&r.id, T0).unwrap();
        assert_eq!(after.team_id.as_deref(), Some("ws"));
        assert_eq!(after.team_copy.unwrap().team.as_str(), "acme");
        // Working on the team's copy: it leaves the workspace here and joins the team.
        let joined = s
            .answer_team_copy(&r.id, TeamCopyAnswer::Team, None, MoveHistory::FromNow, T0)
            .unwrap();
        assert_eq!(joined.home, Home::Joining);
        assert_eq!(joined.team_id.as_deref(), Some("acme"));
    }

    #[test]
    fn a_move_seen_on_the_board_rehomes_and_settles_the_pending_move() {
        let mut s = store();
        let r = in_workspace(&mut s);
        s.start_move(
            "m1",
            std::slice::from_ref(&r.id),
            "acme",
            MoveHistory::FromNow,
            &[],
            T0,
        )
        .unwrap();
        // The old team in the WHERE: a wrong one moves nothing.
        assert!(!s.rehome(&r.id, "elsewhere", "acme", T0).unwrap());
        assert!(s.rehome(&r.id, "ws", "acme", T0).unwrap());
        assert_eq!(
            s.repository(&r.id, T0).unwrap().team_id.as_deref(),
            Some("acme")
        );
        assert_eq!(
            s.move_row("m1", T0).unwrap().unwrap().upload,
            UploadState::Accepted
        );
    }

    #[test]
    fn not_a_member_refuses_the_pending_move() {
        let mut s = store();
        let r = in_workspace(&mut s);
        s.start_move(
            "m1",
            std::slice::from_ref(&r.id),
            "acme",
            MoveHistory::FromNow,
            &[],
            T0,
        )
        .unwrap();
        let left = s.not_a_member(&r.id, T0).unwrap();
        assert_eq!(left.home, Home::Machine);
        let m = s.move_row("m1", T0).unwrap().unwrap();
        assert_eq!(m.upload, UploadState::Refused);
        assert_eq!(m.answer.unwrap().error.code.known(), Some(Code::NotMember));
    }

    #[test]
    fn a_person_leaving_waits_for_the_pending_move() {
        let mut s = store();
        let r = in_workspace(&mut s);
        s.start_move(
            "m1",
            std::slice::from_ref(&r.id),
            "acme",
            MoveHistory::FromNow,
            &[],
            T0,
        )
        .unwrap();
        let err = s.leave(&r.id, T0).unwrap_err();
        assert_eq!(err.code(), Some(Code::WrongState));
        assert_eq!(err.to_string(), "Wait for the move to finish.");
        let here = s.repository(&r.id, T0).unwrap();
        assert_eq!(
            (here.home, here.team_id.as_deref()),
            (Home::Team, Some("ws"))
        );
        assert_eq!(
            s.move_row("m1", T0).unwrap().unwrap().upload,
            UploadState::Pending
        );
        // Once the move is settled, the person may leave.
        let body = ErrorBody::from_refusal(&Refusal::new(Code::NotMember), None);
        s.move_refused("m1", &body, T0).unwrap();
        let left = s.leave(&r.id, T0).unwrap();
        assert_eq!((left.home, left.team_id), (Home::Machine, None));
        assert_eq!(s.leave(&r.id, T0).unwrap().home, Home::Machine);
    }

    #[test]
    fn a_join_carries_what_its_history_allows_and_keeps_which_sessions_it_left() {
        use crate::sessions::tests::event;
        for (team, history, carried) in [
            ("ws", MoveHistory::FromNow, true),
            ("acme", MoveHistory::FromNow, false),
            ("acme", MoveHistory::All, true),
        ] {
            let mut s = store();
            workspace(&mut s);
            let r = repo(&mut s);
            let open = s.add_local_item(&r.id, "Open work", T0).unwrap();
            let done = s.add_local_item(&r.id, "Done work", T0).unwrap();
            s.conn()
                .execute(
                    "UPDATE items SET tracker_state = 'closed' WHERE id = ?1",
                    [&done],
                )
                .unwrap();
            let session = s
                .apply_event(&event(HookEvent::Start, 1), T0)
                .unwrap()
                .session
                .unwrap();
            s.apply_event(&event(HookEvent::End, 2), T0).unwrap();
            let seq = s
                .start_join_with(&r.id, team, std::slice::from_ref(&open), history, T0)
                .unwrap();
            let rows = s.pending(&r.id, 10, T0).unwrap();
            let req: JoinRequest = serde_json::from_value(rows[0].body.clone()).unwrap();
            let done_sent = req.items.iter().any(|i| i.done);
            assert_eq!(done_sent, carried, "{team} {history}");
            assert_eq!(req.sessions.len(), usize::from(carried), "{team} {history}");
            assert_eq!(
                s.left_behind(&session.id, T0).unwrap(),
                !carried,
                "{team} {history}"
            );
            if carried {
                // The server skipped it: left behind all the same.
                let answer = JoinAnswer {
                    server_time: api::Time(T0.0),
                    repository: api::RepositoryId::new(&r.id),
                    items: vec![],
                    skipped: vec![api::SessionId::new(&session.id)],
                };
                s.join_answered(seq, &answer, T0).unwrap();
                assert!(s.left_behind(&session.id, T0).unwrap());
            }
        }
    }
}
