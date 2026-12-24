//! The links between sessions that the team's server knows (`session_links` has what the person
//! said on this machine about its own sessions): what this machine tells the server, what the team's
//! boards list, and the links with an end on another machine. Two machines have two clocks and
//! no common event numbers, so here a mark is the time of the work.

use crate::outbox::{self, OutboxKind};
use crate::session_links::{
    self, LinkSaid, Near, end, hide_stop, link_at, near_of, newest, newest_here, run_of, run_there,
    taken_over,
};
use crate::{Result, SessionRow, Store, machine, new_id, sessions};
use api::requests::{Board, SessionLinkPut};
use api::views::{LinkEnd, RepositoryRef, SessionLink, SessionView, TeamLink};
use api::{ErrorBody, ProjectFileId, SessionId, Time, Word};
use rules::actions::{Actor, Surface, session_link_actions};
use rules::people::Role;
use rules::repository::UploadState;
use rules::session::{Agent, SessionWord};
use rules::session_link::{self as link, LinkState};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};
use std::cmp::Reverse;
use std::collections::HashSet;

/// The route that tells the server of a link.
const ROUTE: &str = "session_link";
/// Whether the saved copy of a team's board (`team_copies`) says what links there are: not when
/// an older server sent it, or an older core saved it.
const LISTS_LINKS: &str = "json_type(board, '$.links') = 'array'";
/// The most links of the team read at once, the newest stop first.
const LINKS_LIMIT: i64 = 500;
/// The most sessions of other machines the person chooses from.
const CANDIDATES_LIMIT: usize = 200;

/// A link the team's boards list with an end that is not a session of this machine, or one the
/// person made here with such an end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamLinkRow {
    /// The link as the board shows it.
    pub view: SessionLink,
    /// Its ends that are sessions of this machine, as they are now.
    pub from: Option<SessionRow>,
    pub to: Option<SessionRow>,
    /// Both are the signed-in person's.
    pub mine: bool,
    /// `rules::session_link::is_current`, now for a session of this machine: it may have worked
    /// since the server answered.
    pub current: bool,
}

/// A session of the signed-in person on another of their machines, as the team's board had it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSession {
    /// Its repository, by the id it has here.
    pub repository_id: String,
    /// The same one, as the board names it.
    pub repository: RepositoryRef,
    pub view: SessionView,
    pub agent: Agent,
    pub worked_at: Millis,
}

/// A session of another machine that the person may choose in the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteCandidate {
    pub other: RemoteSession,
    pub near: Near,
    /// The last work of the link's source.
    pub stopped_at: Millis,
}

/// Whether the repository of `s` is in a team, and the team's server was told of the session:
/// the join carried it, or an event of it was queued since.
fn known(s: &str) -> String {
    format!(
        "({} AND coalesce(
           (SELECT j.carried FROM join_sessions j WHERE j.session_id = {s}.id),
           EXISTS (SELECT 1 FROM outbox o
             WHERE o.entity = {s}.id AND o.kind = 'change' AND o.upload <> 'refused'
               AND {TO_THIS_TEAM})))",
        in_team(s)
    )
}

/// Whether the row `o` of the outbox is for the team that its repository is in now, and not from
/// before its last join.
const TO_THIS_TEAM: &str = "o.seq > coalesce((SELECT max(j.seq) FROM outbox j
    WHERE j.repository_id = o.repository_id AND j.kind = 'join'), 0)";

fn in_team(s: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM repositories r
                 WHERE r.id = {s}.repository_id AND r.home = 'team')"
    )
}

/// Whether a join left `s` behind: the team never hears of it.
fn left_behind(s: &str) -> String {
    format!("EXISTS (SELECT 1 FROM join_sessions j WHERE j.session_id = {s}.id AND j.carried = 0)")
}

fn is_known(tx: &Transaction<'_>, s: &SessionRow) -> Result<bool> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {} FROM sessions s WHERE s.id = ?1",
        known("s")
    ))?;
    Ok(stmt.query_row([&s.id], |r| r.get(0))?)
}

/// What the outbox calls a link. Never a session's id: how much of a session the team has is
/// read from the newest row about it.
fn entity(from: &str, to: &str, stopped_at: Millis) -> String {
    format!("link:{from}:{to}:{}", stopped_at.0)
}

/// [`entity`] of a row of `team_links` or `session_links`, in SQL.
const ENTITY: &str = "'link:' || from_session || ':' || to_session || ':' || from_at";

fn is_waiting(tx: &Transaction<'_>, entity: &str) -> Result<bool> {
    Ok(tx
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM outbox WHERE entity = ?1 AND upload = 'pending')",
        )?
        .query_row([entity], |r| r.get(0))?)
}

/// Whether the server of the repository's team knows links, by its last board: only then may a
/// request to it name them.
pub(crate) fn server_knows_links(tx: &Transaction<'_>, repository: &str) -> Result<bool> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM team_copies WHERE repository_id = ?1 AND {LISTS_LINKS})"
    );
    Ok(tx
        .prepare_cached(&sql)?
        .query_row([repository], |r| r.get(0))?)
}

/// Queues for the server what the person said about a pair of this machine's sessions, once:
/// when both are in a team, no join left one behind, the server knows the one that stopped, and
/// its answers have links (an older server knows none, so they wait). A link taken back is
/// queued when the server has it, whatever a join did since. One that stands is queued once more
/// when the team has its plan by now, or has it under another id. How many were queued.
pub(crate) fn queue(tx: &Transaction<'_>) -> Result<usize> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT l.rowid, f.repository_id, l.from_session, l.to_session, l.from_at,
                -- The one that stopped may have worked past the link before a join, and the
                -- server has no time of that work.
                coalesce(l.back_at, (SELECT {back_at} FROM sessions n
                  WHERE {same_run} AND {mark} >= l.to_mark ORDER BY n.generation DESC LIMIT 1)),
                l.state, l.at,
                -- The work of the other one when the person said it, or when this one worked
                -- again.
                coalesce((SELECT e.other_at FROM earlier_stops e
                    WHERE l.back_at IS NOT NULL AND e.session_id = l.from_session
                      AND e.mark = l.from_mark AND e.other_session = l.to_session),
                  min({worked_at}, l.at)),
                {plan}
         FROM session_links l
         JOIN sessions f ON f.id = l.from_session
         JOIN sessions t ON t.id = l.to_session
         WHERE CASE l.state
                 WHEN 'linked' THEN {known} AND {to_in_team} AND NOT {to_left}
                   AND (l.sent IS NOT 'linked'
                     OR ({plan} IS NOT NULL AND l.sent_plan IS NOT {plan}))
                 ELSE l.sent IS 'linked' AND {in_team} END
           AND EXISTS (SELECT 1 FROM team_copies c WHERE c.repository_id = f.repository_id
                         AND {LISTS_LINKS})
         ORDER BY l.at, l.rowid",
        plan = plan_in_team("l.plan_file"),
        worked_at = session_links::worked_at("t"),
        to_in_team = in_team("t"),
        to_left = left_behind("t"),
        known = known("f"),
        in_team = in_team("f"),
        back_at = session_links::worked_at("n"),
        same_run = session_links::same_run("n", "f"),
        mark = session_links::mark("n"),
    ))?;
    let waiting = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                Time(r.get(4)?),
                r.get::<_, Option<i64>>(5)?.map(Time),
                r.get::<_, String>(6)?,
                Millis(r.get(7)?),
                Time(r.get(8)?),
                r.get::<_, Option<String>>(9)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let queued = waiting.len();
    for (row, repository, from, to, stopped_at, back_at, state, said_at, to_worked_at, plan) in
        waiting
    {
        let put = SessionLinkPut {
            stopped_at,
            to_worked_at,
            back_at,
            state: Word(crate::error::word(&state)?),
            plan: plan.as_deref().map(ProjectFileId::new),
            said_at: Some(said_at.into()),
        };
        enqueue(tx, &repository, None, &from, &to, &put, said_at)?;
        tx.execute(
            "UPDATE session_links SET sent = state, sent_plan = ?2 WHERE rowid = ?1",
            params![row, plan],
        )?;
    }
    Ok(queued)
}

/// Queues what the person said about a pair. `named`: the repository of `from`, when it is
/// another one than `repository`, whose outbox it waits in: one that isn't here has none.
/// `said_at`: when they said it.
fn enqueue(
    tx: &Transaction<'_>,
    repository: &str,
    named: Option<&RepositoryRef>,
    from: &str,
    to: &str,
    put: &SessionLinkPut,
    said_at: Millis,
) -> Result<()> {
    let body = serde_json::json!({
        "route": ROUTE,
        "params": [from, to],
        "body": put,
        "surface": Surface::App.as_str(),
        "repository": named,
    });
    outbox::enqueue(
        tx,
        repository,
        OutboxKind::Request,
        &new_id(),
        &entity(from, to, put.stopped_at.into()),
        &body,
        false,
        said_at,
    )?;
    Ok(())
}

/// Takes what the team's board of `repository` says about links. A pair of this machine's
/// sessions that the person linked here keeps its row, with the state that the server has; the
/// others are the repository's rows of `team_links`. What the person said here and the server
/// doesn't know yet stands. An older server's board says nothing about links.
pub(crate) fn take_from_board(tx: &Transaction<'_>, repository: &str, board: &Board) -> Result<()> {
    let Some(listed) = &board.links else {
        return Ok(());
    };
    // What waits for the server stays. So does, for `drop_unlisted`, a link that was made here and
    // that the server didn't refuse.
    tx.execute(
        &format!(
            "DELETE FROM team_links WHERE rowid IN (
               SELECT rowid FROM (SELECT l.rowid, l.sent, l.state,
                   (SELECT o.upload FROM outbox o WHERE o.entity = {ENTITY}
                    ORDER BY o.seq DESC LIMIT 1) AS upload
                 FROM team_links l WHERE l.repository_id = ?1)
               WHERE upload IS NOT 'pending'
                 AND (sent IS NOT 'linked' OR state <> 'linked' OR upload IS 'refused'))"
        ),
        [repository],
    )?;
    for l in listed {
        // A state of a newer server: this version can't show it.
        let Some(state) = l.state.known() else {
            continue;
        };
        if state == LinkState::Linked {
            end_earlier(tx, l)?;
        }
        if !take_own(tx, l, state)? {
            keep(tx, repository, l, state)?;
        }
    }
    drop_unlisted(tx, repository, board.server_time.into(), listed)
}

/// One stop has one link, so this listed one ends those of its stop that were made here before it.
/// The board may not say so itself: it lists none with a session the server doesn't know yet, and
/// none said too long ago.
fn end_earlier(tx: &Transaction<'_>, l: &TeamLink) -> Result<()> {
    let its = params![
        l.link.from.session.as_str(),
        l.link.to.session.as_str(),
        l.link.stopped_at.0,
        l.said_at.0
    ];
    let earlier = format!(
        "state = 'linked' AND from_at = ?3 AND at < ?4 AND to_session NOT IN {}
         AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.entity = {ENTITY} AND o.upload = 'pending')",
        run_there("?2")
    );
    tx.execute(
        &format!(
            "DELETE FROM team_links WHERE sent = 'linked' AND {earlier} AND {}",
            may_be("from_session", "?1")
        ),
        its,
    )?;
    tx.execute(
        &format!(
            "UPDATE session_links SET state = 'dismissed', at = ?4, sent = 'dismissed'
             WHERE {earlier} AND from_session IN {}",
            run_there("?1")
        ),
        its,
    )?;
    Ok(())
}

