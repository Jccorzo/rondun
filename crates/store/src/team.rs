//! What the core needs for a team repository (plan 01, "Joining a team without duplicates",
//! "Where the truth is" and 4.5): the join and its id mappings, leaving, the feed position and
//! the copy of the team's state.

use crate::outbox::{self, OutboxKind};
use crate::repositories::{self, COLUMNS, RepositoryRow};
use crate::{Result, Store, new_id};
use api::requests::{Board, JoinAnswer, JoinItem, JoinRequest};
use rules::repository::{Home, HomeMove, UploadState, home_step};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};

/// Closes the sessions of `repository` on this machine that the board shows closed.
fn close_what_the_server_closed(
    tx: &Transaction<'_>,
    repository: &str,
    board: &Board,
    now: Millis,
) -> Result<()> {
    use rules::claim::{ClaimMove, ClaimState, claim_step};
    use rules::session::{SessionMove, SessionState, move_from_server, session_step};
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
fn move_home(tx: &Transaction<'_>, repo: &RepositoryRow, mv: HomeMove) -> Result<Home> {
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
    Ok(())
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
    pub fn start_join(
        &mut self,
        repository: &str,
        team: &str,
        items: &[String],
        now: Millis,
    ) -> Result<i64> {
        self.write(now, |tx| {
            let repo = repositories::get(tx, repository)?;
            let to = home_step(repo.home, HomeMove::ConfirmJoin)?;
            let n = tx.execute(
                "UPDATE repositories SET home = ?1, team_id = ?2, version = version + 1
                 WHERE id = ?3 AND home = ?4",
                params![to.as_str(), team, repository, repo.home.as_str()],
            )?;
            if n != 1 {
                return Err(Refusal::new(Code::Stale).into());
            }
            let mut chosen = Vec::new();
            for id in items {
                let item = crate::items::get(tx, id)?;
                if item.repository_id != repository {
                    return Err(Refusal::with_message(
                        Code::BadInput,
                        "An item of another repository.",
                    )
                    .into());
                }
                chosen.push(JoinItem {
                    local_id: api::ItemId::new(&item.id),
                    number: item.number,
                    title: item.title,
                });
            }
            let request = JoinRequest {
                machine: api::MachineId::new(crate::machine::id(tx)?),
                repository: api::RepositoryId::new(repository),
                root_key: repo.root_key.clone(),
                name: repo.name.clone(),
                items: chosen,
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
        })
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
    pub fn not_a_member(&mut self, repository: &str, now: Millis) -> Result<RepositoryRow> {
        self.write(now, |tx| {
            let mut repo = repositories::get(tx, repository)?;
            loop {
                let mv = match repo.home {
                    Home::Machine => return Ok(repo),
                    Home::Joining => HomeMove::CancelJoin,
                    Home::Team => HomeMove::Leave,
                    Home::Leaving => {
                        clear_copies(tx, repository)?;
                        HomeMove::LeftCleared
                    }
                };
                move_home(tx, &repo, mv)?;
                repo = repositories::get(tx, repository)?;
            }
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
    /// refused. Nothing is queued for them: the server already decided.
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
                close_what_the_server_closed(tx, repository, board, now)?;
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

    fn board(repo: &RepositoryRow, n: i64) -> Board {
        Board {
            server_time: api::Time(n),
            repository: api::views::RepositoryRef {
                id: api::RepositoryId::new(&repo.id),
                name: repo.name.clone(),
                home: Home::Team.into(),
            },
            items: vec![],
            sessions: vec![],
            questions: vec![],
            notes: vec![],
            counts: Default::default(),
            as_of: None,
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
        s.claim(&item, &sess.id, None, T0).unwrap();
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
        };
        s.join_answered(seq, &answer, T0).unwrap();
        let sess = s
            .apply_event(&crate::sessions::tests::event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        s.claim(&item, &sess.id, None, T0).unwrap();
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
            last_event_at: api::Time(T0.0),
            ended_at: None,
            share: rules::repository::ShareStatus::Shared.into(),
            touched: vec![],
            actions: vec![],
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
    }
}
