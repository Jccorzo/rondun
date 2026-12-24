//! What the core needs for a team repository (plan 01, "Joining a team without duplicates",
//! "Where the truth is" and 4.5): the join and its id mappings, leaving, the feed position and
//! the copy of the team's state.

use crate::outbox::{self, OutboxKind};
use crate::repositories::{self, COLUMNS, RepositoryRow};
use crate::{Result, Store, new_id};
use api::requests::{Board, JoinAnswer, JoinItem, JoinRequest, JoinSession};
use rules::item::TrackerState;
use rules::moves::{JOIN_MAX_SESSIONS, MoveHistory, join_carries, join_takes_session};
use rules::repository::{Home, HomeMove, JoinFrom, UploadState, confirm_join_refusal, home_step};
use rules::session::SessionState;
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};

/// Brings this machine's sessions of `repository` and the board to the same end: those the
/// board shows closed are closed here, and the server is told of those closed here that the
/// board still shows open.
fn agree_on_closed_sessions(
    tx: &Transaction<'_>,
    repository: &str,
    board: &Board,
    now: Millis,
) -> Result<()> {
    use rules::claim::{ClaimMove, ClaimState, claim_step};
    use rules::session::{
        SessionMove, SessionState, move_from_server, server_missed_close, session_step,
    };
    for view in &board.sessions {
        let Some(word) = view.word.known() else {
            continue;
        };
        let here: Option<String> = tx
            .query_row(
                "SELECT state FROM sessions WHERE id = ?1 AND repository_id = ?2",
                params![view.id.as_str(), repository],
                |r| r.get(0),
            )
            .optional()?;
        let Some(here) = here else { continue };
        let here: SessionState = crate::error::word(&here)?;
        if server_missed_close(here, word) {
            crate::sessions::queue_end(tx, view.id.as_str(), now)?;
            continue;
        }
        let Some(mv) = move_from_server(here, word) else {
            continue;
        };
        let next = session_step(Some(here), mv)?;
        let changed = tx.execute(
            "UPDATE sessions SET state = ?1, pause_reason = NULL, ended_at = ?2,
               pending_warning = NULL
             WHERE id = ?3 AND state = ?4",
            params![next.as_str(), now.0, view.id.as_str(), here.as_str()],
        )?;
        if changed != 1 {
            continue;
        }
        let claim_move = if mv == SessionMove::TakenOver {
            ClaimMove::TakeOver
        } else {
            ClaimMove::Release {
                by_its_session_or_person: true,
            }
        };
        let claim_next = claim_step(ClaimState::Held, claim_move)?;
        tx.execute(
            "UPDATE claims SET state = ?1, ended_at = ?2 WHERE session_id = ?3 AND state = 'held'",
            params![claim_next.as_str(), now.0, view.id.as_str()],
        )?;
    }
    Ok(())
}

/// The copy of a team repository's board, and how current it is.
#[derive(Clone, Debug, PartialEq)]
pub struct TeamCopy {
    pub board: Board,
    /// The number of the last feed event it includes.
    pub last_seq: i64,
    /// When the server answered, by its clock.
    pub as_of: Millis,
}

/// Moves the home inside a write, guarded by `WHERE home = <from>`.
pub(crate) fn move_home(tx: &Transaction<'_>, repo: &RepositoryRow, mv: HomeMove) -> Result<Home> {
    let to = home_step(repo.home, mv)?;
    let clear = to == Home::Machine;
    let n = tx.execute(
        "UPDATE repositories SET home = ?1, version = version + 1,
           team_id = CASE WHEN ?2 THEN NULL ELSE team_id END,
           team_repository_id = CASE WHEN ?2 THEN NULL ELSE team_repository_id END
         WHERE id = ?3 AND home = ?4",
        params![to.as_str(), clear, repo.id, repo.home.as_str()],
    )?;
    if n != 1 {
        return Err(Refusal::new(Code::Stale).into());
    }
    if to == Home::Team {
        crate::sending::settle_of(tx, &repo.id)?;
    }
    Ok(to)
}

/// Deletes the copies of other people's data; own records stay.
fn clear_copies(tx: &Transaction<'_>, repository: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM team_copies WHERE repository_id = ?1",
        [repository],
    )?;
    tx.execute(
        "DELETE FROM join_mappings WHERE repository_id = ?1",
        [repository],
    )?;
    crate::deliveries::clear(tx, repository)?;
    crate::sent::clear(tx, repository)?;
    crate::team_links::clear(tx, repository)
}

/// The repository goes back to this machine only, inside a write: a join under way is
/// cancelled, copies of other people's data are deleted, own records stay. Its project stays where
/// it is, and what is new in it asks first from now on ([`crate::sending::repository_left`]).
/// `another`: the team that it goes to in the same write.
pub(crate) fn leave_in(
    tx: &Transaction<'_>,
    repository: &str,
    another: Option<&str>,
) -> Result<RepositoryRow> {
    let mut repo = repositories::get(tx, repository)?;
    let left = repo.team_id.clone();
    loop {
        let mv = match repo.home {
            Home::Machine => {
                if let Some(team) = &left {
                    crate::sending::repository_left(tx, repository, team, another)?;
                }
                return Ok(repo);
            }
            Home::Joining => HomeMove::CancelJoin,
            Home::Team => HomeMove::Leave,
            Home::Leaving => {
                clear_copies(tx, repository)?;
                HomeMove::LeftCleared
            }
        };
        move_home(tx, &repo, mv)?;
        crate::project_links::comes_back(tx, repository)?;
        repo = repositories::get(tx, repository)?;
    }
}

