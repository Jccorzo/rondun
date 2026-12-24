//! Takeovers on this machine (plan 01, 3.7): another session continues an item's work.
//!
//! `rules::takeover` decides every move; the statements here run its decision with the old state
//! in the `WHERE`. The old agent keeps its claim until the new session's start hook accepts, so
//! an offer nobody accepts loses nothing. Accepting is one transaction: the offer moves to
//! `accepted`, the old session to `taken_over`, its claim ends as `taken_over`, the new session
//! gets a claim with the same paths, and `from_seq` is fixed. From then on the old
//! conversation's events are refused (`rules::session::closed_conversation_event`).
//!
//! In a team repository the team server decides (`on_server`): `rondun continue` makes the
//! offer there and records it here ([`Store::record_team_offer`]); accepting and confirming
//! move the copy here, for the hooks, and queue `takeover_accept` and `takeover_confirm` in the
//! outbox in the same write. The old session may be on another machine: then only the server
//! moves it.

use crate::error::word;
use crate::{Result, Store, claims, new_id, outbox, sessions};
use rules::actions::{Actor, Surface};
use rules::claim::{ClaimMove, ClaimState, ClaimStatus, claim_step};
use rules::people::Role;
use rules::session::{SessionMove, session_step};
use rules::takeover::{
    AcceptFacts, LOCAL_OFFER_LIFETIME, TakeoverMove, TakeoverReason, TakeoverState, may_offer,
    takeover_step,
};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Row, Transaction, params};

/// A takeover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakeoverRow {
    pub id: String,
    pub item_id: String,
    pub from_session: String,
    /// The team server made the offer and decides its moves; this is its copy.
    pub on_server: bool,
    pub reason: TakeoverReason,
    pub state: TakeoverState,
    pub to_session: Option<String>,
    /// The checkpoint it continues from, fixed when accepted.
    pub from_seq: Option<i64>,
    /// What the new session restated, as JSON, once confirmed.
    pub restated: Option<String>,
    pub offered_at: Millis,
    pub offered_until: Millis,
    pub accepted_at: Option<Millis>,
    pub tests_seen_at: Option<Millis>,
    pub tests_offset: Option<u64>,
    pub tests_path: Option<String>,
    pub grok_desktop: bool,
}

/// What the new session restates before it edits (`api::requests::TakeoverConfirm`'s parts).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Restated {
    pub goal: String,
    pub done: String,
    pub failed: String,
    pub next: String,
    pub test_result: String,
    /// Which steps of the stopped agent's plan are left, when its handover had a plan. Stored
    /// in the same JSON text, so the schema doesn't change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

const COLUMNS: &str = "id, item_id, from_session, on_server, reason, state, to_session, from_seq, restated, offered_at, offered_until, accepted_at, tests_seen_at, tests_offset, tests_path, grok_desktop";

fn from_row(r: &Row<'_>) -> Result<TakeoverRow> {
    Ok(TakeoverRow {
        id: r.get(0)?,
        item_id: r.get(1)?,
        from_session: r.get(2)?,
        on_server: r.get(3)?,
        reason: word(&r.get::<_, String>(4)?)?,
        state: word(&r.get::<_, String>(5)?)?,
        to_session: r.get(6)?,
        from_seq: r.get(7)?,
        restated: r.get(8)?,
        offered_at: Millis(r.get(9)?),
        offered_until: Millis(r.get(10)?),
        accepted_at: r.get::<_, Option<i64>>(11)?.map(Millis),
        tests_seen_at: r.get::<_, Option<i64>>(12)?.map(Millis),
        tests_offset: r
            .get::<_, Option<i64>>(13)?
            .and_then(|n| u64::try_from(n).ok()),
        tests_path: r.get(14)?,
        grok_desktop: r.get(15)?,
    })
}

fn get(tx: &Transaction<'_>, id: &str) -> Result<TakeoverRow> {
    tx.query_row(
        &format!("SELECT {COLUMNS} FROM takeovers WHERE id = ?1"),
        [id],
        |r| Ok(from_row(r)),
    )
    .optional()?
    .ok_or_else(|| Refusal::with_message(Code::NotFound, "No such takeover on this machine."))?
}

