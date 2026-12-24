//! The outbox (plan 01, "Where the truth is"): every change of a repository whose home is a
//! team waits here, in order, until the server answers. A row moves only
//! `pending → accepted | refused` (`rules::repository::upload_step`), in a write guarded by
//! `upload = 'pending'`, so settling a row twice changes nothing. A crash or a lost connection
//! changes nothing either: the core sends the `pending` rows again, with the same change ids.

use crate::error::word;
use crate::{Result, Store, new_id};
use api::requests::{Change, ChangeBody};
use rules::actions::Surface;
use rules::repository::{UploadState, upload_step};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::HashMap;

/// What a row sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutboxKind {
    /// `POST /join`, with an `api::requests::JoinRequest`. Part of the list the person confirmed.
    Join,
    /// One `api::requests::Change` for `POST /batch`.
    Change,
    /// Any other machine route: `{"route": name, "params": [...], "body": {...}, "surface": word}`,
    /// where `route` is a name in `api::ROUTES`, `params` fill the placeholders after `{team}`
    /// and `{repository}`, and `surface` (`rules::actions::Surface`) says who asked.
    Request,
}

impl OutboxKind {
    pub fn as_str(self) -> &'static str {
        match self {
            OutboxKind::Join => "join",
            OutboxKind::Change => "change",
            OutboxKind::Request => "request",
        }
    }

    fn parse(s: &str) -> Result<OutboxKind> {
        match s {
            "join" => Ok(OutboxKind::Join),
            "change" => Ok(OutboxKind::Change),
            "request" => Ok(OutboxKind::Request),
            other => Err(rules::UnknownWord {
                list: "outbox_kind",
                word: other.to_owned(),
            }
            .into()),
        }
    }
}

/// One outbox row, as the core reads it to send. The body's item ids are already the team's
/// (the join's mappings are applied on read).
#[derive(Clone, Debug, PartialEq)]
pub struct OutboxRow {
    pub seq: i64,
    pub repository_id: String,
    pub change_id: String,
    pub kind: OutboxKind,
    /// The id of the record it is about.
    pub entity: String,
    pub body: serde_json::Value,
    pub at: Millis,
    pub from_join: bool,
    pub upload: UploadState,
    /// The server's answer to a refused row.
    pub answer: Option<String>,
}

/// Adds a row. Returns its number.
#[allow(clippy::too_many_arguments)]
pub(crate) fn enqueue(
    tx: &Transaction<'_>,
    repository: &str,
    kind: OutboxKind,
    change_id: &str,
    entity: &str,
    body: &serde_json::Value,
    from_join: bool,
    at: Millis,
) -> Result<i64> {
    tx.execute(
        "INSERT INTO outbox (repository_id, change_id, kind, entity, body, at, from_join)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            repository,
            change_id,
            kind.as_str(),
            entity,
            serde_json::to_string(body)?,
            at.0,
            from_join as i64
        ],
    )?;
    Ok(tx.last_insert_rowid())
}

/// Adds a change for `POST /batch`. `seq` is the machine's number of the event.
pub(crate) fn enqueue_change(
    tx: &Transaction<'_>,
    repository: &str,
    entity: &str,
    body: ChangeBody,
    seq: i64,
    at: Millis,
) -> Result<i64> {
    let id = new_id();
    let change = Change {
        id: api::ChangeId::new(&id),
        seq,
        at: at.into(),
        body,
    };
    enqueue(
        tx,
        repository,
        OutboxKind::Change,
        &id,
        entity,
        &serde_json::to_value(&change)?,
        false,
        at,
    )
}

/// Adds a request for another machine route of `api::ROUTES`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn enqueue_request(
    tx: &Transaction<'_>,
    repository: &str,
    route: &str,
    params: &[&str],
    body: &serde_json::Value,
    entity: &str,
    surface: Surface,
    at: Millis,
) -> Result<i64> {
    debug_assert!(api::ROUTES.iter().any(|r| r.name == route), "{route}");
    // Who asked: the core sends the request with it (`rondun-surface`), so the server
    // decides what an agent may do by who asked, not by who sends.
    let value = serde_json::json!({
        "route": route,
        "params": params,
        "body": body,
        "surface": surface.as_str(),
    });
    enqueue(
        tx,
        repository,
        OutboxKind::Request,
        &new_id(),
        entity,
        &value,
        false,
        at,
    )
}

