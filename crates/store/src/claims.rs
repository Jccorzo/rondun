//! Claims and leases (plan 01, 3.6): one session holds at most one item, one item has at most one
//! holder. `rules::claim` decides; the statements here run its decision with the old state in
//! the `WHERE`, and the unique indexes `claims_one_per_item` and `claims_one_per_session` make a
//! second holder impossible even if two writers disagreed.

use crate::error::word;
use crate::outbox;
use crate::repositories::RepositoryRow;
use crate::{Result, Store, new_id, sessions};
use api::requests::{PathRequest, PathsRequest};
use rules::actions::Surface;
use rules::claim::{
    ClaimMove, ClaimState, ClaimStatus, EditVerdict, Holder, PathMode, TakeFacts, TakeOutcome,
    claim_status, claim_step, edit_verdict, lease_length, renewed_until,
};
use rules::item::TrackerState;
use rules::repository::Home;
use rules::session::{SessionState, SessionStatus};
use rules::sql::{PATHS_OVERLAP, inline};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Row, Transaction, params};

/// A claim, read with its status now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimRow {
    pub id: String,
    pub item_id: String,
    pub session_id: String,
    pub state: ClaimState,
    pub status: ClaimStatus,
    pub lease_until: Millis,
    pub created_at: Millis,
    pub ended_at: Option<Millis>,
    pub paths_version: i64,
}

/// What taking an item did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    /// 201: a new claim.
    Created(ClaimRow),
    /// 200: the session already held it; the lease was renewed.
    AlreadyYours(ClaimRow),
}

impl Taken {
    pub fn claim(&self) -> &ClaimRow {
        match self {
            Taken::Created(c) | Taken::AlreadyYours(c) => c,
        }
    }
}

const COLUMNS: &str =
    "id, item_id, session_id, state, status, lease_until, created_at, ended_at, paths_version";

fn from_row(r: &Row<'_>) -> Result<ClaimRow> {
    Ok(ClaimRow {
        id: r.get(0)?,
        item_id: r.get(1)?,
        session_id: r.get(2)?,
        state: word(&r.get::<_, String>(3)?)?,
        status: word(&r.get::<_, String>(4)?)?,
        lease_until: Millis(r.get(5)?),
        created_at: Millis(r.get(6)?),
        ended_at: r.get::<_, Option<i64>>(7)?.map(Millis),
        paths_version: r.get(8)?,
    })
}

fn get(tx: &Transaction<'_>, id: &str) -> Result<ClaimRow> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM temp.claim_now WHERE id = ?1"
    ))?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(r) => from_row(r),
        None => Err(Refusal::new(Code::NotFound).into()),
    }
}

/// The item the session holds, if any.
pub(crate) fn held_item(tx: &Transaction<'_>, session: &str) -> Result<Option<String>> {
    Ok(tx
        .query_row(
            "SELECT item_id FROM claims WHERE session_id = ?1 AND state = 'held'",
            [session],
            |r| r.get(0),
        )
        .optional()?)
}

/// The item of the session's newest claim, when that claim ended only because its lease ran
/// out. `None` when the session never held an item, or released its last one, or lost it to a
/// takeover.
pub(crate) fn lapsed_item(tx: &Transaction<'_>, session: &str) -> Result<Option<String>> {
    let last: Option<(String, String)> = tx
        .query_row(
            "SELECT item_id, state FROM claims WHERE session_id = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match last {
        Some((item, state)) if word::<ClaimState>(&state)? == ClaimState::Expired => Some(item),
        _ => None,
    })
}

/// Renews the session's held claim: a renewal never shortens a lease. Works late, too, as long
/// as nobody took the item (`WHERE session_id = ? AND state = 'held'`).
pub(crate) fn renew(
    tx: &Transaction<'_>,
    session: &str,
    length: Millis,
    now: Millis,
) -> Result<()> {
    let current: Option<(String, i64)> = tx
        .query_row(
            "SELECT id, lease_until FROM claims WHERE session_id = ?1 AND state = 'held'",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((id, until)) = current {
        claim_step(
            ClaimState::Held,
            ClaimMove::Renew {
                by_its_session: true,
            },
        )?;
        let until = renewed_until(Millis(until), now, length);
        tx.execute(
            "UPDATE claims SET lease_until = max(lease_until, ?1)
             WHERE id = ?2 AND session_id = ?3 AND state = 'held'",
            params![until.0, id, session],
        )?;
    }
    Ok(())
}

/// Takes an item for a session, in the order of plan 01's `sync.claim`: the item, the session,
/// the session's other claim, the item's holder. Runs inside a write that holds the lock.
pub(crate) fn take(
    tx: &Transaction<'_>,
    item: &str,
    session: &str,
    claim_id: Option<&str>,
    surface: Surface,
    now: Millis,
) -> Result<Taken> {
    take_as(tx, item, session, claim_id, surface, now, Sent::AsClaim)
}

/// How a new claim of a team repository reaches the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    /// A `claim` row in the outbox.
    AsClaim,
    /// Inside the `takeover_accept` row the caller queues: no row of its own.
    ByTakeover,
}