/// The held claim of an item: `(claim id, session, status now)`.
fn holder(tx: &Transaction<'_>, item: &str) -> Result<Option<(String, String, ClaimStatus)>> {
    let row: Option<(String, String, String)> = tx
        .query_row(
            "SELECT id, session_id, status FROM temp.claim_now WHERE item_id = ?1 AND state = 'held'",
            [item],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    row.map(|(id, s, status)| Ok((id, s, word(&status)?)))
        .transpose()
}

/// Moves the open offer of an item to `cancelled`, if there is one. Its person is the actor.
fn cancel_open(tx: &Transaction<'_>, item: &str) -> Result<()> {
    let open: Option<String> = tx
        .query_row(
            "SELECT id FROM takeovers WHERE item_id = ?1 AND state = 'offered'",
            [item],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = open {
        let to = takeover_step(
            TakeoverState::Offered,
            TakeoverMove::Cancel {
                by_offerer_or_old_session: true,
            },
        )?;
        tx.execute(
            "UPDATE takeovers SET state = ?1 WHERE id = ?2 AND state = 'offered'",
            params![to.as_str(), id],
        )?;
    }
    Ok(())
}

pub(crate) fn accept_in(
    tx: &Transaction<'_>,
    id: &str,
    session: &str,
    from_seq: Option<i64>,
    offset: Option<u64>,
    grok_desktop: bool,
    now: Millis,
) -> Result<TakeoverRow> {
    let t = get(tx, id)?;
    if t.state != TakeoverState::Offered && t.to_session.as_deref() == Some(session) {
        return Ok(t);
    }
    let me = sessions::get(tx, session)?;
    let held = holder(tx, &t.item_id)?;
    let facts = AcceptFacts {
        offered_until: t.offered_until,
        now,
        same_session_as_offer: session == t.from_session,
        session_may_write: me.status.may_write(),
        held_by_third_session: held
            .as_ref()
            .is_some_and(|(_, s, _)| *s != t.from_session && *s != session),
    };
    let to = takeover_step(t.state, TakeoverMove::Accept(facts))?;
    let changed = tx.execute(
        "UPDATE takeovers SET state = ?1, to_session = ?2, from_seq = ?3,
                 accepted_at=?5, tests_offset=?6, grok_desktop=?7, tests_path=(SELECT transcript_path FROM sessions WHERE id=?2)
                 WHERE id = ?4 AND state = 'offered' AND offered_until > ?5",
        params![to.as_str(), session, from_seq, id, now.0, offset.and_then(|n|i64::try_from(n).ok()),grok_desktop],
    )?;
    if changed != 1 {
        return Err(Refusal::new(Code::TakeoverGone).into());
    }
    tx.execute(
        "UPDATE launches SET session_id = ?1 WHERE takeover_id = ?2 AND state = 'running' AND session_id IS NULL",
        params![session, id],
    )?;
    // The old session: `open → taken_over`. Already closed: it stays as it is. On another
    // machine (a team's offer): the server moves it.
    let old = if t.on_server {
        sessions::get(tx, &t.from_session).ok()
    } else {
        Some(sessions::get(tx, &t.from_session)?)
    };
    if let Some(old) = &old {
        sessions::carry_warning(tx, &old.id, session)?;
    }
    if let Some(old) = old.filter(|o| o.state.is_open()) {
        let next = session_step(Some(old.state), SessionMove::TakenOver)?;
        tx.execute(
            "UPDATE sessions SET state = ?1, pause_reason = NULL, ended_at = ?2
                     WHERE id = ?3 AND state = ?4",
            params![next.as_str(), now.0, old.id, old.state.as_str()],
        )?;
        // Made on this machine: the team server doesn't know, and would go on showing the old
        // session. Queued before the new session's claim, so the item is free there by then.
        if !t.on_server {
            sessions::queue_end(tx, &old.id, now)?;
        }
    }
    crate::stops::close(
        tx,
        &t.from_session,
        rules::stop::StopMove::Continue { takeover: id },
        now,
    )?;
    let has_process: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM tool_processes WHERE session_id = ?1)",
        [&t.from_session],
        |r| r.get(0),
    )?;
    if has_process {
        let next = rules::launch::stop_old_step(
            rules::launch::StopOld::None,
            rules::launch::StopOldMove::Request,
        )?;
        tx.execute(
            "UPDATE takeovers SET stop_old = ?1 WHERE id = ?2 AND stop_old = 'none'",
            params![next.as_str(), id],
        )?;
    }
    // Its claim ends as `taken_over`; the new session gets the item with the same paths.
    let mut old_claim = None;
    if let Some((claim, holder_session, _)) = held
        && holder_session == t.from_session
    {
        let next = claim_step(ClaimState::Held, ClaimMove::TakeOver)?;
        tx.execute(
            "UPDATE claims SET state = ?1, ended_at = ?2 WHERE id = ?3 AND state = 'held'",
            params![next.as_str(), now.0, claim],
        )?;
        old_claim = Some(claim);
    }
    let sent = if t.on_server {
        claims::Sent::ByTakeover
    } else {
        claims::Sent::AsClaim
    };
    let taken = claims::take_as(tx, &t.item_id, session, None, Surface::Agent, now, sent)?;
    if let Some(old) = old_claim {
        tx.execute(
            "INSERT INTO claim_paths (claim_id, path, mode)
                     SELECT ?1, path, mode FROM claim_paths WHERE claim_id = ?2
                     ON CONFLICT (claim_id, path) DO NOTHING",
            params![taken.claim().id, old],
        )?;
    }
    if t.on_server {
        let repository: String = tx.query_row(
            "SELECT repository_id FROM items WHERE id = ?1",
            [&t.item_id],
            |r| r.get(0),
        )?;
        let body = serde_json::json!({"session": session, "claim": taken.claim().id});
        outbox::enqueue_request(
            tx,
            &repository,
            "takeover_accept",
            &[id],
            &body,
            &t.item_id,
            // Asked by the session that continues the work, through its hooks.
            Surface::Agent,
            now,
        )?;
    }
    get(tx, id)
}