/// Drops the links made here that the server was told of and doesn't list. It names a link by the
/// newest sessions of its conversations, so one closed and opened again has another row now. One
/// said too long ago for a board stays, as this machine's own links do.
fn drop_unlisted(
    tx: &Transaction<'_>,
    repository: &str,
    now: Millis,
    listed: &[TeamLink],
) -> Result<()> {
    let made_here = tx
        .prepare_cached(&format!(
            "SELECT rowid, from_session, to_session, from_at, at,
                    -- The server lists none before it knows both sessions.
                    EXISTS (SELECT 1 FROM outbox o
                            WHERE o.entity = to_session AND o.upload = 'pending')
             FROM team_links WHERE repository_id = ?1 AND sent = 'linked' AND state = 'linked'
               AND NOT EXISTS (SELECT 1 FROM outbox o
                               WHERE o.entity = {ENTITY} AND o.upload = 'pending')"
        ))?
        .query_map([repository], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, bool>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (row, from, to, stopped_at, at, waits) in made_here {
        let is_it = |l: &TeamLink| {
            let ends = (l.link.from.session.as_str(), l.link.to.session.as_str());
            ends == (from.as_str(), to.as_str()) && l.link.stopped_at.0 == stopped_at
        };
        if listed.iter().any(is_it) {
            continue;
        }
        let of_the_stop = format!(
            "repository_id = ?1 AND rowid <> ?2 AND from_at = ?3 AND {} AND {}",
            may_be("from_session", "?4"),
            may_be("to_session", "?5")
        );
        let its = params![repository, row, stopped_at, from, to];
        let is_named_anew: bool = tx
            .prepare_cached(&format!(
                "SELECT EXISTS (SELECT 1 FROM team_links WHERE {of_the_stop})"
            ))?
            .query_row(its, |r| r.get(0))?;
        let may_be_too_old =
            !(Millis(at) + link::LISTED_FOR).is_after(now) || listed.len() as i64 >= LINKS_LIMIT;
        if !is_named_anew && (waits || may_be_too_old) {
            continue;
        }
        // Said here, whatever the board calls its sessions now.
        tx.execute(
            &format!(
                "UPDATE team_links SET sent = 'linked'
                 WHERE {of_the_stop} AND state = 'linked' AND at = ?6"
            ),
            params![repository, row, stopped_at, from, to, at],
        )?;
        tx.execute("DELETE FROM team_links WHERE rowid = ?1", [row])?;
    }
    Ok(())
}

/// Whether the session in the column `named` may be what the server calls the conversation of the
/// one in the parameter `id` now. This machine knows the conversations of its own sessions; one of
/// another machine may be any that isn't here.
fn may_be(named: &str, id: &str) -> String {
    format!(
        "({named} IN {} OR NOT EXISTS (SELECT 1 FROM sessions WHERE id IN ({named}, {id})))",
        run_there(id)
    )
}

/// The server answered a row of the outbox about a link: this machine reads its board again, also
/// when nothing else changed there. A link that was refused, or that a later word had already
/// overruled, moves no feed.
pub(crate) fn answered(tx: &Transaction<'_>, seq: i64) -> Result<()> {
    tx.execute(
        "UPDATE team_copies SET last_seq = last_seq - 1
         WHERE last_seq > 0 AND repository_id =
           (SELECT repository_id FROM outbox WHERE seq = ?1 AND entity LIKE 'link:%')",
        [seq],
    )?;
    Ok(())
}

/// The state the server has for a pair of this machine's sessions that has a row in
/// `session_links`. `false`: it has none.
fn take_own(tx: &Transaction<'_>, l: &TeamLink, state: LinkState) -> Result<bool> {
    let said_at = l.said_at.0;
    let row = tx
        .prepare_cached(&format!(
            "SELECT rowid, from_session, from_mark, to_session, at, sent IS NOT state
             FROM session_links
             WHERE from_at = ?3 AND from_session IN {} AND to_session IN {}
             -- One of the run comes before one from before a takeover the server doesn't know.
             ORDER BY from_session IN {} AND to_session IN {} DESC, at DESC LIMIT 1",
            run_there("?1"),
            run_there("?2"),
            run_of("?1"),
            run_of("?2")
        ))?
        .query_row(
            params![
                l.link.from.session.as_str(),
                l.link.to.session.as_str(),
                l.link.stopped_at.0
            ],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((row, from, mark, to, at, unsent)) = row else {
        return Ok(false);
    };
    let stopped_at = Millis(l.link.stopped_at.0);
    if is_waiting(tx, &entity(&from, &to, stopped_at))? {
        return Ok(true);
    }
    if unsent && !link::said_wins(Some(Millis(at)), Millis(said_at)) {
        // The person said something else here since: that goes to the server next.
        tx.execute(
            "UPDATE session_links SET sent = ?2 WHERE rowid = ?1",
            params![row, state.as_str()],
        )?;
        return Ok(true);
    }
    if state == LinkState::Linked {
        // One link stands for each stop. The person made another one here since the listed one.
        let stands: bool = tx
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM session_links
                 WHERE from_session = ?1 AND from_mark = ?2 AND state = 'linked' AND rowid <> ?3)",
            )?
            .query_row(params![from, mark, row], |r| r.get(0))?;
        if stands {
            return Ok(true);
        }
    }
    set_own(tx, row, state, said_at)?;
    Ok(true)
}

fn set_own(tx: &Transaction<'_>, row: i64, state: LinkState, said_at: i64) -> Result<()> {
    tx.execute(
        "UPDATE session_links SET state = ?2, at = ?3, sent = ?2 WHERE rowid = ?1",
        params![row, state.as_str(), said_at],
    )?;
    Ok(())
}

/// Keeps a link of the board of `repository`, unless something the person said here about it
/// still waits: maybe of earlier sessions of its conversations, one of which is here.
fn keep(tx: &Transaction<'_>, repository: &str, l: &TeamLink, state: LinkState) -> Result<()> {
    let (from, to) = (l.link.from.session.as_str(), l.link.to.session.as_str());
    let stopped_at = Millis(l.link.stopped_at.0);
    let waits: bool = tx
        .prepare_cached(&format!(
            "SELECT EXISTS (SELECT 1 FROM team_links
               WHERE from_at = ?3 AND (from_session IN {} OR to_session IN {})
                 AND EXISTS (SELECT 1 FROM outbox o
                             WHERE o.entity = {ENTITY} AND o.upload = 'pending'))",
            run_of("?1"),
            run_of("?2")
        ))?
        .query_row(params![from, to, stopped_at.0], |r| r.get(0))?;
    if waits {
        return Ok(());
    }
    tx.prepare_cached(
        "INSERT INTO team_links (repository_id, from_session, to_session, from_at, to_at, state,
                                 at, view)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (repository_id, from_session, from_at, to_session) DO UPDATE
           SET to_at = excluded.to_at, state = excluded.state, at = excluded.at,
               view = excluded.view",
    )?
    .execute(params![
        repository,
        from,
        to,
        stopped_at.0,
        l.to_worked_at.0,
        state.as_str(),
        l.said_at.0,
        serde_json::to_string(&l.link)?
    ])?;
    // The board of the other repository may be from before.
    tx.execute(
        &format!(
            "UPDATE team_links SET state = ?4, at = ?5 WHERE {} AND at < ?5",
            of_the_pair()
        ),
        params![from, to, stopped_at.0, state.as_str(), l.said_at.0],
    )?;
    Ok(())
}

/// A repository left its team: the team's links go with the other copies, and a join later tells
/// the server of the person's own links again. What still waits is never sent: a later join may
/// leave its sessions behind. Nor is a link that waits in another repository's outbox and names a
/// session of this one; that it was taken back is.
pub(crate) fn clear(tx: &Transaction<'_>, repository: &str) -> Result<()> {
    let waiting = tx
        .prepare_cached(
            "SELECT o.seq, o.repository_id, o.entity FROM outbox o
             WHERE o.upload = 'pending' AND o.entity LIKE 'link:%'
               AND (o.repository_id = ?1
                 OR (json_extract(o.body, '$.body.state') = 'linked'
                   AND json_extract(o.body, '$.params[1]') IN
                     (SELECT id FROM sessions WHERE repository_id = ?1)))",
        )?
        .query_map([repository], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String, String)>>>()?;
    let left = ErrorBody::from_refusal(&Refusal::new(Code::NotMember), None);
    let left = serde_json::to_string(&left)?;
    for (seq, waits_in, entity) in waiting {
        outbox::settle(tx, seq, UploadState::Refused, Some(&left))?;
        if waits_in != repository {
            is_unsent(tx, &entity)?;
        }
    }
    tx.execute(
        "DELETE FROM team_links WHERE repository_id = ?1",
        [repository],
    )?;
    tx.execute(
        "UPDATE session_links SET sent = NULL
         WHERE from_session IN (SELECT id FROM sessions WHERE repository_id = ?1)",
        [repository],
    )?;
    Ok(())
}

/// What waited of a link won't be sent: it is as told as by the last row about it that this team
/// took.
fn is_unsent(tx: &Transaction<'_>, entity: &str) -> Result<()> {
    tx.execute(
        &format!(
            "UPDATE session_links SET sent_plan = NULL, sent =
               (SELECT json_extract(o.body, '$.body.state') FROM outbox o
                 WHERE o.entity = ?1 AND o.upload = 'accepted' AND {TO_THIS_TEAM}
                 ORDER BY o.seq DESC LIMIT 1)
             WHERE {ENTITY} = ?1"
        ),
        [entity],
    )?;
    Ok(())
}

/// Whether a link of the team says that this session's work went on in another one, and it still
/// is there.
pub(crate) fn is_continued(tx: &Transaction<'_>, s: &SessionRow) -> Result<bool> {
    Ok(standing(tx, &s.id, s.worked_at)?.is_some()
        && newest(tx, &s.id)?.id == s.id
        && !taken_over(tx, s)?)
}

/// The session of this machine that the team's link of `s` leads to, while [`is_continued`].
pub(crate) fn went_on_here(tx: &Transaction<'_>, s: &SessionRow) -> Result<Option<String>> {
    if !is_continued(tx, s)? {
        return Ok(None);
    }
    let Some((to, _)) = standing(tx, &s.id, s.worked_at)? else {
        return Ok(None);
    };
    Ok(newest_here(tx, &to)?.map(|to| to.id))
}

/// Every session of this machine [`is_continued`] says so of.
pub(crate) fn continued(tx: &Transaction<'_>) -> Result<HashSet<String>> {
    let mut stmt = tx.prepare_cached(
        "SELECT DISTINCT l.from_session FROM team_links l
         JOIN sessions s ON s.id = l.from_session WHERE l.state = 'linked'",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = HashSet::new();
    while let Some(r) = rows.next()? {
        let from = newest(tx, &r.get::<_, String>(0)?)?;
        if !out.contains(&from.id) && is_continued(tx, &from)? {
            out.insert(from.id);
        }
    }
    Ok(out)
}

/// The link of the team that stands for a session while its last work is at `at`: the session
/// that went on, and its tool.
pub(crate) fn standing(
    tx: &Transaction<'_>,
    from: &str,
    at: Millis,
) -> Result<Option<(String, Option<Agent>)>> {
    let row: Option<(String, String)> = tx
        .prepare_cached(&format!(
            "SELECT to_session, json_extract(view, '$.to.agent') FROM team_links
             WHERE state = 'linked' AND from_at <= ?2 AND to_at > ?2 AND from_session IN {}
             ORDER BY from_at DESC, at DESC LIMIT 1",
            run_of("?1")
        ))?
        .query_row(params![from, at.0], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(row.map(|(to, agent)| (to, agent.parse().ok())))
}

/// The signed-in person's sessions on their other machines, from the boards of this machine's
/// team repositories: those the server says they may link.
fn remote_sessions(tx: &Transaction<'_>) -> Result<Vec<RemoteSession>> {
    let Some(person) = machine::person(tx)? else {
        return Ok(Vec::new());
    };
    let this = machine::id(tx)?;
    let mut stmt = tx.prepare_cached(
        "SELECT r.id, c.board FROM team_copies c JOIN repositories r ON r.id = c.repository_id
         WHERE r.home = 'team'",
    )?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let repository_id: String = r.get(0)?;
        let board: Board = serde_json::from_str(&r.get::<_, String>(1)?)?;
        for view in board.sessions {
            let theirs = view
                .person
                .as_ref()
                .is_some_and(|p| p.id.as_str() == person);
            let there = view.machine.id.as_str() != this;
            if let (true, Some(at), Some(agent)) =
                (theirs && there, view.worked_at, view.agent.known())
                // Those from before this machine got another id are still here.
                && newest_here(tx, view.id.as_str())?.is_none()
            {
                out.push(RemoteSession {
                    repository_id: repository_id.clone(),
                    repository: board.repository.clone(),
                    worked_at: at.into(),
                    agent,
                    view,
                });
            }
        }
    }
    Ok(out)
}

impl RemoteSession {
    /// As the end of a link, as a board names it.
    pub fn named(&self) -> LinkEnd {
        LinkEnd {
            session: self.view.id.clone(),
            agent: self.view.agent.clone(),
            title: self.view.title.clone(),
            machine: Some(self.view.machine.clone()),
            person: self.view.person.clone(),
            repository: Some(self.repository.clone()),
        }
    }

    fn is_taken_over(&self) -> bool {
        self.view.word.known() == Some(SessionWord::TakenOver)
    }

    fn end(&self) -> link::End<'_> {
        link::End {
            session: self.view.id.as_str(),
            machine: self.view.machine.id.as_str(),
            agent: self.agent,
            // The board doesn't have it. No session of this machine is of the same one.
            conversation: "",
            is_child: false,
            mark: self.worked_at.0,
        }
    }
}