/// Why a join of `repo` to `team` can't start, in the words of
/// `rules::repository::confirm_join_refusal`, from what this machine knows of the teams: the one
/// it is in may be the person's own workspace, where it moves instead.
fn join_refusal(tx: &Transaction<'_>, repo: &RepositoryRow, team: &str) -> Result<Refusal> {
    let own_workspace = match repo.team_id.as_deref() {
        Some(id) => tx
            .query_row("SELECT is_personal FROM teams WHERE id = ?1", [id], |r| {
                r.get::<_, i64>(0)
            })
            .optional()?
            .is_some_and(|p| p == 1),
        None => false,
    };
    let name: Option<String> = tx
        .query_row("SELECT name FROM teams WHERE id = ?1", [team], |r| r.get(0))
        .optional()?;
    let argument = rules::moves::team_argument(name.as_deref().unwrap_or(team), team);
    Ok(confirm_join_refusal(
        repo.home,
        JoinFrom::of(repo.team_id.as_deref(), own_workspace, team, &argument),
    ))
}

/// [`Store::start_join`], inside a write.
pub(crate) fn join_in(
    tx: &Transaction<'_>,
    repository: &str,
    team: &str,
    items: &[String],
    history: MoveHistory,
    now: Millis,
) -> Result<i64> {
    let repo = repositories::get(tx, repository)?;
    let Ok(to) = home_step(repo.home, HomeMove::ConfirmJoin) else {
        return Err(join_refusal(tx, &repo, team)?.into());
    };
    let n = tx.execute(
        "UPDATE repositories SET home = ?1, team_id = ?2, version = version + 1, placing = 0
         WHERE id = ?3 AND home = ?4",
        params![to.as_str(), team, repository, repo.home.as_str()],
    )?;
    if n != 1 {
        return Err(Refusal::new(Code::Stale).into());
    }
    let to_personal: bool = tx
        .query_row("SELECT is_personal FROM teams WHERE id = ?1", [team], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?
        .is_some_and(|p| p == 1);
    let carry = join_carries(to_personal, history);
    let mut chosen = Vec::new();
    for id in items {
        let item = crate::items::get(tx, id)?;
        if item.repository_id != repository {
            return Err(
                Refusal::with_message(Code::BadInput, "An item of another repository.").into(),
            );
        }
        chosen.push(JoinItem {
            local_id: api::ItemId::new(&item.id),
            number: item.number,
            title: item.title,
            done: false,
        });
    }
    if carry.done_items {
        let mut stmt = tx.prepare_cached(
            "SELECT id, number, title FROM items WHERE repository_id = ?1
               AND tracker_state <> ?2 AND intake <> ?3 ORDER BY created_at, id",
        )?;
        let done = stmt.query_map(
            params![
                repository,
                TrackerState::Open.as_str(),
                rules::item::Intake::Held.as_str()
            ],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )?;
        for row in done {
            let (id, number, title) = row?;
            if chosen.iter().any(|i| i.local_id.as_str() == id) {
                continue;
            }
            chosen.push(JoinItem {
                local_id: api::ItemId::new(&id),
                number,
                title,
                done: true,
            });
        }
    }
    let sessions = past_sessions(tx, repository, carry.past_sessions, now)?;
    let request = JoinRequest {
        machine: api::MachineId::new(crate::machine::id(tx)?),
        repository: api::RepositoryId::new(repository),
        root_key: repo.root_key.clone(),
        name: repo.name.clone(),
        items: chosen,
        history: Some(history.into()),
        sessions,
    };
    outbox::enqueue(
        tx,
        repository,
        OutboxKind::Join,
        &new_id(),
        repository,
        &serde_json::to_value(&request)?,
        true,
        now,
    )
}

/// The heads of a repository's past sessions a join carries, the newest first, and the record
/// of every closed session as carried or left behind. `carry`: the join's history allows past
/// sessions at all.
fn past_sessions(
    tx: &Transaction<'_>,
    repository: &str,
    carry: bool,
    now: Millis,
) -> Result<Vec<JoinSession>> {
    let mut stmt = tx.prepare_cached(
        "SELECT s.id, s.agent, s.external_id, s.generation, s.attended, s.state, s.started_at,
           s.last_event_at, s.last_event_seq, s.ended_at, s.title,
           (SELECT f.path FROM project_files f WHERE f.plan_of_session = s.id
             ORDER BY f.changed_at DESC LIMIT 1)
         FROM sessions s WHERE s.repository_id = ?1 AND s.ended_at IS NOT NULL
         ORDER BY s.last_event_at DESC, s.id",
    )?;
    let rows = stmt.query_map([repository], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i32>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, i64>(9)?,
            r.get::<_, Option<String>>(10)?,
            r.get::<_, Option<String>>(11)?,
        ))
    })?;
    let mut out = Vec::new();
    let mut record = Vec::new();
    for row in rows {
        let (
            id,
            agent,
            external_id,
            generation,
            attended,
            state,
            started,
            last,
            seq,
            ended,
            title,
            plan,
        ) = row?;
        let agent: rules::session::Agent = crate::error::word(&agent)?;
        let state: SessionState = crate::error::word(&state)?;
        let takes =
            carry && out.len() < JOIN_MAX_SESSIONS && join_takes_session(state, Millis(last), now);
        record.push((id.clone(), takes));
        if takes {
            out.push(JoinSession {
                id: api::SessionId::new(&id),
                agent: agent.into(),
                external_id,
                generation,
                attended: attended == 1,
                state: state.into(),
                started_at: Millis(started).into(),
                last_event_at: Millis(last).into(),
                last_event_seq: seq,
                ended_at: Millis(ended).into(),
                title,
                plan_path: plan,
            });
        }
    }
    for (id, carried) in record {
        tx.execute(
            "INSERT INTO join_sessions (session_id, repository_id, carried) VALUES (?1, ?2, ?3)
             ON CONFLICT (session_id) DO UPDATE SET repository_id = excluded.repository_id,
               carried = excluded.carried",
            params![id, repository, i64::from(carried)],
        )?;
    }
    Ok(out)
}