/// [`take`], saying how the claim reaches the server.
pub(crate) fn take_as(
    tx: &Transaction<'_>,
    item: &str,
    session: &str,
    claim_id: Option<&str>,
    surface: Surface,
    now: Millis,
    sent: Sent,
) -> Result<Taken> {
    let (tracker, repository): (String, String) = tx
        .query_row(
            "SELECT tracker_state, repository_id FROM items WHERE id = ?1",
            [item],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| Refusal::with_message(Code::NotFound, "No such item."))?;
    let s = sessions::get(tx, session)?;
    if s.repository_id != repository {
        return Err(Refusal::with_message(
            Code::BadInput,
            "The session and the item are in different repositories.",
        )
        .into());
    }
    let other: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM claims WHERE session_id = ?1 AND state = 'held' AND item_id <> ?2)",
        params![session, item],
        |r| r.get(0),
    )?;
    let holder: Option<(String, String)> = tx
        .query_row(
            "SELECT session_id, status FROM temp.claim_now WHERE item_id = ?1 AND state = 'held'",
            [item],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let holder = holder
        .map(|(sid, status)| -> Result<Holder> {
            Ok(Holder {
                is_me: sid == session,
                status: word(&status)?,
            })
        })
        .transpose()?;
    let facts = TakeFacts {
        item_open: word::<TrackerState>(&tracker)? == TrackerState::Open,
        session: s.status,
        session_holds_other_item: other,
        holder,
    };
    let outcome = rules::claim::take(facts).map_err(|r| explain_taken(tx, item, r))?;
    let repo = crate::repositories::get(tx, &repository)?;
    let length = lease_length(s.state, s.attended, repo.lease, repo.idle_lease);
    match outcome {
        TakeOutcome::Created { end_expired_holder } => {
            if end_expired_holder {
                let next = claim_step(
                    ClaimState::Held,
                    ClaimMove::Expire {
                        status: ClaimStatus::Expired,
                    },
                )?;
                tx.execute(
                    "UPDATE claims SET state = ?1, ended_at = min(lease_until, ?2)
                     WHERE item_id = ?3 AND state = 'held' AND session_id <> ?4
                       AND id IN (SELECT id FROM temp.claim_now WHERE status = 'expired')",
                    params![next.as_str(), now.0, item, session],
                )?;
            }
            let id = claim_id.map(str::to_owned).unwrap_or_else(new_id);
            let n = tx.execute(
                "INSERT INTO claims (id, item_id, session_id, lease_until, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT DO NOTHING",
                params![id, item, session, (now + length).0, now.0],
            )?;
            if n != 1 {
                return Err(Refusal::new(Code::ItemTaken).into());
            }
            if repo.home != Home::Machine && sent == Sent::AsClaim {
                let body = serde_json::json!({
                    "item": item,
                    "session": session,
                });
                // About the item, so the item reads "waiting" until the team answers.
                outbox::enqueue_request(
                    tx,
                    &repository,
                    "claim",
                    &[&id],
                    &body,
                    item,
                    surface,
                    now,
                )?;
            }
            Ok(Taken::Created(get(tx, &id)?))
        }
        TakeOutcome::AlreadyYours => {
            renew(tx, session, length, now)?;
            let id: String = tx.query_row(
                "SELECT id FROM claims WHERE item_id = ?1 AND session_id = ?2 AND state = 'held'",
                params![item, session],
                |r| r.get(0),
            )?;
            Ok(Taken::AlreadyYours(get(tx, &id)?))
        }
    }
}