/// One of the person's sessions, on this machine or another one.
#[allow(clippy::large_enum_variant)]
enum Party {
    Here(SessionRow),
    There(RemoteSession),
}

impl Party {
    fn find(tx: &Transaction<'_>, id: &str) -> Result<Party> {
        if let Some(here) = newest_here(tx, id)? {
            return Ok(Party::Here(here));
        }
        let mut there = remote_sessions(tx)?.into_iter();
        there
            .find(|s| s.view.id.as_str() == id)
            .map(Party::There)
            .ok_or_else(|| Refusal::new(Code::NotFound).into())
    }

    fn end(&self) -> link::End<'_> {
        match self {
            Party::Here(s) => link::End {
                mark: s.worked_at.0,
                ..end(s)
            },
            Party::There(s) => s.end(),
        }
    }

    fn repository_id(&self) -> &str {
        match self {
            Party::Here(s) => &s.repository_id,
            Party::There(s) => &s.repository_id,
        }
    }

    /// As a board names it. What a session of this machine is called is read from its own row.
    fn view(&self) -> LinkEnd {
        match self {
            Party::Here(s) => LinkEnd {
                session: SessionId::new(&s.id),
                agent: s.agent.into(),
                title: None,
                machine: None,
                person: None,
                repository: None,
            },
            Party::There(s) => s.named(),
        }
    }
}

/// Keeps what the person said about a pair with an end on another machine, and queues it.
pub(crate) fn decide(tx: &Transaction<'_>, said: &LinkSaid<'_>, now: Millis) -> Result<()> {
    let (from, to) = (Party::find(tx, said.from)?, Party::find(tx, said.to)?);
    if said.state == LinkState::Dismissed {
        // Nothing asks about such a pair: only a link can be taken back, and there is none.
        return Ok(());
    }
    for party in [&from, &to] {
        if let Party::Here(s) = party
            && !is_known(tx, s)?
        {
            return Err(Refusal::with_message(
                Code::WrongState,
                "The team doesn't have the session of this machine.",
            )
            .into());
        }
    }
    let (from_end, to_end) = (from.end(), to.end());
    let stopped_at = Millis(from_end.mark);
    let mut linked_to = None;
    if let Some((session, agent)) = standing(tx, from_end.session, stopped_at)? {
        if session == to_end.session {
            return Ok(());
        }
        linked_to = agent;
    }
    let is_taken_over = match &from {
        Party::Here(s) => {
            linked_to = linked_to.or(link_at(tx, s, s.mark)?.map(|(_, to)| to.agent));
            taken_over(tx, s)?
        }
        Party::There(s) => s.is_taken_over(),
    };
    // The team's boards have no earlier stops: only the present one can be linked.
    let seen = said.back_at.is_none() && said.stopped_at == stopped_at;
    link::may_link(&from_end, &to_end, seen, is_taken_over, linked_to)?;
    let view = SessionLink {
        from: from.view(),
        to: to.view(),
        stopped_at: stopped_at.into(),
        back_at: None,
        current: true,
        pause_reason: None,
        limit_resets_at: None,
        actions: Vec::new(),
    };
    let (from_id, to_id) = (from_end.session, to_end.session);
    forget(tx, from_id, to_id, stopped_at)?;
    tx.execute(
        "INSERT INTO team_links (repository_id, from_session, to_session, from_at, to_at, state,
                                 at, view, sent)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?6)",
        params![
            from.repository_id(),
            from_id,
            to_id,
            stopped_at.0,
            to_end.mark,
            said.state.as_str(),
            now.0,
            serde_json::to_string(&view)?
        ],
    )?;
    let plan = said.plan.or(said.first_plan);
    let put = SessionLinkPut {
        stopped_at: stopped_at.into(),
        to_worked_at: Time(to_end.mark),
        back_at: None,
        state: Word(said.state),
        plan: known_plan(tx, plan)?,
        said_at: Some(now.into()),
    };
    enqueue(tx, from.repository_id(), None, from_id, to_id, &put, now)?;
    if let Party::Here(s) = &from {
        hide_stop(tx, &s.id, now)?;
    }
    Ok(())
}

/// Drops what the boards said of a pair at a stop: what the person says here now has its own row.
pub(crate) fn forget(tx: &Transaction<'_>, from: &str, to: &str, stopped_at: Millis) -> Result<()> {
    tx.execute(
        &format!("DELETE FROM team_links WHERE {}", of_the_pair()),
        params![from, to, stopped_at.0],
    )?;
    Ok(())
}

/// The rows of `team_links` about the pair in the first two parameters, at the stop in the third:
/// one for each board that lists it, which may name another session of the same conversations.
fn of_the_pair() -> String {
    format!(
        "from_at = ?3 AND from_session IN {} AND to_session IN {}",
        run_of("?1"),
        run_of("?2")
    )
}

/// The plan's file as a link names it to the team, in SQL: only when the team has it. Not while
/// it waits to be sent, for a person's yes or for its first upload: the team is told nothing of a
/// file it wasn't sent.
fn plan_in_team(file: &str) -> String {
    format!(
        "(SELECT p.id FROM project_files p JOIN projects k ON k.id = p.project_id
          WHERE p.id = {file} AND k.home = 'team' AND p.head_version > 0)"
    )
}

/// [`plan_in_team`] of one file.
fn known_plan(tx: &Transaction<'_>, plan: Option<&str>) -> Result<Option<ProjectFileId>> {
    let sql = format!("SELECT {}", plan_in_team("?1"));
    let known: Option<String> = tx.prepare_cached(&sql)?.query_row([plan], |r| r.get(0))?;
    Ok(known.map(ProjectFileId::new))
}

/// Takes back a link that the team lists, also one made on another machine, and queues it.
/// `false`: the team lists none for this pair and this stop.
pub(crate) fn take_back(tx: &Transaction<'_>, said: &LinkSaid<'_>, now: Millis) -> Result<bool> {
    let row = tx
        .prepare_cached(&format!(
            "SELECT repository_id, from_session, to_session, to_at, state, view FROM team_links
             WHERE {} ORDER BY state = 'linked' DESC, at DESC LIMIT 1",
            of_the_pair()
        ))?
        .query_row(params![said.from, said.to, said.stopped_at.0], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })
        .optional()?;
    let Some((listed_in, from, to, to_at, state, view)) = row else {
        return Ok(false);
    };
    let view: SessionLink = serde_json::from_str(&view)?;
    let is_here = newest_here(tx, &from)?.is_some() || newest_here(tx, &to)?.is_some();
    let mine = is_mine(&view, is_here, &machine::person(tx)?);
    let verdict = session_link_actions(&Actor {
        surface: Surface::App,
        role: Some(Role::Member),
        is_holders_person: mine,
        is_sender: mine,
    });
    if let Some(reason) = verdict.into_iter().find_map(|a| a.reason) {
        return Err(Refusal::with_message(Code::NotAllowed, reason).into());
    }
    if state == LinkState::Dismissed.as_str() {
        return Ok(true);
    }
    // The server takes it in the repository of the one that stopped, which may not be here.
    let named = view.from.repository.as_ref().filter(|r| r.team.is_some());
    let queue = named.map(|r| here(tx, r)).transpose()?.flatten();
    let named = named.filter(|_| queue.is_none());
    let queue = queue.unwrap_or(listed_in);
    // Only the row that `decide` made knows what was sent, so the link counts once.
    tx.execute(
        &format!(
            "UPDATE team_links SET state = ?4, at = ?5, sent = iif(sent IS NULL, NULL, ?4)
             WHERE {}",
            of_the_pair()
        ),
        params![from, to, said.stopped_at.0, said.state.as_str(), now.0],
    )?;
    let put = SessionLinkPut {
        stopped_at: said.stopped_at.into(),
        to_worked_at: Time(to_at),
        back_at: view.back_at,
        state: Word(said.state),
        plan: None,
        said_at: Some(now.into()),
    };
    enqueue(tx, &queue, named, &from, &to, &put, now)?;
    Ok(true)
}

/// The id here of a repository as the server names it, when it is in its team on this machine.
fn here(tx: &Transaction<'_>, repository: &RepositoryRef) -> Result<Option<String>> {
    Ok(tx
        .prepare_cached(
            "SELECT id FROM repositories
             WHERE coalesce(team_repository_id, id) = ?1 AND home = 'team'",
        )?
        .query_row([repository.id.as_str()], |r| r.get(0))
        .optional()?)
}

/// Whether a link is the signed-in person's. The two ends are one person's, whom the board names.
/// While nobody is signed in, a session on this machine says it.
fn is_mine(view: &SessionLink, is_here: bool, person: &Option<String>) -> bool {
    // An end that is here has no name until a board gives it one.
    let theirs = view.from.person.as_ref().or(view.to.person.as_ref());
    match (theirs, person) {
        (Some(theirs), Some(person)) => theirs.id.as_str() == person,
        _ => is_here,
    }
}