impl Store {
    /// Every repository whose home is not `machine`: those the core talks to the server for.
    pub fn team_repositories(&mut self, now: Millis) -> Result<Vec<RepositoryRow>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare(&format!(
                "SELECT {COLUMNS} FROM repositories WHERE home <> 'machine' ORDER BY name, id"
            ))?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(repositories::from_row(r)?);
            }
            Ok(out)
        })
    }

    /// The person confirmed the list: `machine → joining`, and one `join` row with the chosen
    /// items, in one write. Returns the row's number.
    ///
    /// What the join carries besides the chosen open items is `rules::moves::join_carries` of
    /// the place and `history`: into the person's own workspace (the cached team is
    /// `is_personal`), everything; into a team, the past only with `MoveHistory::All`. The past
    /// is the done items (closed or gone) and the heads of the past sessions
    /// (`rules::moves::join_takes_session`, the newest first, at most `JOIN_MAX_SESSIONS`).
    /// Every closed session of the repository is recorded in `join_sessions` with whether the
    /// join carried it: a checkpoint of one left behind is never sent ([`Store::left_behind`]).
    pub fn start_join_with(
        &mut self,
        repository: &str,
        team: &str,
        items: &[String],
        history: MoveHistory,
        now: Millis,
    ) -> Result<i64> {
        self.write(now, |tx| join_in(tx, repository, team, items, history, now))
    }

    /// [`Store::start_join_with`] "only from now on" (`MoveHistory::FromNow`), the default.
    pub fn start_join(
        &mut self,
        repository: &str,
        team: &str,
        items: &[String],
        now: Millis,
    ) -> Result<i64> {
        self.start_join_with(repository, team, items, MoveHistory::FromNow, now)
    }

    /// A join row was answered: records each `local id → shared id` and the server's repository
    /// id, and settles the row, in one write. Then, if no join row of the repository is still
    /// pending, `joining → team` (`WHERE home = 'joining'`). A local id that already maps to
    /// another shared id is `id_reused`. Repeating it changes nothing.
    pub fn join_answered(
        &mut self,
        seq: i64,
        answer: &JoinAnswer,
        now: Millis,
    ) -> Result<RepositoryRow> {
        self.write(now, |tx| {
            let repository: String = tx
                .query_row("SELECT repository_id FROM outbox WHERE seq = ?1 AND kind = 'join'", [seq], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or_else(|| Refusal::with_message(Code::NotFound, "No such join row."))?;
            for m in &answer.items {
                tx.execute(
                    "INSERT INTO join_mappings (repository_id, local_id, shared_id) VALUES (?1, ?2, ?3)
                     ON CONFLICT (repository_id, local_id) DO NOTHING",
                    params![repository, m.local_id.as_str(), m.id.as_str()],
                )?;
                let stored: String = tx.query_row(
                    "SELECT shared_id FROM join_mappings WHERE repository_id = ?1 AND local_id = ?2",
                    params![repository, m.local_id.as_str()],
                    |r| r.get(0),
                )?;
                if stored != m.id.as_str() {
                    return Err(Refusal::new(Code::IdReused).into());
                }
            }
            tx.execute(
                "UPDATE repositories SET team_repository_id = ?1 WHERE id = ?2 AND home <> 'machine'",
                params![answer.repository.as_str(), repository],
            )?;
            // The server did not take these sessions: their checkpoints are never sent.
            for session in &answer.skipped {
                tx.execute(
                    "UPDATE join_sessions SET carried = 0 WHERE session_id = ?1 AND repository_id = ?2",
                    params![session.as_str(), repository],
                )?;
            }
            outbox::settle(tx, seq, UploadState::Accepted, None)?;
            let repo = repositories::get(tx, &repository)?;
            if repo.home == Home::Joining {
                let pending: u32 = tx.query_row(
                    "SELECT count(*) FROM outbox WHERE repository_id = ?1 AND from_join = 1 AND upload = 'pending'",
                    [&repository],
                    |r| r.get(0),
                )?;
                if pending == 0 {
                    move_home(tx, &repo, HomeMove::JoinAnswered { pending_from_join: 0 })?;
                }
            }
            repositories::get(tx, &repository)
        })
    }

    /// The server said "not a member": `team → leaving`, copies of other people's data are
    /// deleted, then `leaving → machine`, in one write. A join under way is cancelled. Own
    /// records stay. Repeating it changes nothing.
    ///
    /// A move of it that waits is settled as refused with "not a member": the answer is not the
    /// person's choice, so it applies whatever is pending (`rules::repository::may_leave`).
    pub fn not_a_member(&mut self, repository: &str, now: Millis) -> Result<RepositoryRow> {
        self.write(now, |tx| {
            let body = api::ErrorBody::from_refusal(&Refusal::new(Code::NotMember), None);
            crate::moves::refuse_moves_of(tx, repository, &body, now)?;
            leave_in(tx, repository, None)
        })
    }

    /// A person makes the repository local only (`local_repository_leave`, `rondun leave`):
    /// refused while a move of it waits for the server, in the words of
    /// `rules::repository::may_leave`, checked in the same write that leaves. Otherwise as
    /// [`Store::not_a_member`]: a join under way is cancelled, copies of other people's data are
    /// deleted, own records stay. A repository on this machine only is left as it is.
    pub fn leave(&mut self, repository: &str, now: Millis) -> Result<RepositoryRow> {
        self.write(now, |tx| {
            let pending = crate::moves::pending_move_of(tx, repository)?.is_some();
            rules::repository::may_leave(pending)?;
            leave_in(tx, repository, None)
        })
    }

    /// Why the team refused the repository's last join, as the answer's JSON, while the
    /// repository is on this machine only again: the newest join row's answer when it was
    /// refused. A new join (a newer join row) ends it.
    pub fn join_refusal(&mut self, repository: &str, now: Millis) -> Result<Option<String>> {
        self.read(now, |tx| {
            let repo = repositories::get(tx, repository)?;
            if repo.home != Home::Machine {
                return Ok(None);
            }
            let last: Option<(String, Option<String>)> = tx
                .query_row(
                    "SELECT upload, answer FROM outbox WHERE repository_id = ?1 AND kind = 'join'
                     ORDER BY seq DESC LIMIT 1",
                    [repository],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            Ok(match last {
                Some((upload, answer)) if upload == UploadState::Refused.as_str() => answer,
                _ => None,
            })
        })
    }

    /// The number of the last feed event read for a repository (0: none yet).
    pub fn feed_position(&mut self, repository: &str, now: Millis) -> Result<i64> {
        self.read(now, |tx| {
            Ok(tx
                .query_row(
                    "SELECT last_seq FROM team_copies WHERE repository_id = ?1",
                    [repository],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0))
        })
    }

    /// Saves the team's board as this machine's copy. Compare and set: a copy with a lower
    /// `last_seq` than the stored one is not saved. Whether it was saved.
    ///
    /// In the same write, this machine's sessions that the board shows closed (taken over on
    /// another machine, ended or revoked there) are closed here too
    /// (`rules::session::move_from_server`), with their claims, so their next event and edit are
    /// refused. Nothing is queued for them: the server already decided. The other way round, a
    /// session closed here that the board still shows open has its end queued, once
    /// (`rules::session::server_missed_close`). What the board says about links between sessions
    /// is taken in the same write too.
    pub fn save_copy(
        &mut self,
        repository: &str,
        board: &Board,
        last_seq: i64,
        as_of: Millis,
        now: Millis,
    ) -> Result<bool> {
        self.write(now, |tx| {
            let n = tx.execute(
                "INSERT INTO team_copies (repository_id, last_seq, as_of, board) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (repository_id) DO UPDATE SET
                   last_seq = excluded.last_seq, as_of = excluded.as_of, board = excluded.board
                 WHERE excluded.last_seq >= team_copies.last_seq",
                params![repository, last_seq, as_of.0, serde_json::to_string(board)?],
            )?;
            if n == 1 {
                agree_on_closed_sessions(tx, repository, board, now)?;
                // First the links: what waits for a session that is over goes where they lead now.
                crate::team_links::take_from_board(tx, repository, board)?;
                crate::deliveries::hand_on(tx, repository, board, last_seq, true, now)?;
            }
            Ok(n == 1)
        })
    }

    /// The copy of the team's board, if the core saved one.
    pub fn team_copy(&mut self, repository: &str, now: Millis) -> Result<Option<TeamCopy>> {
        self.read(now, |tx| {
            let row: Option<(i64, i64, String)> = tx
                .query_row(
                    "SELECT last_seq, as_of, board FROM team_copies WHERE repository_id = ?1",
                    [repository],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            row.map(|(last_seq, as_of, board)| {
                Ok(TeamCopy {
                    board: serde_json::from_str(&board)?,
                    last_seq,
                    as_of: Millis(as_of),
                })
            })
            .transpose()
        })
    }

    /// The local item for `reference` (`42`, `#42` or an id) of a repository, made or refreshed
    /// from the copy of the team's board when the copy has it: so a machine that never saw #42
    /// can claim it or continue it. The server's id mapping is the one key: the item mapped to
    /// the board item's id is used (its title refreshed); else an unmapped local item with the
    /// same number is mapped to it; else a new local row is made with the server's id and
    /// mapped to itself. Repeating it changes nothing. For a repository whose home is this
    /// machine, or an item the copy doesn't have, it is the local item by that reference.
    pub fn team_item(
        &mut self,
        repository: &str,
        reference: &str,
        now: Millis,
    ) -> Result<crate::ItemRow> {
        self.write(now, |tx| {
            let repo = repositories::get(tx, repository)?;
            if repo.home == Home::Machine {
                return crate::items::find(tx, repository, reference);
            }
            let board: Option<String> = tx
                .query_row(
                    "SELECT board FROM team_copies WHERE repository_id = ?1",
                    [repository],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(board) = board else {
                return crate::items::find(tx, repository, reference);
            };
            let board: Board = serde_json::from_str(&board)?;
            let number = reference.trim_start_matches('#').parse::<i64>().ok();
            let mapped: Option<String> = tx
                .query_row(
                    "SELECT shared_id FROM join_mappings WHERE repository_id = ?1 AND local_id = ?2",
                    params![repository, reference],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(view) = board.items.iter().find(|i| match number {
                Some(n) => i.number == Some(n),
                None => {
                    i.id.as_str() == reference || mapped.as_deref() == Some(i.id.as_str())
                }
            }) else {
                return crate::items::find(tx, repository, reference);
            };
            let shared = view.id.as_str();
            rules::item::check_title(&view.title)?;
            let local: Option<String> = tx
                .query_row(
                    "SELECT local_id FROM join_mappings WHERE repository_id = ?1 AND shared_id = ?2
                     ORDER BY local_id LIMIT 1",
                    params![repository, shared],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(local) = local {
                tx.execute(
                    "UPDATE items SET title = ?1 WHERE id = ?2 AND title <> ?1",
                    params![view.title, local],
                )?;
                return crate::items::get(tx, &local);
            }
            // The same issue, known here before the join mapped it.
            let same_number: Option<String> = match view.number {
                Some(n) => tx
                    .query_row(
                        "SELECT id FROM items WHERE repository_id = ?1 AND number = ?2",
                        params![repository, n],
                        |r| r.get(0),
                    )
                    .optional()?,
                None => None,
            };
            let local = match same_number {
                Some(id) => id,
                None => {
                    let github = view.number.is_some();
                    tx.execute(
                        "INSERT INTO items (id, repository_id, source, number, title,
                           tracker_updated_at, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                         ON CONFLICT (id) DO NOTHING",
                        params![
                            shared,
                            repository,
                            if github {
                                rules::item::Source::Github.as_str()
                            } else {
                                rules::item::Source::Local.as_str()
                            },
                            view.number,
                            view.title,
                            // Any report from the tracker is newer than this.
                            github.then_some(0_i64),
                            now.0
                        ],
                    )?;
                    shared.to_owned()
                }
            };
            tx.execute(
                "INSERT INTO join_mappings (repository_id, local_id, shared_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT (repository_id, local_id) DO NOTHING",
                params![repository, local, shared],
            )?;
            let stored: String = tx.query_row(
                "SELECT shared_id FROM join_mappings WHERE repository_id = ?1 AND local_id = ?2",
                params![repository, local],
                |r| r.get(0),
            )?;
            if stored != shared {
                return Err(Refusal::new(Code::IdReused).into());
            }
            crate::items::get(tx, &local)
        })
    }

    /// The shared id of a local record, once the join was answered.
    pub fn shared_id(
        &mut self,
        repository: &str,
        local_id: &str,
        now: Millis,
    ) -> Result<Option<String>> {
        self.read(now, |tx| {
            Ok(tx
                .query_row(
                    "SELECT shared_id FROM join_mappings WHERE repository_id = ?1 AND local_id = ?2",
                    params![repository, local_id],
                    |r| r.get(0),
                )
                .optional()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    use api::requests::JoinMapping;
    use rules::claim::{ClaimStatus, EditVerdict, PathMode};

    fn board(repo: &RepositoryRow, n: i64) -> Board {
        Board {
            server_time: api::Time(n),
            repository: api::views::RepositoryRef {
                id: api::RepositoryId::new(&repo.id),
                name: repo.name.clone(),
                home: Home::Team.into(),
                team: None,
            },
            items: vec![],
            sessions: vec![],
            questions: vec![],
            notices: vec![],
            notes: vec![],
            counts: Default::default(),
            as_of: None,
            links: None,
        }
    }

    #[test]
    fn a_join_maps_ids_moves_home_and_a_repeat_changes_nothing() {
        let mut s = store();
        let r = repo(&mut s);
        let item = s.add_issue(&r.id, 42, "Login", T0).unwrap();
        let seq = s
            .start_join(&r.id, "team-1", std::slice::from_ref(&item), T0)
            .unwrap();
        let rows = s.pending(&r.id, 10, T0).unwrap();
        assert_eq!(rows[0].kind, OutboxKind::Join);
        let req: JoinRequest = serde_json::from_value(rows[0].body.clone()).unwrap();
        assert_eq!(req.items[0].number, Some(42));
        assert_eq!(s.team_repositories(T0).unwrap()[0].home, Home::Joining);
        let answer = JoinAnswer {
            server_time: api::Time(T0.0),
            repository: api::RepositoryId::new("server-repo"),
            items: vec![JoinMapping {
                local_id: api::ItemId::new(&item),
                id: api::ItemId::new("shared-42"),
            }],
            skipped: Vec::new(),
        };
        let after = s.join_answered(seq, &answer, T0).unwrap();
        assert_eq!(after.home, Home::Team);
        assert_eq!(after.team_repository_id.as_deref(), Some("server-repo"));
        assert_eq!(s.join_answered(seq, &answer, T0).unwrap().home, Home::Team);
        assert_eq!(
            s.shared_id(&r.id, &item, T0).unwrap().as_deref(),
            Some("shared-42")
        );
        // A later claim's body names the shared id.
        let sess = s
            .apply_event(
                &crate::sessions::tests::event(rules::session::HookEvent::Start, 1),
                T0,
            )
            .unwrap()
            .session
            .unwrap();
        s.claim(&item, &sess.id, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        let rows = s.pending(&r.id, 10, T0).unwrap();
        let claim = rows.iter().find(|r| r.kind == OutboxKind::Request).unwrap();
        assert_eq!(claim.body["route"], "claim");
        assert_eq!(claim.body["body"]["item"], "shared-42");
        // A different answer for the same id is a bug in someone.
        let mut wrong = answer.clone();
        wrong.items[0].id = api::ItemId::new("other");
        assert_eq!(
            s.join_answered(seq, &wrong, T0).unwrap_err().code(),
            Some(Code::IdReused)
        );
    }

    /// A join of a repository that is in a team already is refused in words that say where it
    /// is and what to do, never in the bare label of `wrong_state`.
    #[test]
    fn a_join_of_a_team_repository_says_why_it_is_refused() {
        let mut s = store();
        let r = team_repo(&mut s);
        let e = s
            .start_join_with(&r.id, "other", &[], MoveHistory::FromNow, T0)
            .unwrap_err();
        assert_eq!(e.code(), Some(Code::WrongState));
        assert_ne!(e.to_string(), Code::WrongState.label());
        assert_eq!(
            e.to_string(),
            "This repository is in another team. Make it local only first, then share it with \
             this team."
        );
        let e = s
            .start_join_with(&r.id, "t", &[], MoveHistory::FromNow, T0)
            .unwrap_err();
        assert_eq!(e.to_string(), "This repository is in that team already.");
        // In the person's own workspace it moves instead, and the words give the command.
        let team = |id: &str, name: &str, is_personal| crate::TeamCacheRow {
            id: id.into(),
            name: name.into(),
            role: rules::people::Role::Owner,
            is_personal,
            updated_at: T0,
            cloud: None,
        };
        s.save_teams(
            &[team("t", "Ana", true), team("other", "Acme Inc", false)],
            T0,
        )
        .unwrap();
        let e = s
            .start_join_with(&r.id, "other", &[], MoveHistory::FromNow, T0)
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            "This repository is in your own workspace. Move it to the team instead: rondun move \
             \"Acme Inc\""
        );
        assert_eq!(e.code(), Some(Code::WrongState));
    }

    #[test]
    fn not_a_member_leaves_and_keeps_own_records() {
        let mut s = store();
        let r = repo(&mut s);
        let item = s.add_issue(&r.id, 42, "Login", T0).unwrap();
        s.move_home(&r.id, HomeMove::ConfirmJoin, Some(("t", "tr")), T0)
            .unwrap();
        s.move_home(
            &r.id,
            HomeMove::JoinAnswered {
                pending_from_join: 0,
            },
            None,
            T0,
        )
        .unwrap();
        s.save_copy(&r.id, &board(&r, 1), 5, T0, T0).unwrap();
        let after = s.not_a_member(&r.id, T0).unwrap();
        assert_eq!(after.home, Home::Machine);
        assert_eq!(after.team_id, None);
        assert_eq!(s.team_copy(&r.id, T0).unwrap(), None);
        assert!(s.item(&item, T0).is_ok());
        assert_eq!(s.not_a_member(&r.id, T0).unwrap().home, Home::Machine);
    }

    fn team_repo(s: &mut Store) -> RepositoryRow {
        let r = repo(s);
        s.move_home(&r.id, HomeMove::ConfirmJoin, Some(("t", "tr")), T0)
            .unwrap();
        s.move_home(
            &r.id,
            HomeMove::JoinAnswered {
                pending_from_join: 0,
            },
            None,
            T0,
        )
        .unwrap();
        r
    }

    fn item_view(id: &str, number: Option<i64>, title: &str) -> api::views::ItemView {
        api::views::ItemView {
            id: api::ItemId::new(id),
            source: if number.is_some() {
                rules::item::Source::Github.into()
            } else {
                rules::item::Source::Local.into()
            },
            number,
            title: title.into(),
            status: rules::item::ItemStatus::Ready.into(),
            holder: None,
            saved_work_at: None,
            version: 1,
            share: rules::repository::ShareStatus::Shared.into(),
            actions: vec![],
        }
    }

    fn count_items(s: &Store) -> i64 {
        s.conn()
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
            .unwrap()
    }

    /// The team names the repository `tr`; this machine made its own id for it. The app asks
    /// for the board by this machine's id and looks the answer up among the repositories it
    /// knows here, so the board must not come back under the team's id.
    #[test]
    fn the_board_from_the_teams_copy_names_the_repository_by_this_machines_id() {
        let mut s = store();
        let r = team_repo(&mut s);
        assert_ne!(r.id, "tr");
        let mut b = board(&r, 1);
        b.repository.id = api::RepositoryId::new("tr");
        s.save_copy(&r.id, &b, 3, T0, T0).unwrap();
        let read = s.board(&r.id, rules::actions::Surface::App, T0).unwrap();
        assert_eq!(read.repository.id.as_str(), r.id);
        assert!(read.as_of.is_some(), "the copy, not this machine's records");
        // The copy itself keeps what the team sent.
        let copy = s.team_copy(&r.id, T0).unwrap().unwrap();
        assert_eq!(copy.board.repository.id.as_str(), "tr");
    }

    /// Machine B never saw #42: it is only in the team's copy. `claim 42` and `continue 42`
    /// found nothing on this machine before.
    #[test]
    fn an_item_known_only_from_the_team_is_made_here_once() {
        let mut s = store();
        let r = team_repo(&mut s);
        let mut b = board(&r, 1);
        b.items = vec![item_view("shared-42", Some(42), "Fix the login page")];
        s.save_copy(&r.id, &b, 3, T0, T0).unwrap();
        assert_eq!(
            s.item_by_ref(&r.id, "42", T0).unwrap_err().code(),
            Some(Code::NotFound)
        );
        let item = s.team_item(&r.id, "42", T0).unwrap();
        assert_eq!(item.number, Some(42));
        assert_eq!(item.title, "Fix the login page");
        assert_eq!(
            s.shared_id(&r.id, &item.id, T0).unwrap().as_deref(),
            Some("shared-42")
        );
        // Again, by number, by `#`, or by the server's id: the same row.
        for reference in ["42", "#42", "shared-42", item.id.as_str()] {
            assert_eq!(s.team_item(&r.id, reference, T0).unwrap().id, item.id);
        }
        assert_eq!(count_items(&s), 1);
        // A newer copy renames it: the row is refreshed, not doubled.
        b.items[0].title = "Fix the login page on mobile".into();
        s.save_copy(&r.id, &b, 4, T0, T0).unwrap();
        let again = s.team_item(&r.id, "42", T0).unwrap();
        assert_eq!(again.id, item.id);
        assert_eq!(again.title, "Fix the login page on mobile");
        // Claiming it sends the server's id.
        let sess = s
            .apply_event(
                &crate::sessions::tests::event(rules::session::HookEvent::Start, 1),
                T0,
            )
            .unwrap()
            .session
            .unwrap();
        s.claim(&item.id, &sess.id, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        let rows = s.pending(&r.id, 10, T0).unwrap();
        let claim = rows.iter().find(|r| r.body["route"] == "claim").unwrap();
        assert_eq!(claim.body["body"]["item"], "shared-42");
    }

    /// #42 was known here before, but the join didn't share it: the copy's #42 is mapped to it.
    #[test]
    fn an_unmapped_local_issue_is_mapped_not_doubled() {
        let mut s = store();
        let r = team_repo(&mut s);
        let mine = s.add_issue(&r.id, 42, "Login", T0).unwrap();
        let mut b = board(&r, 1);
        b.items = vec![
            item_view("shared-42", Some(42), "Login"),
            item_view("shared-note", None, "Tidy the docs"),
        ];
        s.save_copy(&r.id, &b, 3, T0, T0).unwrap();
        assert_eq!(s.team_item(&r.id, "#42", T0).unwrap().id, mine);
        assert_eq!(
            s.shared_id(&r.id, &mine, T0).unwrap().as_deref(),
            Some("shared-42")
        );
        // Work without a ticket, by the server's id.
        let note = s.team_item(&r.id, "shared-note", T0).unwrap();
        assert_eq!(note.number, None);
        assert_eq!(count_items(&s), 2);
        // Not in the copy, not here: not found.
        assert_eq!(
            s.team_item(&r.id, "43", T0).unwrap_err().code(),
            Some(Code::NotFound)
        );
    }

    /// Ana's session on another machine, as the team's copy shows it: it holds #42 with
    /// `paths` until `lease_until`, and edited `touched`.
    fn anas_session(
        r: &RepositoryRow,
        paths: &[(&str, PathMode)],
        lease_until: Millis,
        touched: &[(&str, Millis)],
    ) -> Board {
        let mut b = board(r, 1);
        let ana_id = "a7a00000-0000-4000-8000-0000000000aa";
        let mut item = item_view("shared-42", Some(42), "Fix the login page");
        item.holder = Some(api::views::HolderView {
            session: api::SessionId::new(ana_id),
            handle: api::SessionHandle::new(rules::session::handle(ana_id)),
            agent: rules::session::Agent::ClaudeCode.into(),
            person: Some(api::PersonRef {
                id: api::UserId::new("u-ana"),
                name: "Ana".into(),
            }),
            claim: ClaimStatus::Live.into(),
            lease_until: lease_until.into(),
            paths: paths
                .iter()
                .map(|(p, m)| api::views::PathView {
                    path: (*p).into(),
                    mode: (*m).into(),
                })
                .collect(),
        });
        b.items = vec![item];
        let mut session = api::examples::session(rules::session::SessionWord::Working);
        session.id = api::SessionId::new(ana_id);
        session.handle = api::SessionHandle::new(rules::session::handle(ana_id));
        session.item = Some(api::ItemId::new("shared-42"));
        session.touched = touched
            .iter()
            .map(|(p, at)| api::views::TouchView {
                path: (*p).into(),
                at: (*at).into(),
            })
            .collect();
        b.sessions = vec![session];
        b
    }

    fn before_edit(s: &mut Store, path: &str, seq: i64, now: Millis) -> (EditVerdict, String) {
        let mut e = crate::sessions::tests::event(rules::session::HookEvent::BeforeEdit, seq);
        e.paths = vec![path.into()];
        e.at = now.0;
        let a = s.apply_event(&e, now).unwrap();
        (a.verdict.unwrap(), a.context.unwrap_or_default())
    }

    /// Ben's agent is about to edit a file Ana's session edited on her machine: he is warned,
    /// and told who and how old the team's copy is. Before, the check read only this machine's
    /// tables, so nothing was said (e2e: the second editor is warned and told who).
    #[test]
    fn the_second_editor_is_warned_about_a_teammates_edit() {
        let mut s = store();
        let r = team_repo(&mut s);
        s.apply_event(
            &crate::sessions::tests::event(rules::session::HookEvent::Start, 1),
            T0,
        )
        .unwrap();
        let b = anas_session(&r, &[], T0 + Millis::minutes(30), &[("notes.txt", T0)]);
        s.save_copy(&r.id, &b, 3, T0, T0).unwrap();
        let later = T0 + Millis::minutes(2);
        let (verdict, said) = before_edit(&mut s, "notes.txt", 2, later);
        assert_eq!(verdict, EditVerdict::Warn, "{said}");
        assert!(said.contains("Ana's Claude Code (s_a7a000)"), "{said}");
        assert!(said.contains("edited it 2 min ago"), "{said}");
        assert!(said.contains("the team's copy is from 2 min ago"), "{said}");
        // Another file: nothing.
        let (verdict, _) = before_edit(&mut s, "README.md", 3, later);
        assert_eq!(verdict, EditVerdict::Allow);
    }

    /// Ana's claim holds `src/login/` exclusively: in a repository that blocks, Ben's edit is
    /// refused; once her lease ran out, as the copy itself says, it is allowed, however old
    /// the copy is.
    #[test]
    fn a_teammates_claimed_paths_count_until_the_lease_runs_out() {
        let mut s = store();
        let r = team_repo(&mut s);
        s.conn()
            .execute(
                "UPDATE repositories SET overlap = 'block' WHERE id = ?1",
                [&r.id],
            )
            .unwrap();
        s.apply_event(
            &crate::sessions::tests::event(rules::session::HookEvent::Start, 1),
            T0,
        )
        .unwrap();
        let lease = T0 + Millis::minutes(10);
        let b = anas_session(&r, &[("src/login/", PathMode::Exclusive)], lease, &[]);
        s.save_copy(&r.id, &b, 3, T0, T0).unwrap();
        let (verdict, said) = before_edit(&mut s, "src/login/form.rs", 2, T0 + Millis::minutes(1));
        assert_eq!(verdict, EditVerdict::Refuse, "{said}");
        assert!(said.contains("Ana's Claude Code"), "{said}");
        assert!(said.contains("holds it (exclusive)"), "{said}");
        assert!(said.contains("working on \"Fix the login page\""), "{said}");
        let (verdict, said) = before_edit(&mut s, "src/login/form.rs", 3, lease + Millis(1));
        assert_eq!(verdict, EditVerdict::Allow, "{said}");
    }

    /// This machine's own session, as the team's copy shows it, isn't a teammate: the local
    /// tables answer for it.
    #[test]
    fn a_session_of_this_machine_in_the_copy_is_not_a_teammate() {
        let mut s = store();
        let r = team_repo(&mut s);
        let mine = s
            .apply_event(
                &crate::sessions::tests::event(rules::session::HookEvent::Start, 1),
                T0,
            )
            .unwrap()
            .session
            .unwrap();
        let mut b = anas_session(&r, &[], T0 + Millis::minutes(30), &[("notes.txt", T0)]);
        b.sessions[0].id = api::SessionId::new(&mine.id);
        s.save_copy(&r.id, &b, 3, T0, T0).unwrap();
        let (verdict, said) = before_edit(&mut s, "notes.txt", 2, T0);
        assert_eq!(verdict, EditVerdict::Allow, "{said}");
    }

    #[test]
    fn an_older_copy_is_not_saved() {
        let mut s = store();
        let r = repo(&mut s);
        assert_eq!(s.feed_position(&r.id, T0).unwrap(), 0);
        assert!(s.save_copy(&r.id, &board(&r, 1), 7, T0, T0).unwrap());
        assert!(!s.save_copy(&r.id, &board(&r, 2), 6, T0, T0).unwrap());
        assert!(
            s.save_copy(&r.id, &board(&r, 3), 7, T0 + Millis::SECOND, T0)
                .unwrap()
        );
        let copy = s.team_copy(&r.id, T0).unwrap().unwrap();
        assert_eq!(copy.last_seq, 7);
        assert_eq!(copy.board.server_time, api::Time(3));
        assert_eq!(s.feed_position(&r.id, T0).unwrap(), 7);
    }

    #[test]
    fn a_session_the_board_shows_taken_over_is_closed_here_and_its_edits_refused() {
        use rules::session::{HookEvent, SessionState, SessionWord};
        let mut s = store();
        let r = repo(&mut s);
        let item = s.add_issue(&r.id, 42, "Login", T0).unwrap();
        let seq = s
            .start_join(&r.id, "team-1", std::slice::from_ref(&item), T0)
            .unwrap();
        let answer = JoinAnswer {
            server_time: api::Time(T0.0),
            repository: api::RepositoryId::new("server-repo"),
            items: vec![JoinMapping {
                local_id: api::ItemId::new(&item),
                id: api::ItemId::new("shared-42"),
            }],
            skipped: Vec::new(),
        };
        s.join_answered(seq, &answer, T0).unwrap();
        let sess = s
            .apply_event(&crate::sessions::tests::event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        s.claim(&item, &sess.id, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        let view = |word: SessionWord| api::views::SessionView {
            id: api::SessionId::new(&sess.id),
            handle: api::SessionHandle::new(&sess.handle),
            agent: rules::session::Agent::ClaudeCode.into(),
            person: None,
            machine: api::MachineRef {
                id: api::MachineId::new("m-1"),
                name: "laptop".into(),
            },
            word: word.into(),
            pause_reason: None,
            item: None,
            title: None,
            last_event_at: api::Time(T0.0),
            ended_at: None,
            share: rules::repository::ShareStatus::Shared.into(),
            touched: vec![],
            actions: vec![],
            limit_resets_at: None,
            plan: None,
            worked_at: None,
        };
        // Still working on the server: nothing changes here.
        let mut b = board(&r, 1);
        b.sessions = vec![view(SessionWord::Working)];
        assert!(s.save_copy(&r.id, &b, 1, T0, T0).unwrap());
        assert_eq!(
            s.session(&sess.id, T0).unwrap().state,
            SessionState::Working
        );
        // Taken over on another machine.
        b.sessions = vec![view(SessionWord::TakenOver)];
        assert!(s.save_copy(&r.id, &b, 2, T0, T0).unwrap());
        assert_eq!(
            s.session(&sess.id, T0).unwrap().state,
            SessionState::TakenOver
        );
        assert!(s.held_claim(&sess.id, T0).unwrap().is_none());
        // Its late edit is refused here, before anything is sent.
        let mut edit = crate::sessions::tests::event(HookEvent::BeforeEdit, 2);
        edit.paths = vec!["src/login.rs".into()];
        let answer = s.apply_event(&edit, T0).unwrap();
        assert_eq!(answer.outcome, crate::EventOutcome::Refused);
        assert_eq!(answer.verdict, Some(rules::claim::EditVerdict::Refuse));
        // An older copy changes nothing, and closing twice is a no-op.
        assert!(!s.save_copy(&r.id, &b, 1, T0, T0).unwrap());
        assert!(s.save_copy(&r.id, &b, 3, T0, T0).unwrap());
        // The board still shows it open, and the server was never told: it is told once.
        let ends = |s: &mut Store| {
            s.pending(&r.id, 200, T0)
                .unwrap()
                .iter()
                .filter(|o| o.body["event"] == "end" && o.body["session"] == sess.id.as_str())
                .count()
        };
        assert_eq!(ends(&mut s), 0);
        for (n, word) in [(4, SessionWord::Stopped), (5, SessionWord::Quiet)] {
            b.sessions = vec![view(word)];
            assert!(s.save_copy(&r.id, &b, n, T0, T0).unwrap());
            assert_eq!(ends(&mut s), 1);
        }
    }
}