/// A takeover whose old tool process still needs to be stopped by the core's tidy pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingOldStop {
    pub takeover_id: String,
    pub session_id: String,
    pub pid: u32,
    pub started: u64,
    pub offered_at: Millis,
}

impl Store {
    /// Takeovers accepted on this machine whose old tool process is still marked `pending`.
    pub fn pending_old_stops(&mut self, now: Millis) -> Result<Vec<PendingOldStop>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare(
                "SELECT t.id, t.from_session, p.pid, p.started, t.offered_at
                 FROM takeovers t
                 JOIN tool_processes p ON p.session_id = t.from_session
                 WHERE t.stop_old = 'pending'",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let pid: i64 = r.get(2)?;
                let started: i64 = r.get(3)?;
                if let (Ok(pid), Ok(started)) = (u32::try_from(pid), u64::try_from(started)) {
                    out.push(PendingOldStop {
                        takeover_id: r.get(0)?,
                        session_id: r.get(1)?,
                        pid,
                        started,
                        offered_at: Millis(r.get(4)?),
                    });
                }
            }
            Ok(out)
        })
    }

    /// Moves a takeover's `stop_old` column from `pending` to `done` or `gone`.
    pub fn finish_stop_old(
        &mut self,
        takeover_id: &str,
        mv: rules::launch::StopOldMove,
        now: Millis,
    ) -> Result<bool> {
        self.write(now, |tx| {
            let next = rules::launch::stop_old_step(rules::launch::StopOld::Pending, mv)?;
            Ok(tx.execute(
                "UPDATE takeovers SET stop_old = ?1 WHERE id = ?2 AND stop_old = 'pending'",
                params![next.as_str(), takeover_id],
            )? == 1)
        })
    }

    /// Offers an item's work to the next session, from the person at this machine
    /// (`rondun continue`). An open offer of the same item, made here before, is replaced.
    pub fn offer_takeover(
        &mut self,
        item: &str,
        from_session: &str,
        reason: TakeoverReason,
        now: Millis,
    ) -> Result<TakeoverRow> {
        self.write(now, |tx| {
            let held = holder(tx, item)?;
            if let Some((_, session, _)) = &held
                && session != from_session
            {
                return Err(Refusal::with_message(
                    Code::ItemTaken,
                    "Another session holds this item now.",
                )
                .into());
            }
            cancel_open(tx, item)?;
            // On one machine, the person at it is the holder's person and owns the repository.
            let actor = Actor {
                surface: Surface::Command,
                role: Some(Role::Owner),
                is_holders_person: true,
                is_sender: false,
            };
            may_offer(held.map(|(_, _, status)| status), false, &actor)?;
            let id = new_id();
            tx.execute(
                "INSERT INTO takeovers (id, item_id, from_session, reason, state, offered_at,
                   offered_until) VALUES (?1, ?2, ?3, ?4, 'offered', ?5, ?6)",
                params![
                    id,
                    item,
                    from_session,
                    reason.as_str(),
                    now.0,
                    (now + LOCAL_OFFER_LIFETIME).0
                ],
            )?;
            get(tx, &id)
        })
    }

    /// Records an offer the team server made (`rondun continue` in a team repository, after
    /// the server answered), so this machine's start hook can accept it and its edit hook can
    /// wait for the confirmation. `item` is this machine's id of the item; `from_session` may be
    /// a teammate's. Recording the same id again answers the row as it is; another open offer
    /// of the item here is cancelled, as the server cancels it.
    pub fn record_team_offer(
        &mut self,
        id: &str,
        item: &str,
        from_session: &str,
        reason: TakeoverReason,
        offered_until: Millis,
        now: Millis,
    ) -> Result<TakeoverRow> {
        self.write(now, |tx| {
            let known: Option<String> = tx
                .query_row("SELECT id FROM takeovers WHERE id = ?1", [id], |r| r.get(0))
                .optional()?;
            if known.is_some() {
                return get(tx, id);
            }
            cancel_open(tx, item)?;
            tx.execute(
                "INSERT INTO takeovers (id, item_id, from_session, on_server, reason, state,
                   offered_at, offered_until) VALUES (?1, ?2, ?3, 1, ?4, 'offered', ?5, ?6)",
                params![
                    id,
                    item,
                    from_session,
                    reason.as_str(),
                    now.0,
                    offered_until.0
                ],
            )?;
            get(tx, id)
        })
    }

    /// The new session accepts, from its start hook. One transaction; a retry by the same
    /// session gives the same answer, any other gets `takeover_gone`. `from_seq` is the newest
    /// readable checkpoint of the old session, which the caller read from the checkpoints.
    pub fn accept_takeover(
        &mut self,
        id: &str,
        session: &str,
        from_seq: Option<i64>,
        now: Millis,
    ) -> Result<TakeoverRow> {
        self.accept_at_offset(id, session, from_seq, None, false, now)
    }

    /// The start hook measures the transcript before accepting. Retries keep the first offset.
    pub fn accept_at_offset(
        &mut self,
        id: &str,
        session: &str,
        from_seq: Option<i64>,
        offset: Option<u64>,
        grok_desktop: bool,
        now: Millis,
    ) -> Result<TakeoverRow> {
        self.write(now, |tx| {
            accept_in(tx, id, session, from_seq, offset, grok_desktop, now)
        })
    }

    /// A missing transcript at startup may first be named by the edit event.
    pub fn session_transcript(&mut self, session: &str, now: Millis) -> Result<Option<String>> {
        self.read(now, |tx| {
            Ok(tx.query_row(
                "SELECT transcript_path FROM sessions WHERE id=?1",
                [session],
                |r| r.get(0),
            )?)
        })
    }

    pub fn note_takeover_tests(&mut self, id: &str, session: &str, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            let n = tx.execute(
                "UPDATE takeovers SET tests_seen_at=?3 WHERE id=?1 AND to_session=?2
                AND state='confirmed' AND tests_seen_at IS NULL",
                params![id, session, now.0],
            )?;
            if n == 0 {
                let t = get(tx, id)?;
                if t.to_session.as_deref() != Some(session) || t.tests_seen_at.is_none() {
                    return Err(Refusal::new(Code::WrongState).into());
                }
            }
            Ok(())
        })
    }

    /// The new session restated the goal, what is done, what failed, what is next and the test
    /// result. Edits wait for this. A repeat answers the same.
    pub fn confirm_takeover(
        &mut self,
        id: &str,
        restated: &Restated,
        now: Millis,
    ) -> Result<TakeoverRow> {
        self.write(now, |tx| {
            let t = get(tx, id)?;
            let to = takeover_step(
                t.state,
                TakeoverMove::Confirm {
                    by_new_session: t.to_session.is_some(),
                },
            )?;
            if t.state == TakeoverState::Confirmed {
                return Ok(t);
            }
            let text = serde_json::to_string(restated)?;
            let changed = tx.execute(
                "UPDATE takeovers SET state = ?1, restated = ?2 WHERE id = ?3 AND state = 'accepted'",
                params![to.as_str(), text, id],
            )?;
            if changed != 1 {
                return Err(Refusal::new(Code::TakeoverGone).into());
            }
            if t.on_server {
                let repository: String = tx.query_row(
                    "SELECT repository_id FROM items WHERE id = ?1",
                    [&t.item_id],
                    |r| r.get(0),
                )?;
                let mut body = serde_json::to_value(restated)?;
                body["session"] = serde_json::json!(t.to_session);
                outbox::enqueue_request(
                    tx,
                    &repository,
                    "takeover_confirm",
                    &[id],
                    &body,
                    &t.item_id,
                    // Asked by the session that continues the work, through its hooks.
                    Surface::Agent,
                    now,
                )?;
            }
            get(tx, id)
        })
    }

    /// Cancels an open offer: its person, or the old session working again.
    pub fn cancel_takeover(&mut self, id: &str, now: Millis) -> Result<TakeoverRow> {
        self.write(now, |tx| {
            let t = get(tx, id)?;
            let to = takeover_step(
                t.state,
                TakeoverMove::Cancel {
                    by_offerer_or_old_session: true,
                },
            )?;
            tx.execute(
                "UPDATE takeovers SET state = ?1 WHERE id = ?2 AND state = 'offered'",
                params![to.as_str(), id],
            )?;
            get(tx, id)
        })
    }

    /// One takeover.
    pub fn takeover(&mut self, id: &str, now: Millis) -> Result<TakeoverRow> {
        self.read(now, |tx| get(tx, id))
    }

    /// The takeover a session accepted, if any: the edit hook asks whether edits wait for the
    /// confirmation (`rules::takeover::edits_wait_for_confirm`).
    pub fn takeover_of_session(
        &mut self,
        session: &str,
        now: Millis,
    ) -> Result<Option<TakeoverRow>> {
        self.read(now, |tx| {
            tx.query_row(
                &format!(
                    "SELECT {COLUMNS} FROM takeovers WHERE to_session = ?1
                     ORDER BY offered_at DESC LIMIT 1"
                ),
                [session],
                |r| Ok(from_row(r)),
            )
            .optional()?
            .transpose()
        })
    }

    /// The person's messages in a session, in order, word for word, as the prompt hook saw
    /// them. They stay on this machine; a checkpoint redacts them before anything leaves.
    pub fn prompts(&mut self, session: &str, now: Millis) -> Result<Vec<String>> {
        let prompts = self.prompts_with_times(session, now)?;
        Ok(prompts.into_iter().map(|(_, text)| text).collect())
    }

    /// [`Store::prompts`], each with its time.
    pub fn prompts_with_times(
        &mut self,
        session: &str,
        now: Millis,
    ) -> Result<Vec<(Millis, String)>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT at, text FROM prompts WHERE session_id = ?1 ORDER BY seq",
            )?;
            let rows = stmt.query_map([session], |r| Ok((Millis(r.get(0)?), r.get(1)?)))?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sessions::{Event, EventOutcome};
    use crate::test_support::{T0, repo, store};
    use rules::claim::EditVerdict;
    use rules::session::SessionState;
    use rules::session::{Agent, HookEvent};

    fn event(external: &str, kind: HookEvent, seq: i64) -> Event {
        let mut e = crate::sessions::tests::event(kind, seq);
        e.external_id = external.into();
        e
    }

    /// An old session that edited a file (so it holds an item), and a new one that started.
    pub(crate) fn setup(s: &mut Store) -> (String, String, String) {
        repo(s);
        let mut e = event("old", HookEvent::Start, 1);
        e.agent = api::Word(Agent::ClaudeCode);
        let old = s.apply_event(&e, T0).unwrap().session.unwrap().id;
        let mut p = event("old", HookEvent::Prompt, 2);
        p.prompt = Some("Add a stats command.".into());
        s.apply_event(&p, T0).unwrap();
        let mut a = event("old", HookEvent::AfterTools, 3);
        a.paths = vec!["src/stats.rs".into()];
        let item = s.apply_event(&a, T0).unwrap().item.unwrap();
        let mut n = event("new", HookEvent::Start, 4);
        n.agent = api::Word(Agent::Codex);
        let new = s.apply_event(&n, T0).unwrap().session.unwrap().id;
        (old, new, item)
    }

    #[test]
    fn accepting_a_takeover_moves_the_open_stop_to_continued_in_the_same_write() {
        let mut s = store();
        let (old, new, item) = setup(&mut s);
        let mut pause = event("old", HookEvent::TurnFailed, 5);
        pause.reason = Some(api::Word(rules::session::PauseReason::RateLimit));
        s.apply_event(&pause, T0).unwrap();
        let offer = s
            .offer_takeover(&item, &old, TakeoverReason::Limit, T0)
            .unwrap();
        assert_eq!(s.open_stops(T0).unwrap().len(), 1);
        assert!(s.accept_takeover(&offer.id, &old, None, T0).is_err());
        assert_eq!(s.open_stops(T0).unwrap().len(), 1);
        s.accept_takeover(&offer.id, &new, None, T0).unwrap();
        let row: (String, String, i64) = s
            .conn()
            .query_row(
                "SELECT state,takeover_id,ended_at FROM stops WHERE session_id=?1",
                [old],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("continued".into(), offer.id, T0.0));
    }

    #[test]
    fn continue_moves_the_work_and_the_old_session_is_refused() {
        let mut s = store();
        let (old, new, item) = setup(&mut s);
        assert_eq!(s.prompts(&old, T0).unwrap(), ["Add a stats command."]);
        let offer = s
            .offer_takeover(&item, &old, TakeoverReason::Person, T0)
            .unwrap();
        assert_eq!(offer.state, TakeoverState::Offered);
        // Until accepted, the old agent keeps its claim.
        assert_eq!(
            s.held_claim(&old, T0).unwrap().unwrap().item_id,
            item.clone()
        );
        let t = s.accept_takeover(&offer.id, &new, Some(3), T0).unwrap();
        assert_eq!(t.state, TakeoverState::Accepted);
        assert_eq!(t.from_seq, Some(3));
        // A retry by the same session answers the same; another session gets takeover_gone.
        assert_eq!(s.accept_takeover(&offer.id, &new, Some(3), T0).unwrap(), t);
        assert_eq!(s.session(&old, T0).unwrap().state, SessionState::TakenOver);
        assert!(s.held_claim(&old, T0).unwrap().is_none());
        assert_eq!(s.held_claim(&new, T0).unwrap().unwrap().item_id, item);
        assert_eq!(
            s.takeover_of_session(&new, T0).unwrap().unwrap().state,
            TakeoverState::Accepted
        );

        // The old agent wakes up and tries to edit: refused, and no new session starts.
        let mut edit = event("old", HookEvent::BeforeEdit, 5);
        edit.paths = vec!["src/stats.rs".into()];
        let answer = s.apply_event(&edit, T0).unwrap();
        assert_eq!(answer.outcome, EventOutcome::Refused);
        assert_eq!(answer.verdict, Some(EditVerdict::Refuse));
        assert_eq!(
            answer.context.as_deref(),
            Some(rules::session::TAKEN_OVER_MESSAGE)
        );
        let later = s
            .apply_event(&event("old", HookEvent::AfterTools, 6), T0)
            .unwrap();
        assert_eq!(later.outcome, EventOutcome::Refused);
        let repo_id = repo(&mut s).id;
        assert_eq!(s.open_sessions(&repo_id, T0).unwrap().len(), 1);

        let r = Restated {
            goal: "g".into(),
            done: "d".into(),
            failed: "f".into(),
            next: "n".into(),
            test_result: "3 failed".into(),
            plan: None,
        };
        let c = s.confirm_takeover(&offer.id, &r, T0).unwrap();
        assert_eq!(c.state, TakeoverState::Confirmed);
        assert_eq!(s.confirm_takeover(&offer.id, &r, T0).unwrap(), c);
    }

    #[test]
    fn in_a_pilot_a_confirmed_restatement_is_asked_and_graded_once() {
        use rules::ledger::RestatementGrade;
        let mut s = store();
        let (old, new, item) = setup(&mut s);
        let offer = s
            .offer_takeover(&item, &old, TakeoverReason::Person, T0)
            .unwrap();
        s.accept_takeover(&offer.id, &new, None, T0).unwrap();
        s.pilot_join("9f1e0000-0000-4000-8000-000000000001", T0)
            .unwrap();
        // Not confirmed yet: nothing to grade.
        assert!(s.ungraded_takeovers(T0).unwrap().is_empty());
        let r = Restated {
            goal: "g".into(),
            done: "d".into(),
            failed: "f".into(),
            next: "n".into(),
            test_result: "ok".into(),
            plan: None,
        };
        s.confirm_takeover(&offer.id, &r, T0).unwrap();
        assert_eq!(
            s.ungraded_takeovers(T0).unwrap(),
            std::slice::from_ref(&offer.id)
        );
        assert!(
            s.grade_takeover(&offer.id, RestatementGrade::Partly, T0)
                .unwrap()
        );
        assert!(
            !s.grade_takeover(&offer.id, RestatementGrade::Right, T0)
                .unwrap()
        );
        assert!(s.ungraded_takeovers(T0).unwrap().is_empty());
        let facts = s.ledger_facts(Millis(0), "", None, T0).unwrap();
        let graded: Vec<_> = facts
            .tallies
            .iter()
            .filter(|(_, k, _)| crate::pilot::graded(*k).is_some())
            .map(|(_, k, n)| (*k, *n))
            .collect();
        assert_eq!(graded, [(rules::ledger::TallyKind::RestatedPartly, 1)]);
        // Outside the pilot nothing is asked.
        s.pilot_leave(T0).unwrap();
        assert!(s.ungraded_takeovers(T0).unwrap().is_empty());
    }

    #[test]
    fn an_offer_is_replaced_by_the_next_and_late_ones_are_gone() {
        let mut s = store();
        let (old, new, item) = setup(&mut s);
        let first = s
            .offer_takeover(&item, &old, TakeoverReason::Person, T0)
            .unwrap();
        let second = s
            .offer_takeover(&item, &old, TakeoverReason::Person, T0)
            .unwrap();
        assert_eq!(
            s.takeover(&first.id, T0).unwrap().state,
            TakeoverState::Cancelled
        );
        assert_eq!(
            s.accept_takeover(&first.id, &new, None, T0)
                .unwrap_err()
                .code(),
            Some(Code::TakeoverGone)
        );
        let late = T0 + LOCAL_OFFER_LIFETIME;
        assert_eq!(
            s.accept_takeover(&second.id, &new, None, late)
                .unwrap_err()
                .code(),
            Some(Code::TakeoverGone)
        );
        // A session can't take over its own work.
        assert_eq!(
            s.accept_takeover(&second.id, &old, None, T0)
                .unwrap_err()
                .code(),
            Some(Code::BadInput)
        );
        // Confirming before accepting is refused.
        let r = Restated {
            goal: "g".into(),
            done: "d".into(),
            failed: String::new(),
            next: "n".into(),
            test_result: "ok".into(),
            plan: None,
        };
        assert_eq!(
            s.confirm_takeover(&second.id, &r, T0).unwrap_err().code(),
            Some(Code::TakeoverGone)
        );
    }

    #[test]
    fn resuming_the_old_conversation_on_purpose_starts_an_empty_session() {
        let mut s = store();
        let (old, new, item) = setup(&mut s);
        let offer = s
            .offer_takeover(&item, &old, TakeoverReason::Person, T0)
            .unwrap();
        s.accept_takeover(&offer.id, &new, None, T0).unwrap();
        let answer = s
            .apply_event(&event("old", HookEvent::Start, 7), T0)
            .unwrap();
        let resumed = answer.session.unwrap();
        assert_eq!(resumed.generation, 2);
        assert!(s.held_claim(&resumed.id, T0).unwrap().is_none());
    }

    /// A repository joined to a team, with #42 mapped, and a new session started in it.
    fn team_setup(s: &mut Store) -> (String, String, String) {
        let r = repo(s);
        let item = s.add_issue(&r.id, 42, "Login", T0).unwrap();
        let seq = s
            .start_join(&r.id, "team-1", std::slice::from_ref(&item), T0)
            .unwrap();
        let answer = api::requests::JoinAnswer {
            server_time: api::Time(T0.0),
            repository: api::RepositoryId::new("server-repo"),
            items: vec![api::requests::JoinMapping {
                local_id: api::ItemId::new(&item),
                id: api::ItemId::new("shared-42"),
            }],
            skipped: Vec::new(),
        };
        s.join_answered(seq, &answer, T0).unwrap();
        let mut n = event("new", HookEvent::Start, 1);
        n.agent = api::Word(Agent::Codex);
        let new = s.apply_event(&n, T0).unwrap().session.unwrap().id;
        (r.id, item, new)
    }

    #[test]
    fn a_team_offer_is_accepted_and_confirmed_through_the_outbox() {
        let mut s = store();
        let (repo_id, item, new) = team_setup(&mut s);
        let until = T0 + Millis::minutes(15);
        // The old session is a teammate's: this machine never saw it.
        let offer = s
            .record_team_offer(
                "t-1",
                &item,
                "ana-session",
                TakeoverReason::Person,
                until,
                T0,
            )
            .unwrap();
        assert!(offer.on_server);
        assert_eq!(offer.state, TakeoverState::Offered);
        assert_eq!(
            s.record_team_offer(
                "t-1",
                &item,
                "ana-session",
                TakeoverReason::Person,
                until,
                T0
            )
            .unwrap(),
            offer,
            "recording it again answers the same"
        );
        let t = s.accept_takeover("t-1", &new, None, T0).unwrap();
        assert_eq!(t.state, TakeoverState::Accepted);
        let claim = s.held_claim(&new, T0).unwrap().unwrap();
        assert_eq!(claim.item_id, item);
        // Edits wait for the confirmation.
        assert!(rules::takeover::edits_wait_for_confirm(Some(
            s.takeover_of_session(&new, T0).unwrap().unwrap().state
        )));
        let rows = s.pending(&repo_id, 50, T0).unwrap();
        let requests: Vec<&serde_json::Value> = rows
            .iter()
            .filter(|r| r.kind == crate::OutboxKind::Request)
            .map(|r| &r.body)
            .collect();
        assert_eq!(
            requests.len(),
            1,
            "one accept, no claim of its own: {requests:?}"
        );
        assert_eq!(requests[0]["route"], "takeover_accept");
        assert_eq!(requests[0]["params"][0], "t-1");
        assert_eq!(requests[0]["body"]["session"], new.as_str());
        assert_eq!(requests[0]["body"]["claim"], claim.id.as_str());

        let r = Restated {
            goal: "g".into(),
            done: "d".into(),
            failed: "f".into(),
            next: "n".into(),
            test_result: "t".into(),
            plan: Some("Add tests is left.".into()),
        };
        let c = s.confirm_takeover("t-1", &r, T0).unwrap();
        assert_eq!(c.state, TakeoverState::Confirmed);
        let rows = s.pending(&repo_id, 50, T0).unwrap();
        let confirm = rows
            .iter()
            .find(|r| r.body["route"] == "takeover_confirm")
            .expect("a confirm row");
        assert_eq!(confirm.body["body"]["session"], new.as_str());
        assert_eq!(confirm.body["body"]["goal"], "g");
        assert_eq!(confirm.body["body"]["test_result"], "t");
        // The restated plan reaches the server with the rest (`TakeoverConfirm.plan`).
        assert_eq!(confirm.body["body"]["plan"], "Add tests is left.");
    }

    /// The `end` events queued for a session, as `(outbox number, event number)`.
    fn queued_ends(s: &mut Store, repo: &str, session: &str) -> Vec<(i64, i64)> {
        s.pending(repo, 200, T0)
            .unwrap()
            .iter()
            .filter(|r| r.body["event"] == "end" && r.body["session"] == session)
            .map(|r| (r.seq, r.body["seq"].as_i64().unwrap()))
            .collect()
    }

    /// The old session stopped on a limit, so the team server never let it claim, had no holder
    /// and made no offer: the takeover was made here. The server went on showing it stopped.
    #[test]
    fn a_takeover_made_here_ends_the_old_session_on_the_team_server() {
        let mut s = store();
        let (repo_id, _, new) = team_setup(&mut s);
        let mut stop = event("old", HookEvent::TurnFailed, 5);
        stop.reason = Some(api::Word(rules::session::PauseReason::RateLimit));
        let a = s.apply_event(&stop, T0).unwrap();
        let (old, item) = (a.session.unwrap().id, a.item.unwrap());
        let offer = s
            .offer_takeover(&item, &old, TakeoverReason::Limit, T0)
            .unwrap();
        assert!(queued_ends(&mut s, &repo_id, &old).is_empty());
        s.accept_takeover(&offer.id, &new, None, T0).unwrap();
        let ends = queued_ends(&mut s, &repo_id, &old);
        assert_eq!(ends.len(), 1);
        // Newer than the stop, or the server would drop it as late.
        assert!(ends[0].1 > 5);
        // Before the new session's claim: the server frees the item first.
        let claim = s
            .pending(&repo_id, 200, T0)
            .unwrap()
            .into_iter()
            .find(|r| r.body["route"] == "claim" && r.body["body"]["session"] == new.as_str())
            .expect("the new session's claim");
        assert!(ends[0].0 < claim.seq);
        // A retry queues nothing more.
        s.accept_takeover(&offer.id, &new, None, T0).unwrap();
        assert_eq!(queued_ends(&mut s, &repo_id, &old), ends);
    }

    #[test]
    fn a_takeover_the_server_decides_queues_no_end() {
        let mut s = store();
        let (repo_id, item, new) = team_setup(&mut s);
        let old = s
            .apply_event(&event("old", HookEvent::Start, 2), T0)
            .unwrap()
            .session
            .unwrap()
            .id;
        let until = T0 + Millis::minutes(15);
        s.record_team_offer("t-1", &item, &old, TakeoverReason::Person, until, T0)
            .unwrap();
        s.accept_takeover("t-1", &new, None, T0).unwrap();
        assert_eq!(s.session(&old, T0).unwrap().state, SessionState::TakenOver);
        assert!(queued_ends(&mut s, &repo_id, &old).is_empty());
    }

    #[test]
    fn a_machine_offer_still_needs_its_session_here() {
        let mut s = store();
        let (_, _, item) = setup(&mut s);
        let offer = s
            .offer_takeover(&item, "no-such-session", TakeoverReason::Person, T0)
            .map(|t| t.on_server);
        // No claim of that session holds the item: it's another session's, so refused.
        assert!(offer.is_err());
    }
}