impl Store {
    /// The core reads the boards that list no links again at its next round, also when nothing
    /// changed in their repositories since. It calls this at its start: an older core went on
    /// saving such boards until then, and the server may know links by now.
    pub fn read_boards_again_for_links(&mut self, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            tx.execute(
                &format!("UPDATE team_copies SET last_seq = 0 WHERE ({LISTS_LINKS}) IS NOT TRUE"),
                [],
            )?;
            Ok(())
        })
    }

    /// The team's links that say `linked`, those of teammates too, the newest stop first. A link
    /// on the boards of two repositories is there once.
    pub fn team_links(&mut self, now: Millis) -> Result<Vec<TeamLinkRow>> {
        self.read(now, |tx| {
            let person = machine::person(tx)?;
            let mut stmt = tx.prepare_cached(
                "SELECT from_session, to_session, from_at, to_at, view FROM team_links
                 WHERE state = 'linked' ORDER BY from_at DESC, from_session, at DESC LIMIT ?1",
            )?;
            let mut rows = stmt.query([LINKS_LIMIT])?;
            let mut out = Vec::new();
            let mut listed = HashSet::new();
            while let Some(r) = rows.next()? {
                let ids: (String, String) = (r.get(0)?, r.get(1)?);
                let (from, to) = (newest_here(tx, &ids.0)?, newest_here(tx, &ids.1)?);
                let name = |s: &Option<SessionRow>, id| s.as_ref().map_or(id, |s| s.id.clone());
                let stop: i64 = r.get(2)?;
                if !listed.insert((name(&from, ids.0), name(&to, ids.1), stop)) {
                    continue;
                }
                let view: SessionLink = serde_json::from_str(&r.get::<_, String>(4)?)?;
                let current = match &from {
                    Some(s) => link::is_current(taken_over(tx, s)?, s.worked_at.0, r.get(3)?),
                    None => view.current,
                };
                out.push(TeamLinkRow {
                    mine: is_mine(&view, from.is_some() || to.is_some(), &person),
                    current,
                    from,
                    to,
                    view,
                });
            }
            Ok(out)
        })
    }

    /// Queues the links that the team's server wasn't told of ([`Store::decide_link`] queues at
    /// once what can go; the others wait for a join, an event of their session or a newer
    /// server). Whether any was.
    pub fn queue_links(&mut self, now: Millis) -> Result<bool> {
        self.write(now, |tx| Ok(queue(tx)? > 0))
    }

    /// The person's sessions on their other machines that they may choose for this one, when the
    /// team knows it: where its work may have gone on, and where it may have come from. Each the
    /// nearest repository first, then the one that worked last.
    pub fn remote_candidates(
        &mut self,
        session: &str,
        now: Millis,
    ) -> Result<(Vec<RemoteCandidate>, Vec<RemoteCandidate>)> {
        self.read(now, |tx| {
            let this = sessions::get(tx, session)?;
            let (mut went_on, mut came_from) = (Vec::new(), Vec::new());
            if this.is_child || !is_known(tx, &this)? {
                return Ok((went_on, came_from));
            }
            let stays = !taken_over(tx, &this)? && !session_links::is_continued(tx, &this)?;
            for other in remote_sessions(tx)? {
                let after = other.worked_at.is_after(this.worked_at);
                let may = if after {
                    stays
                } else {
                    this.worked_at.is_after(other.worked_at)
                        && !other.is_taken_over()
                        && standing(tx, other.view.id.as_str(), other.worked_at)?.is_none()
                };
                if !may {
                    continue;
                }
                let near = tx
                    .prepare_cached(&format!(
                        "SELECT {} FROM (SELECT ?2 AS repository_id) s",
                        session_links::near("s", "?1")
                    ))?
                    .query_row(params![this.repository_id, other.repository_id], |r| {
                        r.get(0)
                    })?;
                let candidate = RemoteCandidate {
                    near: near_of(near),
                    stopped_at: if after {
                        this.worked_at
                    } else {
                        other.worked_at
                    },
                    other,
                };
                if after { &mut went_on } else { &mut came_from }.push(candidate);
            }
            for list in [&mut went_on, &mut came_from] {
                list.sort_by_key(|c| (c.near, Reverse(c.other.worked_at)));
                list.truncate(CANDIDATES_LIMIT);
            }
            Ok((went_on, came_from))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbox::OutboxRow;
    use crate::sessions::{Event, tests::event};
    use crate::test_support::{T0, store};
    use crate::{RepositoryRow, RepositorySpec};
    use api::{MachineRef, PersonRef};
    use rules::repository::{Home, HomeMove, ShareStatus};
    use rules::session::{HookEvent, PauseReason};

    const MIN: i64 = 60_000;

    fn at(minute: i64) -> Millis {
        Millis(T0.0 + minute * MIN)
    }

    fn ev(root: &str, id: &str, kind: HookEvent, minute: i64) -> Event {
        let mut e = event(kind, minute * MIN);
        e.root_key = format!("path:/work/{root}");
        e.repository_name = root.into();
        e.external_id = id.into();
        e
    }

    fn works(s: &mut Store, root: &str, id: &str, minute: i64) -> SessionRow {
        let e = ev(root, id, HookEvent::Prompt, minute);
        s.apply_event(&e, Millis(e.at)).unwrap().session.unwrap()
    }

    fn stops(s: &mut Store, root: &str, id: &str, minute: i64) -> SessionRow {
        let mut e = ev(root, id, HookEvent::TurnFailed, minute);
        e.reason = Some(Word(PauseReason::RateLimit));
        s.apply_event(&e, Millis(e.at)).unwrap().session.unwrap()
    }

    fn repository(s: &mut Store, root: &str) -> RepositoryRow {
        let spec = RepositorySpec {
            root_key: format!("path:/work/{root}"),
            name: root.into(),
        };
        s.ensure_repository(&spec, T0).unwrap()
    }

    /// A repository in team `t`, `server-<root>` on the server, with a board that has links.
    fn shared(s: &mut Store, root: &str) -> RepositoryRow {
        let r = repository(s, root);
        let there = format!("server-{root}");
        s.move_home(&r.id, HomeMove::ConfirmJoin, Some(("t", &there)), T0)
            .unwrap();
        let answered = HomeMove::JoinAnswered {
            pending_from_join: 0,
        };
        s.move_home(&r.id, answered, None, T0).unwrap();
        shows(s, &r, Some(vec![]), vec![]);
        s.repository(&r.id, T0).unwrap()
    }

    /// The person shares `r` with team `t`, and the server answers. Its closed sessions stay.
    fn joins(s: &mut Store, r: &RepositoryRow, minute: i64) {
        s.start_join(&r.id, "t", &[], at(minute)).unwrap();
        let answer = api::requests::JoinAnswer {
            server_time: T0.into(),
            repository: api::RepositoryId::new(format!("server-{}", r.name)),
            items: vec![],
            skipped: vec![],
        };
        let join = s.pending(&r.id, 1, T0).unwrap()[0].seq;
        s.join_answered(join, &answer, at(minute)).unwrap();
    }

    /// The team's board of `r` comes, with these links and sessions.
    fn shows(
        s: &mut Store,
        r: &RepositoryRow,
        links: Option<Vec<TeamLink>>,
        sessions: Vec<SessionView>,
    ) {
        shows_at(s, r, links, sessions, T0);
    }

    /// The same, answered at this time.
    fn shows_at(
        s: &mut Store,
        r: &RepositoryRow,
        links: Option<Vec<TeamLink>>,
        sessions: Vec<SessionView>,
        server_time: Millis,
    ) {
        let board = Board {
            server_time: server_time.into(),
            repository: there(&r.name),
            items: vec![],
            sessions,
            questions: vec![],
            notices: vec![],
            notes: vec![],
            counts: Default::default(),
            as_of: None,
            links,
        };
        assert!(s.save_copy(&r.id, &board, 1, T0, T0).unwrap());
    }

    fn there(name: &str) -> RepositoryRef {
        RepositoryRef {
            id: api::RepositoryId::new(format!("server-{name}")),
            name: name.into(),
            home: Home::Team.into(),
            team: Some(api::TeamId::new("t")),
        }
    }

    /// A session of `person`'s machine `m-2`, that worked last at `minute`.
    fn elsewhere(id: &str, person: &str, minute: Option<i64>) -> SessionView {
        SessionView {
            id: SessionId::new(id),
            handle: api::SessionHandle::new(id),
            agent: Agent::Codex.into(),
            person: Some(PersonRef {
                id: api::UserId::new(person),
                name: person.into(),
            }),
            machine: MachineRef {
                id: api::MachineId::new("m-2"),
                name: "desk".into(),
            },
            word: SessionWord::Waiting.into(),
            pause_reason: None,
            item: None,
            title: Some("On the desk".into()),
            last_event_at: T0.into(),
            ended_at: None,
            share: ShareStatus::Shared.into(),
            actions: vec![],
            touched: vec![],
            limit_resets_at: None,
            plan: None,
            worked_at: minute.map(|m| at(m).into()),
        }
    }

    /// A link on a board: the ends by their ids, in the repository `app`, with the minutes of
    /// the stop, of the other one's work, and when it was said.
    fn listed(
        from: &str,
        to: &str,
        state: LinkState,
        (stop, work, said): (i64, i64, i64),
    ) -> TeamLink {
        let end = |id: &str| LinkEnd {
            repository: Some(there("app")),
            ..Party::There(RemoteSession {
                repository_id: String::new(),
                repository: there("app"),
                view: elsewhere(id, "ana", None),
                agent: Agent::Codex,
                worked_at: T0,
            })
            .view()
        };
        TeamLink {
            link: SessionLink {
                from: end(from),
                to: end(to),
                stopped_at: at(stop).into(),
                back_at: None,
                current: true,
                pause_reason: None,
                limit_resets_at: None,
                actions: vec![],
            },
            state: state.into(),
            to_worked_at: at(work).into(),
            said_at: at(said).into(),
        }
    }

    fn say(
        s: &mut Store,
        (from, to): (&str, &str),
        stop: Millis,
        state: LinkState,
        minute: i64,
    ) -> Result<()> {
        let said = LinkSaid {
            from,
            to,
            stopped_at: stop,
            back_at: None,
            state,
            plan: None,
            first_plan: None,
        };
        s.decide_link(&said, at(minute))
    }

    /// What waits for the server about links, by repository.
    fn puts(s: &mut Store, r: &RepositoryRow) -> Vec<(OutboxRow, SessionLinkPut)> {
        let rows = s.pending(&r.id, 100, T0).unwrap().into_iter();
        rows.filter(|r| r.body["route"] == ROUTE)
            .map(|r| {
                let put = serde_json::from_value(r.body["body"].clone()).unwrap();
                (r, put)
            })
            .collect()
    }

    fn accept_all(s: &mut Store, r: &RepositoryRow) {
        for row in s.pending(&r.id, 100, T0).unwrap() {
            s.settle(row.seq, UploadState::Accepted, None, T0).unwrap();
        }
    }

    /// The state of the one link in `session_links`.
    fn own_state(s: &Store) -> String {
        let sql = "SELECT state FROM session_links";
        s.conn().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn code<T: std::fmt::Debug>(r: Result<T>) -> Code {
        r.unwrap_err().code().unwrap()
    }

    #[test]
    fn a_link_is_told_to_the_team_once_with_the_times_of_both() {
        let mut s = store();
        let r = shared(&mut s, "app");
        works(&mut s, "app", "old", 1);
        let old = stops(&mut s, "app", "old", 2);
        let new = works(&mut s, "app", "new", 10);
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
        assert!(
            !s.queue_links(at(12)).unwrap(),
            "queued in the decision's write"
        );
        let sent = puts(&mut s, &r);
        assert_eq!(sent.len(), 1);
        let (row, put) = &sent[0];
        assert_eq!(row.body["params"], serde_json::json!([old.id, new.id]));
        assert_eq!(row.body["surface"], "app");
        assert_eq!(
            *put,
            SessionLinkPut {
                stopped_at: at(1).into(),
                to_worked_at: at(10).into(),
                back_at: None,
                state: Word(LinkState::Linked),
                plan: None,
                said_at: Some(at(11).into()),
            }
        );
        // How much of the session the team has isn't read from this row.
        assert_ne!(row.entity, old.id);
        // Taken back, the team hears that too, and only once.
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Dismissed, 12).unwrap();
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Dismissed, 13).unwrap();
        let states: Vec<LinkState> = puts(&mut s, &r).iter().map(|(_, p)| p.state.0).collect();
        assert_eq!(states, [LinkState::Linked, LinkState::Dismissed]);
    }

    #[test]
    fn a_dismissed_question_is_nobody_elses() {
        let mut s = store();
        let r = shared(&mut s, "app");
        works(&mut s, "app", "old", 1);
        let new = works(&mut s, "app", "new", 10);
        let old = stops(&mut s, "app", "old", 2);
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Dismissed, 11).unwrap();
        assert!(puts(&mut s, &r).is_empty());
    }

    #[test]
    fn a_link_waits_until_the_team_may_have_it() {
        let mut s = store();
        // Neither is in a team.
        let (app, api) = (repository(&mut s, "app"), repository(&mut s, "api"));
        works(&mut s, "app", "old", 1);
        let new = works(&mut s, "api", "new", 10);
        let old = stops(&mut s, "app", "old", 2);
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
        assert!(!s.queue_links(at(12)).unwrap());
        // The one that stopped is; the other is still private, and is never named.
        shared(&mut s, "app");
        works(&mut s, "app", "old", 13);
        assert!(!s.queue_links(at(14)).unwrap());
        // Both are, but the server is an older one.
        shared(&mut s, "api");
        shows(&mut s, &app, None, vec![]);
        assert!(!s.queue_links(at(15)).unwrap());
        // It is new now.
        shows(&mut s, &app, Some(vec![]), vec![]);
        assert!(s.queue_links(at(16)).unwrap());
        assert_eq!(puts(&mut s, &app).len(), 1);
        assert!(
            puts(&mut s, &api).is_empty(),
            "it is the source's repository that has it"
        );
    }

    #[test]
    fn a_session_the_team_doesnt_have_is_never_named() {
        // Which of the two the join left behind, and whether the other one is told of.
        for left in ["old", "new"] {
            let mut s = store();
            let app = repository(&mut s, "app");
            works(&mut s, "app", "old", 1);
            let old = stops(&mut s, "app", "old", 2);
            let new = works(&mut s, "app", "new", 10);
            say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
            s.apply_event(&ev("app", left, HookEvent::End, 12), at(12))
                .unwrap();
            joins(&mut s, &app, 13);
            shows(&mut s, &app, Some(vec![]), vec![]);
            // The one that was open says nothing until its next event: the server has no such
            // session, and would refuse the link for good.
            assert!(!s.queue_links(at(14)).unwrap());
            let open = if left == "old" { "new" } else { "old" };
            works(&mut s, "app", open, 15);
            assert!(!s.queue_links(at(16)).unwrap(), "{left} was left behind");
        }
    }

    #[test]
    fn an_open_session_from_before_the_join_goes_after_its_next_event() {
        let mut s = store();
        works(&mut s, "app", "old", 1);
        let old = stops(&mut s, "app", "old", 2);
        let new = works(&mut s, "app", "new", 10);
        let r = shared(&mut s, "app");
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
        assert!(puts(&mut s, &r).is_empty());
        stops(&mut s, "app", "old", 12);
        assert!(s.queue_links(at(13)).unwrap());
        // The event is before the link in the queue.
        let rows = s.pending(&r.id, 10, T0).unwrap();
        assert_eq!(rows.last().unwrap().body["route"], ROUTE);
    }

    #[test]
    fn a_link_taken_back_on_another_machine_goes_away_here() {
        let mut s = store();
        let r = shared(&mut s, "app");
        works(&mut s, "app", "old", 1);
        let old = stops(&mut s, "app", "old", 2);
        let new = works(&mut s, "app", "new", 10);
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
        let back = || listed(&old.id, &new.id, LinkState::Dismissed, (1, 10, 20));
        // While what was said here waits, the board is from before it.
        shows(&mut s, &r, Some(vec![back()]), vec![]);
        assert_eq!(own_state(&s), "linked");
        accept_all(&mut s, &r);
        assert!(s.open_stops(at(12)).unwrap().is_empty());
        shows(&mut s, &r, Some(vec![back()]), vec![]);
        assert_eq!(own_state(&s), "dismissed");
        assert_eq!(
            s.open_stops(at(12)).unwrap().len(),
            1,
            "it asks for the person again"
        );
        assert!(!s.queue_links(at(21)).unwrap(), "the server knows that");
        assert!(s.team_links(at(21)).unwrap().is_empty());
        // An older server says nothing about links, so nothing changes.
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 22).unwrap();
        accept_all(&mut s, &r);
        shows(&mut s, &r, None, vec![]);
        assert_eq!(own_state(&s), "linked");
    }

    #[test]
    fn only_the_boards_that_list_no_links_are_read_again() {
        let mut s = store();
        let (new, old) = (shared(&mut s, "app"), shared(&mut s, "web"));
        shows(&mut s, &old, None, vec![]);
        s.read_boards_again_for_links(T0).unwrap();
        assert_eq!(s.feed_position(&new.id, T0).unwrap(), 1);
        assert_eq!(s.feed_position(&old.id, T0).unwrap(), 0);
    }

    #[test]
    fn a_link_of_two_sessions_here_shows_once() {
        let mut s = store();
        let r = shared(&mut s, "app");
        let old = works(&mut s, "app", "old", 1);
        let new = works(&mut s, "app", "new", 10);
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
        accept_all(&mut s, &r);
        let on_board = listed(&old.id, &new.id, LinkState::Linked, (1, 10, 11));
        shows(&mut s, &r, Some(vec![on_board]), vec![]);
        assert_eq!(s.session_links(at(12)).unwrap().len(), 1);
        assert!(s.team_links(at(12)).unwrap().is_empty());
        assert!(!s.queue_links(at(12)).unwrap());
    }

    #[test]
    fn what_was_said_here_later_goes_to_a_server_that_has_the_earlier_word() {
        let mut s = store();
        let r = shared(&mut s, "app");
        works(&mut s, "app", "old", 1);
        let old = stops(&mut s, "app", "old", 2);
        let new = works(&mut s, "app", "new", 10);
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
        accept_all(&mut s, &r);
        // The repository leaves, with a word on its way; the person takes the link back; it
        // joins again.
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Dismissed, 11).unwrap();
        assert_eq!(puts(&mut s, &r).len(), 1);
        s.leave(&r.id, at(12)).unwrap();
        assert!(puts(&mut s, &r).is_empty());
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Dismissed, 13).unwrap();
        let r = shared(&mut s, "app");
        works(&mut s, "app", "new", 14);
        stops(&mut s, "app", "old", 14);
        assert!(!s.queue_links(at(15)).unwrap());
        let kept = listed(&old.id, &new.id, LinkState::Linked, (1, 10, 11));
        shows(&mut s, &r, Some(vec![kept]), vec![]);
        assert_eq!(own_state(&s), "dismissed");
        assert!(s.queue_links(at(16)).unwrap());
        assert_eq!(puts(&mut s, &r)[0].1.state.0, LinkState::Dismissed);
    }

    #[test]
    fn of_two_links_of_one_stop_the_servers_stands() {
        let mut s = store();
        let r = shared(&mut s, "app");
        works(&mut s, "app", "old", 1);
        let old = stops(&mut s, "app", "old", 2);
        let (b, c) = (works(&mut s, "app", "b", 10), works(&mut s, "app", "c", 11));
        say(&mut s, (&old.id, &c.id), at(1), LinkState::Linked, 12).unwrap();
        say(&mut s, (&old.id, &c.id), at(1), LinkState::Dismissed, 13).unwrap();
        say(&mut s, (&old.id, &b.id), at(1), LinkState::Linked, 14).unwrap();
        accept_all(&mut s, &r);
        // Linked to the other one again, on another machine.
        let again = listed(&old.id, &c.id, LinkState::Linked, (1, 11, 20));
        shows(&mut s, &r, Some(vec![again]), vec![]);
        let links = s.session_links(at(21)).unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].to.id, c.id);
        assert!(!s.queue_links(at(21)).unwrap());
    }

    #[test]
    fn a_link_to_another_machine_hides_the_stop_until_a_prompt_here() {
        let mut s = store();
        let r = shared(&mut s, "app");
        works(&mut s, "app", "old", 1);
        let old = stops(&mut s, "app", "old", 2);
        assert_eq!(s.open_stops(at(3)).unwrap().len(), 1);
        let made_there = listed(&old.id, "desk-1", LinkState::Linked, (1, 10, 11));
        shows(&mut s, &r, Some(vec![made_there]), vec![]);
        assert!(s.open_stops(at(12)).unwrap().is_empty());
        let links = s.team_links(at(12)).unwrap();
        assert!(links[0].current && links[0].mine);
        assert_eq!(links[0].from.as_ref().unwrap().id, old.id);
        assert_eq!(links[0].to, None);
        // The board still says the work is there. The session here worked since.
        works(&mut s, "app", "old", 20);
        assert!(!s.team_links(at(21)).unwrap()[0].current);
        stops(&mut s, "app", "old", 22);
        assert_eq!(s.open_stops(at(23)).unwrap().len(), 1);
        // The link leaves with the repository.
        s.leave(&r.id, at(24)).unwrap();
        assert!(s.team_links(at(24)).unwrap().is_empty());
    }

    /// `old` stopped here at minute 1; the person's session `desk-1` on another machine worked
    /// at minute 10, and a teammate's.
    fn with_the_desk(s: &mut Store) -> (RepositoryRow, SessionRow) {
        let r = shared(s, "app");
        s.set_person(Some("ana"), T0).unwrap();
        works(s, "app", "old", 1);
        let old = stops(s, "app", "old", 2);
        let sessions = vec![
            elsewhere("desk-1", "ana", Some(10)),
            elsewhere("desk-0", "ana", Some(0)),
            // The server names no work of a session that isn't the reader's to link.
            elsewhere("desk-2", "ana", None),
            elsewhere("bos", "bo", None),
        ];
        shows(s, &r, Some(vec![]), sessions);
        (r, old)
    }

    #[test]
    fn the_picker_offers_the_persons_sessions_of_other_machines() {
        let mut s = store();
        let (r, old) = with_the_desk(&mut s);
        let ids = |list: &[RemoteCandidate]| -> Vec<(String, Millis, Near)> {
            let one = |c: &RemoteCandidate| (c.other.view.id.to_string(), c.stopped_at, c.near);
            list.iter().map(one).collect()
        };
        let (went_on, came_from) = s.remote_candidates(&old.id, at(12)).unwrap();
        assert_eq!(
            ids(&went_on),
            [("desk-1".into(), at(1), Near::SameRepository)]
        );
        assert_eq!(
            ids(&came_from),
            [("desk-0".into(), at(0), Near::SameRepository)]
        );
        // Once linked, its work went on somewhere.
        say(&mut s, (&old.id, "desk-1"), at(1), LinkState::Linked, 12).unwrap();
        let (went_on, came_from) = s.remote_candidates(&old.id, at(12)).unwrap();
        assert_eq!((went_on.len(), came_from.len()), (0, 1));
        say(&mut s, ("desk-0", &old.id), at(0), LinkState::Linked, 13).unwrap();
        assert!(s.remote_candidates(&old.id, at(13)).unwrap().1.is_empty());
        // Nobody is signed in: no session of a board is this person's.
        s.set_person(None, at(14)).unwrap();
        let other = works(&mut s, "app", "other", 5);
        assert_eq!(
            s.remote_candidates(&other.id, at(14)).unwrap(),
            (vec![], vec![])
        );
        // A private session is linked to nothing the team has.
        s.set_person(Some("ana"), at(15)).unwrap();
        let private = works(&mut s, "private", "p", 5);
        assert_eq!(
            s.remote_candidates(&private.id, at(15)).unwrap(),
            (vec![], vec![])
        );
        let refused = say(
            &mut s,
            (&private.id, "desk-1"),
            at(5),
            LinkState::Linked,
            16,
        );
        assert_eq!(code(refused), Code::WrongState);
        assert_eq!(puts(&mut s, &r).len(), 2);
    }

    #[test]
    fn a_pair_with_another_machine_is_linked_and_taken_back() {
        let mut s = store();
        let (r, old) = with_the_desk(&mut s);
        let pair = (old.id.as_str(), "desk-1");
        // Not what the person saw, no work since, not a session of theirs.
        assert_eq!(
            code(say(&mut s, pair, at(0), LinkState::Linked, 12)),
            Code::Stale
        );
        let before = say(&mut s, (&old.id, "desk-0"), at(1), LinkState::Linked, 12);
        assert_eq!(code(before), Code::WrongState);
        let bos = say(&mut s, (&old.id, "bos"), at(1), LinkState::Linked, 12);
        assert_eq!(code(bos), Code::NotFound);
        say(&mut s, pair, at(1), LinkState::Linked, 12).unwrap();
        say(&mut s, pair, at(1), LinkState::Linked, 13).unwrap();
        let sent = puts(&mut s, &r);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].0.body["params"],
            serde_json::json!([old.id, "desk-1"])
        );
        assert_eq!(sent[0].1.to_worked_at, at(10).into());
        assert!(s.open_stops(at(13)).unwrap().is_empty());
        // One link for each stop, also with a session here.
        let new = works(&mut s, "app", "new", 14);
        let second = say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 15);
        assert_eq!(code(second), Code::WrongState);
        // The link counts for the week, once, and not when it is taken back.
        assert_eq!(s.ledger_facts(T0, "", None, T0).unwrap().links, [at(12)]);
        // The next board doesn't have it yet.
        shows(&mut s, &r, Some(vec![]), vec![]);
        assert_eq!(s.team_links(at(15)).unwrap().len(), 1);
        accept_all(&mut s, &r);
        shows(
            &mut s,
            &r,
            Some(vec![listed(
                &old.id,
                "desk-1",
                LinkState::Linked,
                (1, 10, 12),
            )]),
            vec![],
        );
        assert_eq!(s.ledger_facts(T0, "", None, T0).unwrap().links, [at(12)]);
        say(&mut s, pair, at(1), LinkState::Dismissed, 16).unwrap();
        say(&mut s, pair, at(1), LinkState::Dismissed, 17).unwrap();
        assert!(s.team_links(at(16)).unwrap().is_empty());
        assert_eq!(s.open_stops(at(16)).unwrap().len(), 1);
        assert!(s.ledger_facts(T0, "", None, T0).unwrap().links.is_empty());
        let sent = puts(&mut s, &r);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1.state.0, LinkState::Dismissed);
    }

    #[test]
    fn a_link_the_server_refused_goes_with_the_next_board() {
        let mut s = store();
        let (r, old) = with_the_desk(&mut s);
        say(&mut s, (&old.id, "desk-1"), at(1), LinkState::Linked, 12).unwrap();
        for row in s.pending(&r.id, 100, T0).unwrap() {
            s.settle(row.seq, UploadState::Refused, Some("{}"), T0)
                .unwrap();
        }
        // It is read again, though nothing changed in the repository.
        assert_eq!(s.feed_position(&r.id, T0).unwrap(), 0);
        shows(&mut s, &r, Some(vec![]), vec![]);
        assert!(s.team_links(at(13)).unwrap().is_empty());
        assert_eq!(s.open_stops(at(13)).unwrap().len(), 1);
    }

    #[test]
    fn a_link_that_a_later_word_had_overruled_goes_with_the_next_board() {
        let mut s = store();
        let (r, old) = with_the_desk(&mut s);
        say(&mut s, (&old.id, "desk-1"), at(1), LinkState::Linked, 12).unwrap();
        // Taken back on another machine, before the server hears of this one.
        let back = || listed(&old.id, "desk-1", LinkState::Dismissed, (1, 10, 13));
        shows(&mut s, &r, Some(vec![back()]), vec![]);
        assert_eq!(shown(&mut s).len(), 1);
        assert_eq!(s.feed_position(&r.id, T0).unwrap(), 1);
        // The server keeps the later word, which changes nothing there.
        accept_all(&mut s, &r);
        assert_eq!(s.feed_position(&r.id, T0).unwrap(), 0);
        shows(&mut s, &r, Some(vec![back()]), vec![]);
        assert!(shown(&mut s).is_empty());
    }

    /// The links the app shows, by the ids of their ends.
    fn shown(s: &mut Store) -> Vec<(String, String)> {
        let links = s.team_links(at(100)).unwrap().into_iter();
        let id =
            |here: Option<SessionRow>, end: LinkEnd| here.map_or(end.session.to_string(), |s| s.id);
        links
            .map(|l| (id(l.from, l.view.from), id(l.to, l.view.to)))
            .collect()
    }

    #[test]
    fn a_link_made_here_stays_when_the_board_stops_listing_it_for_its_age() {
        let mut s = store();
        let (r, old) = with_the_desk(&mut s);
        let link = |s: &mut Store, minute| {
            say(s, (&old.id, "desk-1"), at(1), LinkState::Linked, minute).unwrap();
            accept_all(s, &r);
        };
        link(&mut s, 12);
        let made_there = listed("desk-0", &old.id, LinkState::Linked, (0, 1, 3));
        let ours = || listed(&old.id, "desk-1", LinkState::Linked, (1, 10, 12));
        shows(&mut s, &r, Some(vec![ours(), made_there]), vec![]);
        assert_eq!(shown(&mut s).len(), 2);
        let later = at(12) + link::LISTED_FOR;
        shows_at(&mut s, &r, Some(vec![]), vec![], later);
        assert_eq!(shown(&mut s), [(old.id.clone(), "desk-1".into())]);
        // One the board would still list isn't there any more.
        shows_at(&mut s, &r, Some(vec![]), vec![], later - Millis(1));
        assert!(shown(&mut s).is_empty());
        assert_eq!(s.open_stops(at(13)).unwrap().len(), 1);
    }

    #[test]
    fn a_link_stays_one_when_either_conversation_opens_again() {
        let mut s = store();
        let (r, _) = with_the_desk(&mut s);
        // Its turn ended, so closing it ends the session.
        works(&mut s, "app", "done", 1);
        let end = |s: &mut Store, minute| {
            s.apply_event(&ev("app", "done", HookEvent::End, minute), at(minute))
                .unwrap();
        };
        end(&mut s, 2);
        let done = opens(&mut s, "done", 3);
        say(&mut s, (&done.id, "desk-1"), at(1), LinkState::Linked, 12).unwrap();
        accept_all(&mut s, &r);
        let board =
            |from: &str, to: &str, state, said| Some(vec![listed(from, to, state, (1, 10, said))]);
        // The one at the desk was closed and opened again there.
        let linked = board(&done.id, "desk-1b", LinkState::Linked, 12);
        shows(&mut s, &r, linked, vec![]);
        assert_eq!(shown(&mut s), [(done.id.clone(), "desk-1b".into())]);
        // So was the one here.
        end(&mut s, 13);
        let again = opens(&mut s, "done", 14);
        assert_ne!(again.id, done.id);
        shows(
            &mut s,
            &r,
            board(&again.id, "desk-1b", LinkState::Linked, 12),
            vec![],
        );
        assert_eq!(shown(&mut s), [(again.id.clone(), "desk-1b".into())]);
        // It is the one the person made here.
        let made = |s: &mut Store| s.ledger_facts(T0, "", None, T0).unwrap().links;
        assert_eq!(made(&mut s), [at(12)]);
        // Taken back at the desk, under yet another session, a long time after.
        let back = board(&again.id, "desk-1c", LinkState::Dismissed, 60_000);
        shows_at(&mut s, &r, back, vec![], at(60_001));
        assert!(shown(&mut s).is_empty() && made(&mut s).is_empty());
        assert!(s.remote_candidates(&again.id, at(15)).unwrap().0.is_empty());
        let desk = vec![elsewhere("desk-1c", "ana", Some(10))];
        shows_at(&mut s, &r, Some(vec![]), desk, at(60_001));
        assert_eq!(s.remote_candidates(&again.id, at(15)).unwrap().0.len(), 1);
    }

    /// The conversation is opened, and nothing is done in it.
    fn opens(s: &mut Store, id: &str, minute: i64) -> SessionRow {
        let e = ev("app", id, HookEvent::Start, minute);
        s.apply_event(&e, Millis(e.at)).unwrap().session.unwrap()
    }

    #[test]
    fn what_was_said_of_a_link_waits_also_when_a_conversation_opens_again() {
        let mut s = store();
        let (r, old) = with_the_desk(&mut s);
        let on_the_desk =
            |to: &str, state, said| Some(vec![listed(&old.id, to, state, (1, 10, said))]);
        shows(
            &mut s,
            &r,
            on_the_desk("desk-1", LinkState::Linked, 11),
            vec![],
        );
        say(&mut s, (&old.id, "desk-1"), at(1), LinkState::Dismissed, 12).unwrap();
        shows(
            &mut s,
            &r,
            on_the_desk("desk-1b", LinkState::Linked, 11),
            vec![],
        );
        assert!(shown(&mut s).is_empty());
        accept_all(&mut s, &r);
        shows(
            &mut s,
            &r,
            on_the_desk("desk-1b", LinkState::Dismissed, 12),
            vec![],
        );
        assert!(shown(&mut s).is_empty());
    }

    #[test]
    fn a_link_taken_back_after_its_source_opened_again_stays_taken_back() {
        let mut s = store();
        let r = shared(&mut s, "app");
        works(&mut s, "app", "old", 1);
        let first = s.apply_event(&ev("app", "old", HookEvent::End, 2), at(2));
        let first = first.unwrap().session.unwrap();
        let new = works(&mut s, "app", "new", 10);
        say(&mut s, (&first.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
        say(
            &mut s,
            (&first.id, &new.id),
            at(1),
            LinkState::Dismissed,
            12,
        )
        .unwrap();
        // The same stop, said of the conversation's next session.
        let again = opens(&mut s, "old", 13);
        say(&mut s, (&again.id, &new.id), at(1), LinkState::Linked, 14).unwrap();
        accept_all(&mut s, &r);
        say(
            &mut s,
            (&again.id, &new.id),
            at(1),
            LinkState::Dismissed,
            15,
        )
        .unwrap();
        // The board is from before that.
        let on_board = listed(&again.id, &new.id, LinkState::Linked, (1, 10, 14));
        shows(&mut s, &r, Some(vec![on_board]), vec![]);
        assert!(s.session_links(at(16)).unwrap().is_empty());
    }

    #[test]
    fn two_boards_that_name_a_link_by_two_sessions_show_and_lose_it_once() {
        let mut s = store();
        let (app, api) = (shared(&mut s, "app"), shared(&mut s, "api"));
        s.set_person(Some("ana"), T0).unwrap();
        let first = works(&mut s, "app", "new", 10);
        s.apply_event(&ev("app", "new", HookEvent::End, 11), at(11))
            .unwrap();
        let again = opens(&mut s, "new", 12);
        let board = |to: &str, state, said| Some(vec![listed("desk-1", to, state, (1, 10, said))]);
        let linked = LinkState::Linked;
        shows(&mut s, &api, board(&first.id, linked, 11), vec![]);
        shows(&mut s, &app, board(&again.id, linked, 11), vec![]);
        assert_eq!(shown(&mut s), [("desk-1".into(), again.id.clone())]);
        // One of them has a later word already.
        let back = board(&first.id, LinkState::Dismissed, 12);
        shows(&mut s, &api, back, vec![]);
        assert!(shown(&mut s).is_empty());
        shows(&mut s, &app, board(&again.id, linked, 11), vec![]);
        assert_eq!(shown(&mut s).len(), 1);
        say(
            &mut s,
            ("desk-1", &again.id),
            at(1),
            LinkState::Dismissed,
            13,
        )
        .unwrap();
        assert!(shown(&mut s).is_empty());
        assert_eq!(puts(&mut s, &app).len() + puts(&mut s, &api).len(), 1);
    }

    #[test]
    fn a_link_waits_for_the_session_here_that_the_server_doesnt_know_yet() {
        let mut s = store();
        let (app, api) = (shared(&mut s, "app"), shared(&mut s, "api"));
        s.set_person(Some("ana"), T0).unwrap();
        let desk = vec![elsewhere("desk-0", "ana", Some(0))];
        shows(&mut s, &app, Some(vec![]), desk);
        // The other repository's outbox sends it, later than the link.
        let here = works(&mut s, "api", "here", 5);
        say(&mut s, ("desk-0", &here.id), at(0), LinkState::Linked, 6).unwrap();
        accept_all(&mut s, &app);
        shows(&mut s, &app, Some(vec![]), vec![]);
        assert_eq!(shown(&mut s).len(), 1);
        accept_all(&mut s, &api);
        shows(&mut s, &app, Some(vec![]), vec![]);
        assert!(shown(&mut s).is_empty());
    }

    #[test]
    fn a_link_that_the_server_cant_list_yet_outlives_an_earlier_one_of_its_stop() {
        // The earlier one was to another session here, or to one of a third machine.
        for is_here in [true, false] {
            let mut s = store();
            let (app, api) = (shared(&mut s, "app"), shared(&mut s, "api"));
            s.set_person(Some("ana"), T0).unwrap();
            let sessions = || vec![elsewhere("desk-0", "ana", Some(0))];
            shows(&mut s, &app, Some(vec![]), sessions());
            let mut other = "tablet-1".to_owned();
            if is_here {
                other = works(&mut s, "app", "other", 5).id;
                for (state, minute) in [(LinkState::Linked, 6), (LinkState::Dismissed, 7)] {
                    say(&mut s, ("desk-0", &other), at(0), state, minute).unwrap();
                }
            }
            let here = works(&mut s, "api", "here", 8);
            say(&mut s, ("desk-0", &here.id), at(0), LinkState::Linked, 9).unwrap();
            accept_all(&mut s, &app);
            // The server hears of `here` later, from the other repository's outbox.
            let back = || listed("desk-0", &other, LinkState::Dismissed, (0, 5, 7));
            shows(&mut s, &app, Some(vec![back()]), sessions());
            let made = [("desk-0".into(), here.id.clone())];
            assert_eq!(shown(&mut s), made, "{is_here}");
            accept_all(&mut s, &api);
            let there = listed("desk-0", &here.id, LinkState::Linked, (0, 8, 9));
            shows(&mut s, &app, Some(vec![there, back()]), sessions());
            assert_eq!(shown(&mut s), made, "{is_here}");
            // It stays the one the person made here.
            assert_eq!(s.ledger_facts(T0, "", None, T0).unwrap().links, [at(9)]);
            // So it does when it is too old for a board that has the other one, said again since.
            let back = listed("desk-0", &other, LinkState::Dismissed, (0, 5, 1000));
            let later = at(9) + link::LISTED_FOR;
            shows_at(&mut s, &app, Some(vec![back]), sessions(), later);
            assert_eq!(shown(&mut s), made, "{is_here}");
        }
    }

    #[test]
    fn a_later_link_of_the_stop_ends_one_the_server_doesnt_list() {
        // The stop is one of the desk or of this machine. The server doesn't list the link made
        // here: it doesn't know `here` yet, or that was said too long ago for a board.
        for (stopped_here, too_old) in [(false, false), (false, true), (true, false), (true, true)]
        {
            let case = format!("stopped here: {stopped_here}, too old: {too_old}");
            let mut s = store();
            let (app, api) = (shared(&mut s, "app"), shared(&mut s, "api"));
            s.set_person(Some("ana"), T0).unwrap();
            shows(&mut s, &api, Some(vec![]), vec![]);
            let mut old = "desk-0".to_owned();
            if stopped_here {
                old = works(&mut s, "app", "old", 0).id;
                stops(&mut s, "app", "old", 0);
            }
            let sessions = || vec![elsewhere("desk-0", "ana", Some(0))];
            shows(&mut s, &app, Some(vec![]), sessions());
            let here = works(&mut s, "api", "here", 8);
            say(&mut s, (&old, &here.id), at(0), LinkState::Linked, 9).unwrap();
            accept_all(&mut s, &app);
            let mut links = |minute, now| {
                let there = listed(&old, "tablet-1", LinkState::Linked, (0, 5, minute));
                shows_at(&mut s, &app, Some(vec![there]), sessions(), now);
                let own = s.session_links(at(100)).unwrap().len();
                (
                    own,
                    shown(&mut s),
                    s.ledger_facts(T0, "", None, T0).unwrap().links.len(),
                )
            };
            let there = [(old.clone(), "tablet-1".to_owned())];
            if too_old {
                let now = at(9) + link::LISTED_FOR;
                assert_eq!(links(1000, now), (0, there.to_vec(), 0), "{case}");
            } else {
                // One said before it, on a board from before it: the one made here stands.
                let (own, shown, made) = links(7, T0);
                assert_eq!((own + shown.len(), made), (2, 1), "{case}");
                assert_eq!(links(10, T0), (0, there.to_vec(), 0), "{case}");
            }
        }
    }

    #[test]
    fn a_pair_here_that_another_machine_spoke_of_is_linked_and_taken_back_here() {
        let mut s = store();
        let r = shared(&mut s, "app");
        works(&mut s, "app", "old", 1);
        let old = stops(&mut s, "app", "old", 2);
        let new = works(&mut s, "app", "new", 10);
        let pair = (old.id.as_str(), new.id.as_str());
        let made_there = listed(&old.id, &new.id, LinkState::Linked, (1, 10, 11));
        shows(&mut s, &r, Some(vec![made_there]), vec![]);
        for (state, left) in [
            (LinkState::Dismissed, 0),
            (LinkState::Linked, 1),
            (LinkState::Dismissed, 0),
        ] {
            say(&mut s, pair, at(1), state, 12).unwrap();
            let own = s.session_links(at(12)).unwrap().len();
            assert_eq!(own + shown(&mut s).len(), left);
        }
        let states: Vec<_> = puts(&mut s, &r).iter().map(|(_, p)| p.state.0).collect();
        let (linked, back) = (LinkState::Linked, LinkState::Dismissed);
        assert_eq!(states, [back, linked, back]);
    }

    #[test]
    fn what_the_person_answers_was_said_before_whatever_this_clock_says() {
        let mut s = store();
        let (r, old) = with_the_desk(&mut s);
        let new = works(&mut s, "app", "new", 10);
        let said_at = |s: &mut Store| {
            let at = puts(s, &r).last().unwrap().1.said_at;
            accept_all(s, &r);
            at
        };
        // Both links were last spoken of at the desk, at minute 20. It is minute 15 here.
        let desk = || vec![elsewhere("desk-1", "ana", Some(10))];
        for to in ["desk-1", &new.id] {
            say(&mut s, (&old.id, to), at(1), LinkState::Linked, 12).unwrap();
            accept_all(&mut s, &r);
            for (there, here) in [
                (LinkState::Linked, LinkState::Dismissed),
                (LinkState::Dismissed, LinkState::Linked),
            ] {
                let there = listed(&old.id, to, there, (1, 10, 20));
                shows(&mut s, &r, Some(vec![there]), desk());
                say(&mut s, (&old.id, to), at(1), here, 15).unwrap();
                assert_eq!(said_at(&mut s), Some(at(20).into()), "{to} {here:?}");
            }
            say(&mut s, (&old.id, to), at(1), LinkState::Dismissed, 21).unwrap();
            assert_eq!(said_at(&mut s), Some(at(21).into()));
        }
    }

    #[test]
    fn a_link_taken_back_reaches_the_team_after_a_second_join() {
        // Whether the person takes it back while the repository is out of the team.
        for is_out in [true, false] {
            let mut s = store();
            let r = shared(&mut s, "app");
            works(&mut s, "app", "old", 1);
            let old = s
                .apply_event(&ev("app", "old", HookEvent::End, 2), at(2))
                .unwrap()
                .session
                .unwrap();
            let new = works(&mut s, "app", "new", 10);
            let pair = (old.id.as_str(), new.id.as_str());
            say(&mut s, pair, at(1), LinkState::Linked, 11).unwrap();
            accept_all(&mut s, &r);
            s.leave(&r.id, at(12)).unwrap();
            if is_out {
                say(&mut s, pair, at(1), LinkState::Dismissed, 13).unwrap();
            }
            // No event of the closed session comes after this join, and the server has it.
            joins(&mut s, &r, 14);
            let kept = listed(&old.id, &new.id, LinkState::Linked, (1, 10, 11));
            shows(&mut s, &r, Some(vec![kept]), vec![]);
            if !is_out {
                say(&mut s, pair, at(1), LinkState::Dismissed, 15).unwrap();
            }
            s.queue_links(at(16)).unwrap();
            let sent = puts(&mut s, &r);
            assert_eq!(sent.len(), 1, "taken back out of the team: {is_out}");
            assert_eq!(sent[0].1.state.0, LinkState::Dismissed);
        }
    }

    /// The team has the plan's file by now, as the answer to its write says.
    fn has_the_plan(s: &mut Store, file: &str) {
        let has_it = "UPDATE project_files SET head_version = 1, head_sha256 = 'aa' WHERE id = ?1";
        assert_eq!(s.conn().execute(has_it, [file]).unwrap(), 1);
    }

    /// The team hears of a link's plan once it has that file, also under another id: not while
    /// the file waits here, for a person's yes or to be sent.
    #[test]
    fn a_linked_plan_is_named_once_the_team_has_its_file() {
        let mut s = store();
        let r = shared(&mut s, "app");
        let old = works(&mut s, "app", "old", 1);
        let new = works(&mut s, "app", "new", 10);
        let project = s.ensure_project(&r.id, &|_| false, "p", T0).unwrap();
        let is_the_teams = "UPDATE projects SET home = 'team'";
        s.conn().execute(is_the_teams, []).unwrap();
        for id in ["plan", "moved"] {
            let change = crate::DiskChange {
                project: project.id.clone(),
                path: format!("{id}.md"),
                new_id: id.into(),
                content: Some(crate::DiskStat {
                    sha256: Some(id.into()),
                    size: 3,
                    mtime_ns: 1,
                    executable: false,
                }),
                seen: None,
                made_by: rules::project_file::VersionSource::Folder,
                session: None,
            };
            s.record_change(&change, T0).unwrap();
        }
        let said = LinkSaid {
            from: &old.id,
            to: &new.id,
            stopped_at: at(1),
            back_at: None,
            state: LinkState::Linked,
            plan: Some("plan"),
            first_plan: None,
        };
        s.decide_link(&said, at(11)).unwrap();
        let on_board = listed(&old.id, &new.id, LinkState::Linked, (1, 10, 11));
        shows(&mut s, &r, Some(vec![on_board.clone()]), vec![]);
        let sent = puts(&mut s, &r);
        assert_eq!(sent.len(), 1, "the link itself doesn't wait");
        assert_eq!(sent[0].1.plan, None);
        accept_all(&mut s, &r);
        for id in ["plan", "again", "moved"] {
            match id {
                // The server no longer takes the file's id.
                "again" => drop(s.reissue_file("plan", id).unwrap()),
                "moved" => s.move_linked_plan("again", id).unwrap(),
                _ => {}
            }
            s.queue_links(at(12)).unwrap();
            assert_eq!(puts(&mut s, &r).len(), 0, "{id} is only here");
            has_the_plan(&mut s, id);
            shows(&mut s, &r, Some(vec![on_board.clone()]), vec![]);
            s.queue_links(at(12)).unwrap();
            let sent = puts(&mut s, &r);
            assert_eq!(sent.len(), 1, "{id}");
            assert_eq!(sent[0].1.plan, Some(ProjectFileId::new(id)));
            accept_all(&mut s, &r);
            assert!(!s.queue_links(at(13)).unwrap(), "said once: {id}");
        }
    }

    /// A repository leaves its team while a link to its session waits in another one's outbox: the
    /// team isn't told of it any more, and is once both are in a team again.
    #[test]
    fn a_link_to_a_repository_that_leaves_waits_no_longer() {
        let mut s = store();
        let (app, api) = (shared(&mut s, "app"), shared(&mut s, "api"));
        let old = works(&mut s, "app", "old", 1);
        let new = works(&mut s, "api", "new", 10);
        accept_all(&mut s, &app);
        accept_all(&mut s, &api);
        let pair = (old.id.as_str(), new.id.as_str());
        say(&mut s, pair, at(1), LinkState::Linked, 11).unwrap();
        assert_eq!(puts(&mut s, &app).len(), 1);
        s.leave(&api.id, at(12)).unwrap();
        assert_eq!(puts(&mut s, &app).len(), 0, "it names a session of `api`");
        assert_eq!(own_state(&s), "linked", "the person's word stays here");
        assert!(!s.queue_links(at(13)).unwrap());
        // It comes back with its sessions, and is told again.
        joins(&mut s, &api, 14);
        works(&mut s, "api", "new", 15);
        assert!(s.queue_links(at(16)).unwrap());
        assert_eq!(puts(&mut s, &app).len(), 1);
    }

    /// The team has the link, and only its plan's name still waits when the other repository
    /// leaves. Taken back later, the team still hears that.
    #[test]
    fn a_link_the_team_has_is_taken_back_after_the_other_repository_left() {
        let mut s = store();
        let (app, api) = (shared(&mut s, "app"), shared(&mut s, "api"));
        let old = works(&mut s, "app", "old", 1);
        let new = works(&mut s, "api", "new", 10);
        let project = s.ensure_project(&app.id, &|_| false, "p", T0).unwrap();
        let is_the_teams = "UPDATE projects SET home = 'team'";
        s.conn().execute(is_the_teams, []).unwrap();
        let change = crate::DiskChange {
            project: project.id.clone(),
            path: "plan.md".into(),
            new_id: "plan".into(),
            content: Some(crate::DiskStat {
                sha256: Some("aa".into()),
                size: 3,
                mtime_ns: 1,
                executable: false,
            }),
            seen: None,
            made_by: rules::project_file::VersionSource::Folder,
            session: None,
        };
        s.record_change(&change, T0).unwrap();
        let mut said = LinkSaid {
            from: &old.id,
            to: &new.id,
            stopped_at: at(1),
            back_at: None,
            state: LinkState::Linked,
            plan: Some("plan"),
            first_plan: None,
        };
        s.decide_link(&said, at(11)).unwrap();
        accept_all(&mut s, &app);
        has_the_plan(&mut s, "plan");
        assert!(s.queue_links(at(12)).unwrap());
        s.leave(&api.id, at(13)).unwrap();
        assert_eq!(puts(&mut s, &app).len(), 0);
        said.state = LinkState::Dismissed;
        s.decide_link(&said, at(14)).unwrap();
        let sent = puts(&mut s, &app);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1.state.0, LinkState::Dismissed);
    }

    /// The team that `app` was in before had the link. The one it is in now isn't told while `api`
    /// is in no team, and is once `api` is back.
    #[test]
    fn a_link_that_another_team_had_is_told_to_this_one() {
        let mut s = store();
        let (app, api) = (shared(&mut s, "app"), shared(&mut s, "api"));
        works(&mut s, "app", "old", 1);
        let end = ev("app", "old", HookEvent::End, 2);
        let old = s.apply_event(&end, at(2)).unwrap().session.unwrap();
        let new = works(&mut s, "api", "new", 10);
        let pair = (old.id.as_str(), new.id.as_str());
        say(&mut s, pair, at(1), LinkState::Linked, 11).unwrap();
        accept_all(&mut s, &app);
        accept_all(&mut s, &api);
        s.leave(&app.id, at(12)).unwrap();
        joins(&mut s, &app, 13);
        // The person chose to share its past too.
        let all = "UPDATE join_sessions SET carried = 1 WHERE session_id = ?1";
        assert_eq!(s.conn().execute(all, [&old.id]).unwrap(), 1);
        shows(&mut s, &app, Some(vec![]), vec![]);
        s.queue_links(at(14)).unwrap();
        assert_eq!(puts(&mut s, &app).len(), 1);
        s.leave(&api.id, at(15)).unwrap();
        assert_eq!(puts(&mut s, &app).len(), 0);
        joins(&mut s, &api, 16);
        works(&mut s, "api", "new", 17);
        assert!(s.queue_links(at(18)).unwrap(), "this team has no link");
        assert_eq!(puts(&mut s, &app).len(), 1);
    }

    /// Two sessions of this machine that the person linked in the web app. What waits for the one
    /// that stopped goes to the other here, as for a link that was made here.
    #[test]
    fn a_link_of_the_teams_board_leads_here_too() {
        let mut s = store();
        let r = shared(&mut s, "app");
        let old = works(&mut s, "app", "old", 1);
        let new = works(&mut s, "app", "new", 10);
        let leads = |s: &mut Store| {
            s.read(T0, |tx| session_links::went_on_here(tx, &old))
                .unwrap()
        };
        assert_eq!(leads(&mut s), None);
        let there = listed(&old.id, &new.id, LinkState::Linked, (1, 10, 11));
        shows(&mut s, &r, Some(vec![there]), vec![]);
        assert_eq!(leads(&mut s), Some(new.id.clone()));
        // The other one is of another machine: nothing leads there from here.
        let there = listed(&old.id, "sess-desk", LinkState::Linked, (1, 10, 12));
        shows(&mut s, &r, Some(vec![there]), vec![]);
        assert_eq!(leads(&mut s), None);
    }

    #[test]
    fn a_link_from_before_the_join_says_that_its_source_worked_again() {
        let mut s = store();
        works(&mut s, "app", "old", 1);
        let old = stops(&mut s, "app", "old", 2);
        let new = works(&mut s, "app", "new", 10);
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
        works(&mut s, "app", "old", 20);
        let r = shared(&mut s, "app");
        works(&mut s, "app", "old", 21);
        assert!(s.queue_links(at(22)).unwrap());
        let (_, put) = &puts(&mut s, &r)[0];
        assert_eq!(put.back_at, Some(at(21).into()));
        assert_eq!(put.to_worked_at, at(10).into());
    }

    #[test]
    fn a_stop_from_before_a_takeover_and_one_after_it_are_two() {
        let mut s = store();
        let r = shared(&mut s, "app");
        let mut edit = ev("app", "old", HookEvent::AfterTools, 1);
        edit.paths = vec!["src/a.rs".into()];
        let old = s.apply_event(&edit, at(1)).unwrap().session.unwrap();
        let new = works(&mut s, "app", "new", 10);
        say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
        let item = s.held_claim(&old.id, at(11)).unwrap().unwrap().item_id;
        let limit = rules::takeover::TakeoverReason::Limit;
        let offer = s.offer_takeover(&item, &old.id, limit, at(12)).unwrap();
        s.accept_takeover(&offer.id, &new.id, None, at(13)).unwrap();
        // Opened again, it starts anew, at the same last work.
        let again = opens(&mut s, "old", 14);
        assert_eq!((again.generation, again.worked_at), (2, at(1)));
        say(&mut s, (&again.id, &new.id), at(1), LinkState::Linked, 15).unwrap();
        accept_all(&mut s, &r);
        let links = |s: &mut Store| -> Vec<String> {
            let links = s.session_links(at(20)).unwrap().into_iter();
            links.map(|l| l.from.id).collect()
        };
        assert_eq!(links(&mut s).len(), 2);
        // The first one is taken back on another machine, the second one here.
        let back = listed(&old.id, &new.id, LinkState::Dismissed, (1, 10, 16));
        let kept = listed(&again.id, &new.id, LinkState::Linked, (1, 10, 15));
        shows(&mut s, &r, Some(vec![back, kept]), vec![]);
        assert_eq!(links(&mut s), [again.id.as_str()]);
        let both =
            [&old.id, &again.id].map(|id| listed(id, &new.id, LinkState::Linked, (1, 10, 17)));
        shows(&mut s, &r, Some(both.into()), vec![]);
        say(
            &mut s,
            (&again.id, &new.id),
            at(1),
            LinkState::Dismissed,
            18,
        )
        .unwrap();
        assert_eq!(links(&mut s), [old.id.as_str()]);
    }

    /// `old` stops and is linked to `new`, which rondun then continues in a third session. `new`
    /// opens again after that.
    #[test]
    fn a_link_to_a_session_continued_here_is_one_when_the_server_doesnt_know_of_that() {
        // Whether the team's server made the takeover.
        for is_known in [false, true] {
            let mut s = store();
            let r = shared(&mut s, "app");
            works(&mut s, "app", "old", 1);
            let old = stops(&mut s, "app", "old", 2);
            let mut edit = ev("app", "new", HookEvent::AfterTools, 10);
            edit.paths = vec!["src/a.rs".into()];
            let new = s.apply_event(&edit, at(10)).unwrap().session.unwrap();
            say(&mut s, (&old.id, &new.id), at(1), LinkState::Linked, 11).unwrap();
            let third = works(&mut s, "app", "third", 12);
            let item = s.held_claim(&new.id, at(12)).unwrap().unwrap().item_id;
            let limit = rules::takeover::TakeoverReason::Limit;
            let offer = if is_known {
                s.record_team_offer("t-1", &item, &new.id, limit, at(20), at(12))
            } else {
                s.offer_takeover(&item, &new.id, limit, at(12))
            };
            s.accept_takeover(&offer.unwrap().id, &third.id, None, at(13))
                .unwrap();
            let again = opens(&mut s, "new", 14);
            assert_eq!(again.generation, 2);
            accept_all(&mut s, &r);
            let links = |s: &mut Store| -> Vec<(String, String)> {
                let own = s.session_links(at(20)).unwrap().into_iter();
                let own = own.map(|l| (l.from.id, l.to.id)).collect::<Vec<_>>();
                own.into_iter().chain(shown(s)).collect()
            };
            let made = (old.id.clone(), new.id.clone());
            let to_again = |state, said| listed(&old.id, &again.id, state, (1, 10, said));
            // Who knows of the takeover says that this is another link, made at another machine.
            let expected = match is_known {
                true => vec![made.clone(), (old.id.clone(), again.id.clone())],
                false => vec![made.clone()],
            };
            let board = vec![to_again(LinkState::Linked, 11)];
            shows(&mut s, &r, Some(board), vec![]);
            assert_eq!(links(&mut s), expected, "{is_known}");
            // It is taken back at the other machine.
            let board = vec![to_again(LinkState::Dismissed, 15)];
            shows(&mut s, &r, Some(board), vec![]);
            let expected = if is_known { vec![made] } else { vec![] };
            assert_eq!(links(&mut s), expected, "{is_known}");
        }
    }

    #[test]
    fn the_picker_offers_no_session_of_this_machine_a_second_time() {
        let mut s = store();
        let r = shared(&mut s, "app");
        s.set_person(Some("ana"), T0).unwrap();
        let before = works(&mut s, "app", "before", 1);
        let was = s.machine_id(T0).unwrap();
        s.replace_machine_id(&was, T0).unwrap();
        let mut on_board = elsewhere(&before.id, "ana", Some(1));
        on_board.machine.id = api::MachineId::new(was);
        shows(&mut s, &r, Some(vec![]), vec![on_board]);
        let this = works(&mut s, "app", "this", 10);
        let (_, came_from) = s.link_candidates(&this.id, at(11)).unwrap();
        assert_eq!(came_from.len(), 1);
        let (_, elsewhere) = s.remote_candidates(&this.id, at(11)).unwrap();
        assert_eq!(elsewhere, []);
    }

    #[test]
    fn a_link_of_the_person_who_signed_out_is_not_the_next_ones() {
        let mut s = store();
        let (r, old) = with_the_desk(&mut s);
        say(&mut s, (&old.id, "desk-1"), at(1), LinkState::Linked, 12).unwrap();
        accept_all(&mut s, &r);
        let mine = |s: &mut Store| s.team_links(at(13)).unwrap()[0].mine;
        // Nobody is signed in: no one else could have made it.
        for (person, expected) in [(Some("ana"), true), (Some("bo"), false), (None, true)] {
            s.set_person(person, at(13)).unwrap();
            assert_eq!(mine(&mut s), expected, "{person:?}");
        }
        s.set_person(Some("bo"), at(13)).unwrap();
        let refused = say(&mut s, (&old.id, "desk-1"), at(1), LinkState::Dismissed, 14);
        assert_eq!(code(refused), Code::NotAllowed);
        assert!(puts(&mut s, &r).is_empty());
    }

    #[test]
    fn only_the_persons_own_links_are_taken_back_also_of_two_other_machines() {
        let mut s = store();
        let (r, _) = with_the_desk(&mut s);
        let theirs = {
            let mut l = listed("bo-1", "bo-2", LinkState::Linked, (1, 5, 6));
            let bo = elsewhere("x", "bo", None).person;
            (l.link.from.person, l.link.to.person) = (bo.clone(), bo);
            l
        };
        // The one that stopped is in a repository that isn't on this machine.
        let mut mine = listed("desk-1", "desk-2", LinkState::Linked, (1, 5, 6));
        mine.link.from.repository = Some(there("infra"));
        shows(&mut s, &r, Some(vec![theirs, mine]), vec![]);
        let links = s.team_links(at(7)).unwrap();
        assert_eq!(
            links.iter().map(|l| l.mine).collect::<Vec<_>>(),
            [false, true]
        );
        assert!(links.iter().all(|l| l.current));
        let refused = say(&mut s, ("bo-1", "bo-2"), at(1), LinkState::Dismissed, 8);
        assert_eq!(code(refused), Code::NotAllowed);
        say(&mut s, ("desk-1", "desk-2"), at(1), LinkState::Dismissed, 8).unwrap();
        assert_eq!(s.team_links(at(8)).unwrap().len(), 1);
        let sent = puts(&mut s, &r);
        assert_eq!(sent.len(), 1);
        let named: RepositoryRef =
            serde_json::from_value(sent[0].0.body["repository"].clone()).unwrap();
        assert_eq!(named, there("infra"));
    }

    #[test]
    fn a_link_between_two_repositories_shows_once_and_is_taken_back_on_both_boards() {
        let mut s = store();
        let app = shared(&mut s, "app");
        let api = shared(&mut s, "api");
        s.set_person(Some("ana"), T0).unwrap();
        works(&mut s, "app", "old", 1);
        let old = stops(&mut s, "app", "old", 2);
        let link = || {
            let mut l = listed(&old.id, "desk-1", LinkState::Linked, (1, 10, 11));
            l.link.to.repository = Some(there("api"));
            l
        };
        shows(&mut s, &app, Some(vec![link()]), vec![]);
        shows(&mut s, &api, Some(vec![link()]), vec![]);
        assert_eq!(s.team_links(at(12)).unwrap().len(), 1);
        say(&mut s, (&old.id, "desk-1"), at(1), LinkState::Dismissed, 13).unwrap();
        assert!(s.team_links(at(13)).unwrap().is_empty());
        assert!(!s.open_stops(at(13)).unwrap().is_empty());
        assert_eq!((puts(&mut s, &app).len(), puts(&mut s, &api).len()), (1, 0));
        // Neither board brings it back while the server doesn't know.
        shows(&mut s, &api, Some(vec![link()]), vec![]);
        assert!(s.team_links(at(13)).unwrap().is_empty());
        // Both list it as taken back. Linked again here, it counts once.
        accept_all(&mut s, &app);
        let taken_back = || {
            let mut l = link();
            (l.state, l.said_at) = (LinkState::Dismissed.into(), at(13).into());
            l
        };
        let desk = vec![elsewhere("desk-1", "ana", Some(10))];
        shows(&mut s, &app, Some(vec![taken_back()]), vec![]);
        shows(&mut s, &api, Some(vec![taken_back()]), desk);
        say(&mut s, (&old.id, "desk-1"), at(1), LinkState::Linked, 14).unwrap();
        assert_eq!(s.team_links(at(14)).unwrap().len(), 1);
        assert_eq!(s.ledger_facts(T0, "", None, T0).unwrap().links, [at(14)]);
    }
}
