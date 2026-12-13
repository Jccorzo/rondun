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
    /// Any other machine route: `{"route": name, "params": [...], "body": {...}}`, where `route`
    /// is a name in `api::ROUTES` and `params` fill the placeholders after `{team}` and
    /// `{repository}`.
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
    // Who asked: the core sends the request with it (`agent-sync-surface`), so the server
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
    Ok(())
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
}