/// Replaces every string equal to a local id with its shared id.
fn map_ids(v: &mut serde_json::Value, map: &HashMap<String, String>) {
    match v {
        serde_json::Value::String(s) => {
            if let Some(shared) = map.get(s.as_str()) {
                *s = shared.clone();
            }
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| map_ids(x, map)),
        serde_json::Value::Object(o) => o.values_mut().for_each(|x| map_ids(x, map)),
        _ => {}
    }
}

fn read_row(r: &rusqlite::Row<'_>) -> Result<OutboxRow> {
    let body: String = r.get(5)?;
    Ok(OutboxRow {
        seq: r.get(0)?,
        repository_id: r.get(1)?,
        change_id: r.get(2)?,
        kind: OutboxKind::parse(&r.get::<_, String>(3)?)?,
        entity: r.get(4)?,
        body: serde_json::from_str(&body)?,
        at: Millis(r.get(6)?),
        from_join: r.get::<_, i64>(7)? == 1,
        upload: word(&r.get::<_, String>(8)?)?,
        answer: r.get(9)?,
    })
}

const COLUMNS: &str =
    "seq, repository_id, change_id, kind, entity, body, at, from_join, upload, answer";

pub(crate) fn mappings(tx: &Transaction<'_>, repository: &str) -> Result<HashMap<String, String>> {
    let mut stmt = tx
        .prepare_cached("SELECT local_id, shared_id FROM join_mappings WHERE repository_id = ?1")?;
    let rows = stmt.query_map([repository], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Settles a row inside a write: `pending → accepted | refused`, `WHERE upload = 'pending'`.
/// Settling a settled row with the same answer changes nothing; with another, `wrong_state`.
pub(crate) fn settle(
    tx: &Transaction<'_>,
    seq: i64,
    answer: UploadState,
    refusal: Option<&str>,
) -> Result<()> {
    let current: Option<String> = tx
        .query_row("SELECT upload FROM outbox WHERE seq = ?1", [seq], |r| {
            r.get(0)
        })
        .optional()?;
    let current: UploadState = word(
        &current.ok_or_else(|| Refusal::with_message(Code::NotFound, "No such outbox row."))?,
    )?;
    let message = message_sent(tx, seq)?;
    // Another machine passed the same message on first: it is there.
    let (answer, refusal) = match (&message, refusal) {
        (Some(id), Some(words)) if answer == UploadState::Refused => {
            let code = serde_json::from_str::<api::ErrorBody>(words)
                .ok()
                .and_then(|b| b.error.code.known());
            let there = code.is_some_and(rules::message::passed_on_already);
            match there && crate::sent::passes_on(tx, id)? {
                true => (UploadState::Accepted, None),
                false => (answer, refusal),
            }
        }
        _ => (answer, refusal),
    };
    let to = upload_step(current, answer)?;
    if to == current {
        return Ok(());
    }
    if (to == UploadState::Refused) != refusal.is_some() {
        return Err(Refusal::with_message(
            Code::BadInput,
            "A refused row keeps the server's answer, and only a refused one does.",
        )
        .into());
    }
    let n = tx.execute(
        "UPDATE outbox SET upload = ?1, answer = ?2 WHERE seq = ?3 AND upload = 'pending'",
        params![to.as_str(), refusal, seq],
    )?;
    if n != 1 {
        return Err(Refusal::new(Code::Stale).into());
    }
    let refused = match refusal.filter(|_| to == UploadState::Refused) {
        Some(words) => refused_line(tx, seq, words)?,
        None => None,
    };
    let told = match (&message, to) {
        (Some(id), UploadState::Accepted) => {
            crate::sent::answered(tx, id, crate::sent::Answered::Accepted)?
        }
        (Some(id), UploadState::Refused) => {
            let line = refused.as_ref().map_or("", |(_, line)| line);
            crate::sent::answered(tx, id, crate::sent::Answered::Refused(line))?
        }
        _ => false,
    };
    crate::team_links::answered(tx, seq)?;
    if to == UploadState::Refused {
        if let (false, Some((session, line))) = (told, &refused) {
            crate::sessions::warn(tx, session, line)?;
        }
        cancel_a_refused_join(tx, seq, refusal.unwrap_or_default())?;
    }
    Ok(())
}

/// The id of the message that an outbox row sends, if it sends one.
fn message_sent(tx: &Transaction<'_>, seq: i64) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT entity FROM outbox WHERE seq = ?1 AND kind = 'request'
               AND json_extract(body, '$.route') = 'message'",
            [seq],
            |r| r.get(0),
        )
        .optional()?)
}