/// Names who holds the item, for an `item_taken` refusal.
fn explain_taken(tx: &Transaction<'_>, item: &str, r: Refusal) -> Refusal {
    if r.code != Code::ItemTaken {
        return r;
    }
    let who: Option<(String, String, i64)> = tx
        .query_row(
            "SELECT s.agent, s.id, c.lease_until FROM claims c JOIN sessions s ON s.id = c.session_id
             WHERE c.item_id = ?1 AND c.state = 'held'",
            [item],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    match who {
        Some((agent, session, _)) => {
            let handle = rules::session::handle(&session);
            let agent = agent
                .parse::<rules::session::Agent>()
                .map(|a| a.label().to_owned())
                .unwrap_or(agent);
            Refusal::with_message(
                Code::ItemTaken,
                format!("Another session holds this item: {agent} ({handle})."),
            )
        }
        None => r,
    }
}

/// Releases the session's held claim. A second release changes nothing.
pub(crate) fn release(
    tx: &Transaction<'_>,
    session: &str,
    surface: Surface,
    now: Millis,
) -> Result<Option<ClaimRow>> {
    let held: Option<String> = tx
        .query_row(
            "SELECT id FROM claims WHERE session_id = ?1 AND state = 'held'",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = held else {
        return Ok(None);
    };
    let next = claim_step(
        ClaimState::Held,
        ClaimMove::Release {
            by_its_session_or_person: true,
        },
    )?;
    let n = tx.execute(
        "UPDATE claims SET state = ?1, ended_at = ?2 WHERE id = ?3 AND session_id = ?4 AND state = 'held'",
        params![next.as_str(), now.0, id, session],
    )?;
    if n != 1 {
        return Err(Refusal::new(Code::Stale).into());
    }
    let row = get(tx, &id)?;
    let repo: String = tx.query_row(
        "SELECT repository_id FROM sessions WHERE id = ?1",
        [session],
        |r| r.get(0),
    )?;
    let home: String = tx.query_row(
        "SELECT home FROM repositories WHERE id = ?1",
        [&repo],
        |r| r.get(0),
    )?;
    if word::<Home>(&home)? != Home::Machine {
        let body = serde_json::json!({ "session": session });
        outbox::enqueue_request(
            tx,
            &repo,
            "claim_release",
            &[&id],
            &body,
            &row.item_id,
            surface,
            now,
        )?;
    }
    Ok(Some(row))
}

/// What teammates' sessions are on, from the copy of the team's board (plan 01, 2: "the check
/// before an edit reads that copy"): the paths their live claims hold and the files they
/// edited, with the copy's `as_of`. Sessions of this machine are left out: its own tables are
/// newer. A claim's word in the copy was the server's at `as_of`; it is evaluated again now
/// (`rules::claim::claim_status`), so a lease that ran out since doesn't count, however old the
/// copy is. Every line says how old the copy is.
struct TeamCopy {
    claimed: Vec<TeamPath>,
    touched: Vec<TeamTouch>,
    as_of: Millis,
}

struct TeamPath {
    path: String,
    mode: PathMode,
    who: String,
    title: Option<String>,
}

struct TeamTouch {
    path: String,
    at: Millis,
    who: String,
    title: Option<String>,
}

fn team_copy(tx: &Transaction<'_>, repo: &RepositoryRow, now: Millis) -> Result<Option<TeamCopy>> {
    if repo.home == Home::Machine {
        return Ok(None);
    }
    let copy: Option<(i64, String)> = tx
        .query_row(
            "SELECT as_of, board FROM team_copies WHERE repository_id = ?1",
            [&repo.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((as_of, board)) = copy else {
        return Ok(None);
    };
    let board: api::requests::Board = serde_json::from_str(&board)?;
    let local: std::collections::HashSet<String> = {
        let mut stmt = tx.prepare_cached("SELECT id FROM sessions WHERE repository_id = ?1")?;
        stmt.query_map([&repo.id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    let who = |person: &Option<api::PersonRef>,
               agent: &api::OpenWord<rules::session::Agent>,
               handle: &str| {
        let agent = agent
            .known()
            .map(|a| a.label().to_owned())
            .unwrap_or_else(|| "agent".to_owned());
        match person {
            Some(p) => format!("{}'s {agent} ({handle})", p.name),
            None => format!("a teammate's {agent} ({handle})"),
        }
    };
    let title_of = |item: Option<&api::ItemId>| {
        item.and_then(|id| board.items.iter().find(|i| &i.id == id))
            .map(|i| i.title.clone())
    };
    let mut claimed = Vec::new();
    for item in &board.items {
        let Some(h) = &item.holder else { continue };
        if local.contains(h.session.as_str()) {
            continue;
        }
        let session = match h.claim.known() {
            Some(ClaimStatus::Live) => SessionStatus::Working,
            Some(ClaimStatus::Paused) => SessionStatus::Paused,
            _ => continue,
        };
        let status = claim_status(ClaimState::Held, h.lease_until.0 > now.0, session);
        if !matches!(status, ClaimStatus::Live | ClaimStatus::Paused) {
            continue;
        }
        for p in &h.paths {
            claimed.push(TeamPath {
                path: p.path.clone(),
                // A mode this version doesn't know warns, and never refuses.
                mode: p.mode.known().unwrap_or(PathMode::Shared),
                who: who(&h.person, &h.agent, h.handle.as_str()),
                title: Some(item.title.clone()),
            });
        }
    }
    let mut touched = Vec::new();
    for v in &board.sessions {
        if local.contains(v.id.as_str()) {
            continue;
        }
        for t in &v.touched {
            touched.push(TeamTouch {
                path: t.path.clone(),
                at: Millis(t.at.0),
                who: who(&v.person, &v.agent, v.handle.as_str()),
                title: title_of(v.item.as_ref()),
            });
        }
    }
    Ok(Some(TeamCopy {
        claimed,
        touched,
        as_of: Millis(as_of),
    }))
}

/// "3 min ago", or "less than a minute ago".
fn ago(at: Millis, now: Millis) -> String {
    let minutes = (now.0 - at.0).max(0) / 60_000;
    if minutes == 0 {
        "less than a minute ago".to_owned()
    } else {
        format!("{minutes} min ago")
    }
}

/// The edit hook's verdict for `paths`, and the sentence that says who else is on them.
pub(crate) fn edit_check(
    tx: &Transaction<'_>,
    repo: &RepositoryRow,
    session: &str,
    paths: &[String],
    now: Millis,
) -> Result<(EditVerdict, Option<String>)> {
    let open: Vec<String> = SessionState::ALL
        .iter()
        .filter(|s| s.is_open())
        .map(|s| format!("'{}'", s.as_str()))
        .collect();
    let held = [ClaimStatus::Live, ClaimStatus::Paused]
        .iter()
        .map(|s| format!("'{}'", s.as_str()))
        .collect::<Vec<_>>()
        .join(",");
    let claimed_overlap = inline(&PATHS_OVERLAP, &["cp.path", "?3"]);
    let touched_overlap = inline(&PATHS_OVERLAP, &["t.path", "?3"]);
    let team = team_copy(tx, repo, now)?;
    let mut verdict = EditVerdict::Allow;
    let mut lines = Vec::new();
    for path in paths {
        // The strongest overlapping path of a teammate's claim, exclusive first, and the
        // teammate's latest edit of an overlapping file.
        let teammate = team
            .iter()
            .flat_map(|c| &c.claimed)
            .filter(|t| rules::claim::paths_overlap(&t.path, path))
            .max_by_key(|t| t.mode == PathMode::Exclusive);
        let teammate_edit = team
            .iter()
            .flat_map(|c| &c.touched)
            .filter(|t| rules::claim::paths_overlap(&t.path, path))
            .max_by_key(|t| t.at.0);
        let theirs: Option<(String, String, String, Option<String>)> = tx
            .query_row(
                &format!(
                    "SELECT cp.mode, s.agent, s.id, i.title FROM claim_paths cp
                       JOIN temp.claim_now c ON c.id = cp.claim_id
                       JOIN sessions s ON s.id = c.session_id
                       LEFT JOIN items i ON i.id = c.item_id
                     WHERE s.repository_id = ?1 AND c.session_id <> ?2 AND c.status IN ({held})
                       AND {claimed_overlap}
                     ORDER BY cp.mode = 'exclusive' DESC LIMIT 1"
                ),
                params![repo.id, session, path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let touched: Option<(String, String, i64, Option<String>)> = tx
            .query_row(
                &format!(
                    "SELECT s.agent, s.id, t.last_at,
                       (SELECT i.title FROM claims c JOIN items i ON i.id = c.item_id
                        WHERE c.session_id = s.id AND c.state = 'held')
                     FROM touches t JOIN sessions s ON s.id = t.session_id
                     WHERE s.repository_id = ?1 AND t.session_id <> ?2 AND s.state IN ({})
                       AND {touched_overlap}
                     ORDER BY t.last_at DESC LIMIT 1",
                    open.join(",")
                ),
                params![repo.id, session, path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let local_mode = theirs
            .as_ref()
            .map(|t| word::<PathMode>(&t.0))
            .transpose()?;
        let mode = [local_mode, teammate.map(|t| t.mode)]
            .into_iter()
            .flatten()
            .max_by_key(|m| *m == PathMode::Exclusive);
        let v = edit_verdict(
            repo.overlap,
            mode,
            touched.is_some() || teammate_edit.is_some(),
        );
        if rank(v) > rank(verdict) {
            verdict = v;
        }
        if v == EditVerdict::Allow {
            continue;
        }
        let label = |agent: &str| {
            agent
                .parse::<rules::session::Agent>()
                .map(|a| a.label().to_owned())
                .unwrap_or_else(|_| agent.to_owned())
        };
        let working_on = |title: &Option<String>| match title {
            Some(t) => format!(", working on \"{t}\""),
            None => String::new(),
        };
        let copy_age = team
            .as_ref()
            .map(|c| format!(" (the team's copy is from {})", ago(c.as_of, now)))
            .unwrap_or_default();
        if let Some(t) = teammate {
            lines.push(format!(
                "{path}: {} holds it ({}){}{copy_age}.",
                t.who,
                t.mode.as_str(),
                working_on(&t.title)
            ));
        } else if theirs.is_none()
            && let Some(t) = teammate_edit
        {
            lines.push(format!(
                "{path}: {} edited it {}{}{copy_age}.",
                t.who,
                ago(t.at, now),
                working_on(&t.title)
            ));
        }
        if let Some((mode, agent, session, title)) = &theirs {
            let handle = rules::session::handle(session);
            lines.push(format!(
                "{path}: another session holds it ({mode}): {} ({handle}){}.",
                label(agent),
                working_on(title)
            ));
        } else if teammate.is_none()
            && teammate_edit.is_none()
            && let Some((agent, session, last_at, title)) = &touched
        {
            let handle = rules::session::handle(session);
            let minutes = (now.0 - last_at).max(0) / 60_000;
            lines.push(format!(
                "{path}: another session edited it {} ago: {} ({handle}){}.",
                if minutes == 0 {
                    "less than a minute".to_owned()
                } else {
                    format!("{minutes} min")
                },
                label(agent),
                working_on(title)
            ));
        }
    }
    let reason = (!lines.is_empty()).then(|| {
        let head = if verdict == EditVerdict::Refuse {
            "rondun refused this edit."
        } else {
            "rondun: another session is on these files. Check before you change them."
        };
        format!("{head}\n{}", lines.join("\n"))
    });
    Ok((verdict, reason))
}

fn rank(v: EditVerdict) -> u8 {
    match v {
        EditVerdict::Allow => 0,
        EditVerdict::Warn => 1,
        EditVerdict::Refuse => 2,
    }
}

impl Store {
    /// Takes an item (by id) for a session (by id or handle), asked by `surface`. Refusals
    /// come from `rules::claim::take`: `item_taken` names the holder.
    pub fn claim(
        &mut self,
        item: &str,
        session: &str,
        claim_id: Option<&str>,
        surface: Surface,
        now: Millis,
    ) -> Result<Taken> {
        self.write(now, |tx| {
            let s = sessions::find(tx, session)?;
            take(tx, item, &s.id, claim_id, surface, now)
        })
    }

    /// Lets go of the item the session (by id or handle) holds, asked by `surface`. `None`: it
    /// held nothing.
    pub fn release(
        &mut self,
        session: &str,
        surface: Surface,
        now: Millis,
    ) -> Result<Option<ClaimRow>> {
        self.write(now, |tx| {
            let s = sessions::find(tx, session)?;
            release(tx, &s.id, surface, now)
        })
    }

    /// A claim with its status now.
    pub fn claim_row(&mut self, id: &str, now: Millis) -> Result<ClaimRow> {
        self.read(now, |tx| get(tx, id))
    }

    /// A desktop handoff still needs the team item when the local lease expired
    /// before the latest checkpoint. A release or takeover ends that association.
    pub fn continue_item(&mut self, session: &str, now: Millis) -> Result<Option<String>> {
        self.read(now, |tx| match held_item(tx, session)? {
            Some(id) => Ok(Some(id)),
            None => lapsed_item(tx, session),
        })
    }

    /// The claim the session holds, if any, with its status now.
    pub fn held_claim(&mut self, session: &str, now: Millis) -> Result<Option<ClaimRow>> {
        self.read(now, |tx| {
            let id: Option<String> = tx
                .query_row(
                    "SELECT id FROM claims WHERE session_id = ?1 AND state = 'held'",
                    [session],
                    |r| r.get(0),
                )
                .optional()?;
            id.map(|id| get(tx, &id)).transpose()
        })
    }

    /// The item of the last claim the session held between two times, whatever it holds now.
    pub fn item_held_between(
        &mut self,
        session: &str,
        from: Millis,
        until: Millis,
    ) -> Result<Option<String>> {
        self.read(Millis::ZERO, |tx| {
            Ok(tx
                .prepare_cached(
                    "SELECT item_id FROM claims WHERE session_id = ?1 AND created_at < ?3
                       AND (ended_at IS NULL OR ended_at >= ?2)
                     ORDER BY created_at DESC, rowid DESC LIMIT 1",
                )?
                .query_row(params![session, from.0, until.0], |r| r.get(0))
                .optional()?)
        })
    }

    /// Declares the paths of the session's claim, whole, with the version it saw: two sessions
    /// can't both hold a path exclusively (`path_held`); an old version is `stale`. In a team
    /// repository the `claim_paths` request goes in the outbox in the same write, so the paths
    /// are never kept here without the request that shares them.
    pub fn set_paths(
        &mut self,
        session: &str,
        paths: &[(String, PathMode)],
        seen_version: i64,
        surface: Surface,
        now: Millis,
    ) -> Result<ClaimRow> {
        self.write(now, |tx| {
            let s = sessions::find(tx, session)?;
            if !s.status.may_write() {
                return Err(Refusal::new(Code::SessionOver).into());
            }
            let (claim, version): (String, i64) = tx
                .query_row(
                    "SELECT id, paths_version FROM claims WHERE session_id = ?1 AND state = 'held'",
                    [&s.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| Refusal::with_message(Code::WrongState, "This session holds no item."))?;
            rules::refusal::check_version(seen_version, version)?;
            let overlap = inline(&PATHS_OVERLAP, &["cp.path", "?3"]);
            for (path, mode) in paths {
                rules::claim::check_claim_path(path)?;
                let theirs: Option<String> = tx
                    .query_row(
                        &format!(
                            "SELECT cp.mode FROM claim_paths cp JOIN temp.claim_now c ON c.id = cp.claim_id
                             JOIN sessions s ON s.id = c.session_id
                             WHERE s.repository_id = ?1 AND c.id <> ?2 AND c.status IN ('live','paused')
                               AND {overlap} ORDER BY cp.mode = 'exclusive' DESC LIMIT 1"
                        ),
                        params![s.repository_id, claim, path],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(theirs) = theirs {
                    rules::claim::declare_path(*mode, word(&theirs)?)?;
                }
            }
            let n = tx.execute(
                "UPDATE claims SET paths_version = paths_version + 1
                 WHERE id = ?1 AND state = 'held' AND paths_version = ?2",
                params![claim, seen_version],
            )?;
            if n != 1 {
                return Err(Refusal::new(Code::Stale).into());
            }
            tx.execute("DELETE FROM claim_paths WHERE claim_id = ?1", [&claim])?;
            for (path, mode) in paths {
                tx.execute(
                    "INSERT INTO claim_paths (claim_id, path, mode) VALUES (?1, ?2, ?3)
                     ON CONFLICT (claim_id, path) DO UPDATE SET mode = excluded.mode",
                    params![claim, path, mode.as_str()],
                )?;
            }
            let repo = crate::repositories::get(tx, &s.repository_id)?;
            if repo.home != Home::Machine {
                // The team decides too: the same request, sent when the core reaches it.
                let body = PathsRequest {
                    session: api::SessionId::new(&s.id),
                    paths: paths
                        .iter()
                        .map(|(path, mode)| PathRequest {
                            path: path.clone(),
                            mode: (*mode).into(),
                        })
                        .collect(),
                    seen_version,
                };
                outbox::enqueue_request(
                    tx,
                    &s.repository_id,
                    "claim_paths",
                    &[&claim],
                    &serde_json::to_value(&body)?,
                    &claim,
                    surface,
                    now,
                )?;
            }
            get(tx, &claim)
        })
    }

    /// Tidies up: held claims whose status reads `expired` become `expired`. Nothing depends on
    /// it, since status is computed on read; it only keeps the table short. Returns how many.
    pub fn sweep_claims(&mut self, now: Millis) -> Result<usize> {
        self.write(now, |tx| {
            let next = claim_step(
                ClaimState::Held,
                ClaimMove::Expire {
                    status: ClaimStatus::Expired,
                },
            )?;
            Ok(tx.execute(
                "UPDATE claims SET state = ?1, ended_at = min(lease_until, ?2)
                 WHERE state = 'held' AND id IN (SELECT id FROM temp.claim_now WHERE status = 'expired')",
                params![next.as_str(), now.0],
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::session::HookEvent;

    fn two_sessions(s: &mut Store) -> (String, String, String) {
        let a = s
            .apply_event(&event(HookEvent::Start, 1), T0)
            .unwrap()
            .session
            .unwrap();
        let mut e = event(HookEvent::Start, 2);
        e.external_id = "conv-2".into();
        let b = s.apply_event(&e, T0).unwrap().session.unwrap();
        let item = s.add_issue(&a.repository_id, 42, "Login page", T0).unwrap();
        (a.id, b.id, item)
    }

    #[test]
    fn one_holder_and_the_second_hears_who() {
        let mut s = store();
        let (a, b, item) = two_sessions(&mut s);
        assert!(matches!(
            s.claim(&item, &a, None, rules::actions::Surface::Agent, T0)
                .unwrap(),
            Taken::Created(_)
        ));
        assert!(matches!(
            s.claim(&item, &a, None, rules::actions::Surface::Agent, T0)
                .unwrap(),
            Taken::AlreadyYours(_)
        ));
        let err = s
            .claim(&item, &b, None, rules::actions::Surface::Agent, T0)
            .unwrap_err();
        assert_eq!(err.code(), Some(Code::ItemTaken));
        assert!(err.to_string().contains("Claude Code"), "{err}");
    }

    #[test]
    fn an_expired_lease_lets_another_take_the_item() {
        let mut s = store();
        let (a, b, item) = two_sessions(&mut s);
        s.claim(&item, &a, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        let later = T0 + rules::repository::LEASE_DEFAULT + Millis::SECOND;
        assert_eq!(
            s.held_claim(&a, later).unwrap().unwrap().status,
            ClaimStatus::Expired
        );
        let Taken::Created(c) = s
            .claim(&item, &b, None, rules::actions::Surface::Agent, later)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(c.status, ClaimStatus::Live);
        // The old one ended when its lease did, not when it was noticed.
        let old: (String, i64) = s
            .conn()
            .query_row(
                "SELECT state, ended_at FROM claims WHERE session_id = ?1",
                [&a],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(old.0, "expired");
        assert_eq!(old.1, (T0 + rules::repository::LEASE_DEFAULT).0);
    }

    #[test]
    fn a_late_renewal_works_if_nobody_took_the_item() {
        let mut s = store();
        let (a, _b, item) = two_sessions(&mut s);
        s.claim(&item, &a, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        let later = T0 + Millis::hours(1);
        let mut e = event(HookEvent::Prompt, 10);
        e.at = later.0;
        s.apply_event(&e, later).unwrap();
        let c = s.held_claim(&a, later).unwrap().unwrap();
        assert_eq!(c.status, ClaimStatus::Live);
        assert!(c.lease_until > later);
    }

    #[test]
    fn a_session_holds_one_item() {
        let mut s = store();
        let (a, _b, item) = two_sessions(&mut s);
        let repo = s.session(&a, T0).unwrap().repository_id;
        let other = s.add_issue(&repo, 43, "Other", T0).unwrap();
        s.claim(&item, &a, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        assert_eq!(
            s.claim(&other, &a, None, rules::actions::Surface::Agent, T0)
                .unwrap_err()
                .code(),
            Some(Code::SessionBusy)
        );
        s.release(&a, rules::actions::Surface::Agent, T0)
            .unwrap()
            .unwrap();
        assert_eq!(
            s.release(&a, rules::actions::Surface::Agent, T0).unwrap(),
            None
        );
        assert!(
            s.claim(&other, &a, None, rules::actions::Surface::Agent, T0)
                .is_ok()
        );
    }

    /// Two dots inside a name are not the folder above: such a path is claimed like any other.
    #[test]
    fn a_path_with_dots_inside_a_name_is_claimed() {
        let mut s = store();
        let (a, _, item) = two_sessions(&mut s);
        let ca = s
            .claim(&item, &a, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        let path = "app/[...slug]/page.tsx";
        s.set_paths(
            &a,
            &[(path.into(), PathMode::Exclusive)],
            ca.claim().paths_version,
            rules::actions::Surface::Agent,
            T0,
        )
        .unwrap();
        let stored: String = s
            .conn()
            .query_row("SELECT path FROM claim_paths", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, path);
        let refused = s.set_paths(
            &a,
            &[("app/../secret".into(), PathMode::Shared)],
            ca.claim().paths_version + 1,
            rules::actions::Surface::Agent,
            T0,
        );
        assert!(matches!(refused, Err(crate::StoreError::Refused(r)) if r.code == Code::BadInput));
    }

    #[test]
    fn exclusive_paths_are_refused_to_a_second_claim() {
        let mut s = store();
        let (a, b, item) = two_sessions(&mut s);
        let repo = s.session(&a, T0).unwrap().repository_id;
        let other = s.add_issue(&repo, 43, "Other", T0).unwrap();
        let ca = s
            .claim(&item, &a, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        s.claim(&other, &b, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        s.set_paths(
            &a,
            &[("src/".into(), PathMode::Exclusive)],
            ca.claim().paths_version,
            rules::actions::Surface::Agent,
            T0,
        )
        .unwrap();
        let cb = s.held_claim(&b, T0).unwrap().unwrap();
        let err = s
            .set_paths(
                &b,
                &[("src/a.rs".into(), PathMode::Exclusive)],
                cb.paths_version,
                rules::actions::Surface::Agent,
                T0,
            )
            .unwrap_err();
        assert_eq!(err.code(), Some(Code::PathHeld));
        // Shared is fine; an old version is stale.
        s.set_paths(
            &b,
            &[("src/a.rs".into(), PathMode::Shared)],
            cb.paths_version,
            rules::actions::Surface::Agent,
            T0,
        )
        .unwrap();
        let err = s
            .set_paths(
                &b,
                &[("src/a.rs".into(), PathMode::Shared)],
                cb.paths_version,
                rules::actions::Surface::Agent,
                T0,
            )
            .unwrap_err();
        assert_eq!(err.code(), Some(Code::Stale));
        // The edit check warns about the exclusive folder.
        let mut e = event(HookEvent::BeforeEdit, 5);
        e.external_id = "conv-2".into();
        e.paths = vec!["src/b.rs".into()];
        let answer = s.apply_event(&e, T0).unwrap();
        assert_eq!(answer.verdict, Some(EditVerdict::Warn));
        // A bad path is refused before anything is written.
        let err = s
            .set_paths(
                &a,
                &[("../x".into(), PathMode::Shared)],
                2,
                rules::actions::Surface::Agent,
                T0,
            )
            .unwrap_err();
        assert_eq!(err.code(), Some(Code::BadInput));
    }

    #[test]
    fn an_item_taken_in_a_team_repository_waits_for_the_team() {
        use rules::repository::{HomeMove, ShareStatus, UploadState};
        let mut s = store();
        let (a, _b, item) = two_sessions(&mut s);
        let repo = s.session(&a, T0).unwrap().repository_id;
        s.move_home(&repo, HomeMove::ConfirmJoin, Some(("t", "tr")), T0)
            .unwrap();
        s.move_home(
            &repo,
            HomeMove::JoinAnswered {
                pending_from_join: 0,
            },
            None,
            T0,
        )
        .unwrap();
        s.claim(&item, &a, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        assert_eq!(s.item(&item, T0).unwrap().share, ShareStatus::Waiting);
        let row = s.pending(&repo, 10, T0).unwrap().pop().unwrap();
        s.settle(row.seq, UploadState::Accepted, None, T0).unwrap();
        assert_eq!(s.item(&item, T0).unwrap().share, ShareStatus::Shared);
    }

    fn make_team(s: &mut Store, repo: &str) {
        use rules::repository::HomeMove;
        s.move_home(repo, HomeMove::ConfirmJoin, Some(("t", "tr")), T0)
            .unwrap();
        s.move_home(
            repo,
            HomeMove::JoinAnswered {
                pending_from_join: 0,
            },
            None,
            T0,
        )
        .unwrap();
    }

    /// The paths of a team claim and the request that shares them are one write. Before, the
    /// core queued `claim_paths` in a second write, and a crash between the two left the paths
    /// only on this machine: here the store returns, nothing else runs, and the row must be there.
    #[test]
    fn team_paths_are_queued_in_the_same_write() {
        let mut s = store();
        let (a, _b, item) = two_sessions(&mut s);
        let repo = s.session(&a, T0).unwrap().repository_id;
        make_team(&mut s, &repo);
        let c = s
            .claim(&item, &a, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        let claim = c.claim().id.clone();
        s.set_paths(
            &a,
            &[("src/".into(), PathMode::Exclusive)],
            c.claim().paths_version,
            rules::actions::Surface::Agent,
            T0,
        )
        .unwrap();
        // The process stops here: no second write.
        let rows = s.pending(&repo, 10, T0).unwrap();
        let row = rows
            .iter()
            .find(|r| r.body["route"] == "claim_paths")
            .expect("claim_paths queued with the paths");
        assert_eq!(row.entity, claim);
        assert_eq!(row.body["params"], serde_json::json!([claim]));
        let body: PathsRequest = serde_json::from_value(row.body["body"].clone()).unwrap();
        assert_eq!(body.session.as_str(), a);
        assert_eq!(body.seen_version, c.claim().paths_version);
        assert_eq!(body.paths[0].path, "src/");
        assert_eq!(body.paths[0].mode.0, PathMode::Exclusive);
    }

    /// The other half of one write: when the outbox row can't be written, the paths aren't kept.
    #[test]
    fn paths_are_not_kept_when_their_request_cannot_be_queued() {
        let mut s = store();
        let (a, _b, item) = two_sessions(&mut s);
        let repo = s.session(&a, T0).unwrap().repository_id;
        make_team(&mut s, &repo);
        let c = s
            .claim(&item, &a, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        s.conn()
            .execute_batch(
                "CREATE TEMP TRIGGER no_outbox BEFORE INSERT ON main.outbox
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            )
            .unwrap();
        assert!(
            s.set_paths(
                &a,
                &[("src/".into(), PathMode::Exclusive)],
                c.claim().paths_version,
                rules::actions::Surface::Agent,
                T0,
            )
            .is_err()
        );
        s.conn()
            .execute_batch("DROP TRIGGER temp.no_outbox")
            .unwrap();
        let after = s.held_claim(&a, T0).unwrap().unwrap();
        assert_eq!(after.paths_version, c.claim().paths_version);
        let n: i64 = s
            .conn()
            .query_row("SELECT count(*) FROM claim_paths", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn the_sweep_only_tidies() {
        let mut s = store();
        let (a, _b, item) = two_sessions(&mut s);
        s.claim(&item, &a, None, rules::actions::Surface::Agent, T0)
            .unwrap();
        assert_eq!(s.sweep_claims(T0).unwrap(), 0);
        let later = T0 + Millis::hours(3);
        assert_eq!(s.sweep_claims(later).unwrap(), 1);
        assert_eq!(s.held_claim(&a, later).unwrap(), None);
    }
}