/// A join row the team refused: the join will never be answered, so the repository goes back to
/// this machine (`joining → machine`, `CancelJoin`, `WHERE home = 'joining'`) in the same write,
/// and every row of it still waiting is refused with the same answer: none of them may go out
/// under this machine's ids. The refused join row keeps the answer, which the repository's view
/// shows until the next join (`Store::join_refusal`).
fn cancel_a_refused_join(tx: &Transaction<'_>, seq: i64, refusal: &str) -> Result<()> {
    let (kind, repository): (String, String) = tx.query_row(
        "SELECT kind, repository_id FROM outbox WHERE seq = ?1",
        [seq],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if OutboxKind::parse(&kind)? != OutboxKind::Join {
        return Ok(());
    }
    let repo = crate::repositories::get(tx, &repository)?;
    if repo.home == rules::repository::Home::Joining {
        crate::team::move_home(tx, &repo, rules::repository::HomeMove::CancelJoin)?;
    }
    let waiting: Vec<i64> = {
        let mut stmt = tx.prepare_cached(
            "SELECT seq FROM outbox WHERE repository_id = ?1 AND upload = 'pending' ORDER BY seq",
        )?;
        let rows = stmt.query_map([&repository], |r| r.get(0))?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    for other in waiting {
        settle(tx, other, UploadState::Refused, Some(refusal))?;
    }
    Ok(())
}

/// An agent's queued write that the team refused: the session that asked, and what it hears in the
/// context of its next hook event, with the refusal's words. It was told "waiting" when it asked,
/// and must not go on believing the write took. `None`: no agent asked for it.
fn refused_line(tx: &Transaction<'_>, seq: i64, refusal: &str) -> Result<Option<(String, String)>> {
    let (kind, body): (String, String) =
        tx.query_row("SELECT kind, body FROM outbox WHERE seq = ?1", [seq], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if OutboxKind::parse(&kind)? != OutboxKind::Request {
        return Ok(None);
    }
    let row: serde_json::Value = serde_json::from_str(&body)?;
    let surface = row["surface"].as_str().unwrap_or(Surface::Agent.as_str());
    if surface != Surface::Agent.as_str() {
        return Ok(None);
    }
    let asked = &row["body"];
    let Some(session) = asked["session"]
        .as_str()
        .or_else(|| asked["from_session"].as_str())
    else {
        return Ok(None);
    };
    let words = serde_json::from_str::<api::ErrorBody>(refusal)
        .map(|b| b.error.message)
        .unwrap_or_else(|_| refusal.to_owned());
    let what = match row["route"].as_str().unwrap_or_default() {
        "claim" => "taking the item",
        "claim_release" => "letting the item go",
        "claim_paths" => "declaring the paths",
        "message" => "the message",
        "message_answer" => "the answer",
        "message_withdraw" => "withdrawing the message",
        "takeover_offer" | "takeover_accept" | "takeover_confirm" | "takeover_cancel" => {
            "the takeover"
        }
        "handoff" => "the handoff",
        "note" => "the note",
        _ => "a change",
    };
    let line = format!("The team refused {what} this session asked for: {words}");
    Ok(Some((session.to_owned(), line)))
}

/// Refuses a write of a session that is over (taken over, revoked or ended) with
/// `session_over`, as the server would. A session this store doesn't know is left to the server.
pub(crate) fn may_write(tx: &Transaction<'_>, session: &str) -> Result<()> {
    match crate::sessions::find(tx, session) {
        Ok(s) if !s.state.is_open() => Err(Refusal::new(Code::SessionOver).into()),
        Ok(_) => Ok(()),
        Err(e) if e.code() == Some(Code::NotFound) => Ok(()),
        Err(e) => Err(e),
    }
}

impl Store {
    /// Up to `limit` `pending` rows of a repository, oldest first, with the join's mappings
    /// applied to their bodies.
    pub fn pending(
        &mut self,
        repository: &str,
        limit: usize,
        now: Millis,
    ) -> Result<Vec<OutboxRow>> {
        self.read(now, |tx| {
            let map = mappings(tx, repository)?;
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM outbox WHERE repository_id = ?1 AND upload = 'pending'
                 ORDER BY seq LIMIT ?2"
            ))?;
            let mut rows = stmt.query(params![repository, limit as i64])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let mut row = read_row(r)?;
                map_ids(&mut row.body, &map);
                out.push(row);
            }
            Ok(out)
        })
    }

    /// One row, as stored (no mappings applied).
    pub fn outbox_row(&mut self, seq: i64, now: Millis) -> Result<OutboxRow> {
        self.read(now, |tx| {
            let mut stmt =
                tx.prepare_cached(&format!("SELECT {COLUMNS} FROM outbox WHERE seq = ?1"))?;
            let mut rows = stmt.query([seq])?;
            match rows.next()? {
                Some(r) => read_row(r),
                None => Err(Refusal::with_message(Code::NotFound, "No such outbox row.").into()),
            }
        })
    }

    /// Settles a row with the server's answer: `Accepted` (no answer kept) or `Refused` (the
    /// answer's JSON kept). Compare and set on `upload = 'pending'`.
    pub fn settle(
        &mut self,
        seq: i64,
        answer: UploadState,
        refusal: Option<&str>,
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| settle(tx, seq, answer, refusal))
    }

    /// Adds a request for a machine route of `api::ROUTES` (claims, paths, messages…) to a team
    /// repository's outbox, for callers outside the store (takeovers, messages), asked by
    /// `surface`.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_request(
        &mut self,
        repository: &str,
        route: &str,
        params: &[&str],
        body: &serde_json::Value,
        entity: &str,
        surface: Surface,
        now: Millis,
    ) -> Result<i64> {
        self.write(now, |tx| {
            enqueue_request(tx, repository, route, params, body, entity, surface, now)
        })
    }

    /// [`Store::enqueue_request`] for a write `session` makes. A session that is over gets
    /// `session_over` in the same write ([`may_write`]), so its agent hears it now instead of a
    /// "waiting".
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_session_request(
        &mut self,
        session: &str,
        repository: &str,
        route: &str,
        params: &[&str],
        body: &serde_json::Value,
        entity: &str,
        surface: Surface,
        now: Millis,
    ) -> Result<i64> {
        self.write(now, |tx| {
            may_write(tx, session)?;
            enqueue_request(tx, repository, route, params, body, entity, surface, now)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::repository::{HomeMove, ShareStatus};
    use rules::session::HookEvent;

    #[test]
    fn a_team_repository_queues_its_changes_and_each_settles_once() {
        let mut s = store();
        let r = repo(&mut s);
        s.move_home(&r.id, HomeMove::ConfirmJoin, Some(("t1", "tr1")), T0)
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
        let a = s
            .apply_event(&event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        assert_eq!(a.share, ShareStatus::Waiting);
        let rows = s.pending(&r.id, 10, T0).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, OutboxKind::Change);
        let change: Change = serde_json::from_value(rows[0].body.clone()).unwrap();
        assert_eq!(change.seq, 1);
        s.settle(rows[0].seq, UploadState::Accepted, None, T0)
            .unwrap();
        // Again: nothing changes. Refused after accepted: wrong state.
        s.settle(rows[0].seq, UploadState::Accepted, None, T0)
            .unwrap();
        let err = s
            .settle(rows[0].seq, UploadState::Refused, Some("{}"), T0)
            .unwrap_err();
        assert_eq!(err.code(), Some(Code::WrongState));
        assert!(s.pending(&r.id, 10, T0).unwrap().is_empty());
        assert_eq!(s.session(&a.id, T0).unwrap().share, ShareStatus::Shared);
    }

    #[test]
    fn a_refused_row_keeps_the_answer() {
        let mut s = store();
        let r = repo(&mut s);
        s.move_home(&r.id, HomeMove::ConfirmJoin, Some(("t1", "tr1")), T0)
            .unwrap();
        let a = s
            .apply_event(&event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        let seq = s.pending(&r.id, 10, T0).unwrap()[0].seq;
        let err = s.settle(seq, UploadState::Refused, None, T0).unwrap_err();
        assert_eq!(err.code(), Some(Code::BadInput));
        s.settle(
            seq,
            UploadState::Refused,
            Some(r#"{"code":"not_allowed"}"#),
            T0,
        )
        .unwrap();
        assert_eq!(
            s.outbox_row(seq, T0).unwrap().answer.as_deref(),
            Some(r#"{"code":"not_allowed"}"#)
        );
        assert_eq!(s.session(&a.id, T0).unwrap().share, ShareStatus::Refused);
    }

    /// The agent asked, was told "waiting", and the team refused: its next hook event that
    /// carries context says so, with the refusal's words. What the person asked from the command
    /// isn't told to the agent. Before, the refusal stayed in the outbox row.
    #[test]
    fn a_refused_write_is_told_to_the_agent_that_asked() {
        let mut s = store();
        let r = repo(&mut s);
        s.move_home(&r.id, HomeMove::ConfirmJoin, Some(("t1", "tr1")), T0)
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
        let a = s
            .apply_event(&event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        let body =
            serde_json::json!({ "kind": "question", "from_session": a.id, "body": "Merge?" });
        let by_agent = s
            .enqueue_request(&r.id, "message", &["m1"], &body, "m1", Surface::Agent, T0)
            .unwrap();
        let by_person = s
            .enqueue_request(&r.id, "message", &["m2"], &body, "m2", Surface::Command, T0)
            .unwrap();
        let refusal = serde_json::to_string(&api::ErrorBody::from_refusal(
            &Refusal::with_message(Code::BadInput, "A question needs a due time."),
            None,
        ))
        .unwrap();
        let rows = s.pending(&r.id, 10, T0).unwrap();
        for row in rows.iter().filter(|r| r.kind == OutboxKind::Change) {
            s.settle(row.seq, UploadState::Accepted, None, T0).unwrap();
        }
        s.settle(by_agent, UploadState::Refused, Some(&refusal), T0)
            .unwrap();
        s.settle(by_person, UploadState::Refused, Some(&refusal), T0)
            .unwrap();
        let told = s
            .apply_event(&event(HookEvent::Prompt, 2), T0)
            .unwrap()
            .context
            .expect("the agent is told");
        assert_eq!(
            told,
            "The team refused the message this session asked for: A question needs a due time."
        );
        // Said once.
        assert_eq!(
            s.apply_event(&event(HookEvent::Prompt, 3), T0)
                .unwrap()
                .context,
            None
        );
    }
    /// The team refused the join: the repository is on this machine again in the same write,
    /// what waited behind the join is refused with the same answer (nothing goes out under the
    /// local ids), and the repository says why until the next join.
    #[test]
    fn a_refused_join_goes_back_to_this_machine_and_says_why() {
        use rules::repository::Home;
        let mut s = store();
        let r = repo(&mut s);
        let join = s.start_join(&r.id, "t1", &[], T0).unwrap();
        let a = s
            .apply_event(&event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        assert_eq!(s.pending(&r.id, 10, T0).unwrap().len(), 2);
        assert_eq!(s.join_refusal(&r.id, T0).unwrap(), None);
        let refusal = serde_json::to_string(&api::ErrorBody::from_refusal(
            &Refusal::with_message(Code::NotAllowed, "Only owners add repositories."),
            None,
        ))
        .unwrap();
        s.settle(join, UploadState::Refused, Some(&refusal), T0)
            .unwrap();
        let back = s.repository(&r.id, T0).unwrap();
        assert_eq!(back.home, Home::Machine);
        assert_eq!(back.team_id, None);
        assert!(s.pending(&r.id, 10, T0).unwrap().is_empty());
        assert_eq!(s.session(&a.id, T0).unwrap().share, ShareStatus::OnlyHere);
        assert_eq!(
            s.join_refusal(&r.id, T0).unwrap().as_deref(),
            Some(refusal.as_str())
        );
        // Settling it again changes nothing.
        s.settle(join, UploadState::Refused, Some(&refusal), T0)
            .unwrap();
        // A new join ends the old refusal.
        s.start_join(&r.id, "t2", &[], T0).unwrap();
        assert_eq!(s.join_refusal(&r.id, T0).unwrap(), None);
    }
}
