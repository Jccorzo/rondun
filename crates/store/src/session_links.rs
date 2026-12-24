//! Links between sessions (`rules::session_link`, the table `session_links`): what the person said
//! about a pair, and the facts rondun needs to ask about one. A link changes no session, claim,
//! stop or takeover. What waits for a session that is over goes to the linked one
//! (`sent::Lines::way`). Which project a repository is in is another link: `project_links`.

use crate::{Result, SessionRow, Store, deliveries, sent, sessions, team_links};
use rules::session::{SessionState, is_fresh, session_word};
use rules::session_link::{self as link, LinkState};
use rules::takeover::TakeoverState;
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::HashSet;

/// The most links the store reads at once, the newest first.
const LINKS_LIMIT: i64 = 500;
/// The most sessions of one list the person chooses from, and the most rondun looks at to ask.
const CANDIDATES_LIMIT: usize = 200;
const ASKED_LIMIT: usize = 50;
/// The most sessions kept for one earlier stop.
const MEANWHILE_LIMIT: i64 = 20;

/// A link the person made, with both sessions as they are now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkRow {
    pub from: SessionRow,
    pub to: SessionRow,
    /// The last work of `from` when it was linked.
    pub from_at: Millis,
    /// For a link of an earlier stop: when `from` worked again, so the work came back.
    pub back_at: Option<Millis>,
    /// The plan `from` worked on: the work, and so the plan, went on in `to`.
    pub plan_file: Option<String>,
    /// `rules::session_link::is_current`, now.
    pub current: bool,
}

/// A plan that came to a session with a link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedPlan {
    pub file: String,
    /// The last work of the link's source when it stopped.
    pub from_at: Millis,
    /// The link is of an earlier stop, so the work and its plan went back since.
    pub went_back: bool,
}

/// What the person said about a pair of sessions, for [`Store::decide_link`].
#[derive(Clone, Copy, Debug)]
pub struct LinkSaid<'a> {
    pub from: &'a str,
    pub to: &'a str,
    /// The last work of `from` as the person saw it, or that of its earlier stop.
    pub stopped_at: Millis,
    /// For an earlier stop: when `from` worked again.
    pub back_at: Option<Millis>,
    pub state: LinkState,
    /// The plan the person chose to go with the link.
    pub plan: Option<&'a str>,
    /// The plan that goes with a new link when they chose none.
    pub first_plan: Option<&'a str>,
}

/// How near the repository of another session is, the nearest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Near {
    SameRepository,
    /// Another repository of the same project.
    SameProject,
    Elsewhere,
}

/// A session the person may choose in the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkCandidate {
    pub other: SessionRow,
    pub near: Near,
    /// The last work of the link's source when it stopped.
    pub stopped_at: Millis,
    /// For an earlier stop: when the source worked again.
    pub back_at: Option<Millis>,
}

/// What a session did after another one's last work.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkAfter {
    /// Its first work.
    pub worked_at: Option<Millis>,
    /// The last time it edited a file of the repository, not a project file.
    pub edited_at: Option<Millis>,
    /// When it claimed the item the other one held last.
    pub claimed_item_at: Option<Millis>,
    /// A link says the other one's work came from this session's conversation.
    pub came_from: bool,
    /// The person's messages in it, in order, each with its time.
    pub prompts: Vec<(Millis, String)>,
}

/// The states of a takeover that continued its session, for an SQL `IN`.
fn continued_by() -> String {
    let words = [TakeoverState::Accepted, TakeoverState::Confirmed];
    words.map(|s| format!("'{}'", s.as_str())).join(",")
}

/// Two rows of one conversation. A tool that closes a conversation and opens it again gets a new
/// row, with the next `generation`; a link is about the conversation, so it shows the newest.
pub(crate) fn same(a: &str, b: &str) -> String {
    format!(
        "{a}.repository_id = {b}.repository_id AND {a}.agent = {b}.agent
         AND {a}.machine_id = {b}.machine_id AND {a}.external_id = {b}.external_id"
    )
}

/// Two rows of one conversation that rondun didn't continue in another session between them: the
/// work before that is no longer this conversation's.
pub(crate) fn same_run(a: &str, b: &str) -> String {
    same_until(a, b, &is_taken_over("o"))
}

/// Two rows of one conversation, with none between them, `o`, that is `continued`.
fn same_until(a: &str, b: &str, continued: &str) -> String {
    format!(
        "{} AND NOT EXISTS (SELECT 1 FROM sessions o
            WHERE {} AND o.generation >= min({a}.generation, {b}.generation)
              AND o.generation < max({a}.generation, {b}.generation) AND {continued})",
        same(a, b),
        same("o", b),
    )
}

/// The rows of the run of the session in the parameter `id`, with `id` itself: a session of
/// another machine has no row here.
pub(crate) fn run_of(id: &str) -> String {
    rows_like(id, &same_run("t", "s"))
}

/// [`run_of`], as the team's server has it: nobody tells it of a takeover made only on this
/// machine, so there the conversation goes on after one.
pub(crate) fn run_there(id: &str) -> String {
    let known_there = format!(
        "{} AND NOT EXISTS (SELECT 1 FROM takeovers k
            WHERE k.from_session = o.id AND k.on_server = 0 AND k.state IN ({}))",
        is_taken_over("o"),
        continued_by()
    );
    rows_like(id, &same_until("t", "s", &known_there))
}

/// The session in the parameter `id`, and each `t` that is `alike` it, `s`.
fn rows_like(id: &str, alike: &str) -> String {
    format!(
        "(SELECT {id} UNION ALL
          SELECT t.id FROM sessions s JOIN sessions t ON {alike} WHERE s.id = {id})"
    )
}

/// Whether `t` is `s`, or an earlier row of its run.
fn since_continued(t: &str, s: &str) -> String {
    format!("{t}.generation <= {s}.generation AND {}", same_run(t, s))
}

/// A session's mark (`rules::session_link`), and the time of that work.
pub(crate) fn mark(s: &str) -> String {
    format!("coalesce({s}.worked_seq, {s}.last_event_seq)")
}

pub(crate) fn worked_at(s: &str) -> String {
    format!("coalesce({s}.worked_at, {s}.last_event_at)")
}

/// Whether the conversation of `s` did any work. Opening one sets its mark too, so the mark alone
/// doesn't say it. A failed turn is work, whatever came before it.
fn did_work(s: &str) -> String {
    format!(
        "({s}.state = '{}' OR EXISTS (SELECT 1 FROM sessions w
            WHERE {} AND ({} > w.started_at
              OR EXISTS (SELECT 1 FROM prompts WHERE session_id = w.id
                         UNION ALL SELECT 1 FROM touches WHERE session_id = w.id))))",
        SessionState::Paused.as_str(),
        same("w", s),
        worked_at("w")
    )
}

/// [`Near`] as a number, of the repository of `s` to the one in the parameter `this`.
pub(crate) fn near(s: &str, this: &str) -> String {
    format!(
        "CASE WHEN {s}.repository_id = {this} THEN 0
              WHEN {s}.repository_id IN ({}) THEN 1 ELSE 2 END",
        project_of(this)
    )
}

/// The repositories of the project of the repository in the parameter `this`.
fn project_of(this: &str) -> String {
    format!(
        "SELECT b.repository_id FROM project_repositories a
         JOIN project_repositories b ON b.project_id = a.project_id
         WHERE a.repository_id = {this}"
    )
}

pub(crate) fn near_of(n: i64) -> Near {
    match n {
        0 => Near::SameRepository,
        1 => Near::SameProject,
        _ => Near::Elsewhere,
    }
}

/// Whether rondun continued this session: a takeover closed it, or one was accepted from it
/// after it had ended.
fn is_taken_over(s: &str) -> String {
    format!(
        "({s}.state = '{}' OR EXISTS (SELECT 1 FROM takeovers k
            WHERE k.from_session = {s}.id AND k.state IN ({})))",
        SessionState::TakenOver.as_str(),
        continued_by()
    )
}

pub(crate) fn taken_over(tx: &Transaction<'_>, s: &SessionRow) -> Result<bool> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {} FROM sessions s WHERE s.id = ?1",
        is_taken_over("s")
    ))?;
    Ok(stmt.query_row([&s.id], |r| r.get(0))?)
}

/// The newest row of a session's conversation. One that rondun continued in another session is
/// the last of its own: opened again after that, the conversation starts anew.
pub(crate) fn newest(tx: &Transaction<'_>, session: &str) -> Result<SessionRow> {
    let id: Option<String> = tx
        .prepare_cached(&format!(
            "SELECT t.id FROM sessions s JOIN sessions t ON {} AND t.generation > s.generation
             WHERE s.id = ?1 ORDER BY t.generation DESC LIMIT 1",
            same_run("t", "s")
        ))?
        .query_row([session], |r| r.get(0))
        .optional()?;
    sessions::get(tx, id.as_deref().unwrap_or(session))
}

/// [`newest`], when the session is one of this machine.
pub(crate) fn newest_here(tx: &Transaction<'_>, session: &str) -> Result<Option<SessionRow>> {
    match newest(tx, session) {
        Err(e) if e.code() == Some(Code::NotFound) => Ok(None),
        found => found.map(Some),
    }
}

/// Whether a link says that the work of `from`'s conversation went on in `to`'s.
fn went_on(tx: &Transaction<'_>, from: &SessionRow, to: &SessionRow) -> Result<bool> {
    Ok(tx
        .prepare_cached(&format!(
            "SELECT EXISTS (SELECT 1 FROM sessions a
               JOIN sessions f ON {}
               JOIN session_links l ON l.from_session = f.id
               JOIN sessions t ON t.id = l.to_session
               JOIN sessions b ON {}
               WHERE a.id = ?1 AND b.id = ?2 AND l.state = 'linked')",
            same("f", "a"),
            same("t", "b")
        ))?
        .query_row([&from.id, &to.id], |r| r.get(0))?)
}

/// The links that say `linked`: the ones out of `from`'s conversation, or all of them. Newest
/// stop first.
fn linked(tx: &Transaction<'_>, from: Option<&SessionRow>) -> Result<Vec<LinkRow>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT from_session, to_session, from_at, to_mark, plan_file, back_at FROM session_links
         WHERE state = 'linked' AND (?1 IS NULL OR from_session IN (
           SELECT f.id FROM sessions s JOIN sessions f ON {} WHERE s.id = ?1))
         ORDER BY from_at DESC, from_session LIMIT ?2",
        same("f", "s")
    ))?;
    let mut rows = stmt.query(params![from.map(|s| &s.id), LINKS_LIMIT])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let from = newest(tx, &r.get::<_, String>(0)?)?;
        let to = newest(tx, &r.get::<_, String>(1)?)?;
        out.push(LinkRow {
            from_at: Millis(r.get(2)?),
            current: link::is_current(taken_over(tx, &from)?, from.mark, r.get(3)?),
            plan_file: r.get(4)?,
            back_at: r.get::<_, Option<i64>>(5)?.map(Millis),
            from,
            to,
        });
    }
    Ok(out)
}

/// The link that says where this session's work is now.
fn current(tx: &Transaction<'_>, s: &SessionRow) -> Result<Option<LinkRow>> {
    let mut links = linked(tx, Some(s))?.into_iter();
    Ok(links.find(|l| l.current && l.from.id == s.id))
}

/// Whether the person said that this session's work went on in another one, and it still is
/// there.
pub(crate) fn is_continued(tx: &Transaction<'_>, s: &SessionRow) -> Result<bool> {
    Ok(current(tx, s)?.is_some() || team_links::is_continued(tx, s)?)
}

/// The session of this machine that the person said this one's work went on in, while it still is
/// there. `None` also for one of another machine.
pub(crate) fn went_on_here(tx: &Transaction<'_>, s: &SessionRow) -> Result<Option<String>> {
    match current(tx, s)? {
        Some(l) => Ok(Some(l.to.id)),
        None => team_links::went_on_here(tx, s),
    }
}

/// Every session [`is_continued`] says so of.
pub(crate) fn continued(tx: &Transaction<'_>) -> Result<HashSet<String>> {
    let mut out = team_links::continued(tx)?;
    let links = linked(tx, None)?.into_iter();
    out.extend(links.filter(|l| l.current).map(|l| l.from.id));
    Ok(out)
}

/// The link that stands while `from`'s conversation has this mark, by its row, and the session it
/// says the work went on in.
pub(crate) fn link_at(
    tx: &Transaction<'_>,
    from: &SessionRow,
    mark: i64,
) -> Result<Option<(i64, SessionRow)>> {
    let row: Option<(i64, String)> = tx
        .prepare_cached(&format!(
            "SELECT l.rowid, l.to_session FROM sessions s JOIN sessions f ON {}
             JOIN session_links l ON l.from_session = f.id
             WHERE s.id = ?1 AND l.state = 'linked' AND l.from_mark <= ?2 AND l.to_mark > ?2
             ORDER BY l.from_mark DESC LIMIT 1",
            since_continued("f", "s")
        ))?
        .query_row(params![from.id, mark], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    row.map(|(id, to)| Ok((id, newest(tx, &to)?))).transpose()
}

/// The sessions `this` may be linked to at its present stop: `after`, those that worked after
/// it, none once its work went on somewhere; or those that didn't and whose work is still
/// theirs. One of each conversation, the newest. The nearest repository first, then the one that
/// worked last. `asked`: only in its project, and only conversations that had started by then.
fn candidates(
    tx: &Transaction<'_>,
    this: &SessionRow,
    after: bool,
    asked: Option<Millis>,
) -> Result<Vec<LinkCandidate>> {
    if after && (taken_over(tx, this)? || is_continued(tx, this)?) {
        return Ok(Vec::new());
    }
    let (only_near, most) = match asked {
        Some(_) => (
            format!(
                "AND s.repository_id IN (SELECT ?1 UNION ALL {})",
                project_of("?1")
            ),
            ASKED_LIMIT,
        ),
        None => (String::new(), CANDIDATES_LIMIT),
    };
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT s.id, {near} AS near FROM sessions s
         WHERE {mark} <> ?2 AND ({mark} > ?2) = ?3 AND s.parent_external_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM sessions t
             WHERE {conversation} AND t.generation > s.generation)
           AND EXISTS (SELECT 1 FROM sessions t WHERE {conversation} AND t.started_at <= ?4)
           AND (?3 OR NOT {is_taken_over}) {only_near}
         ORDER BY near, {mark} DESC, s.id",
        near = near("s", "?1"),
        mark = mark("s"),
        conversation = same("t", "s"),
        is_taken_over = is_taken_over("s"),
    ))?;
    let mut rows = stmt.query(params![
        this.repository_id,
        this.mark,
        after,
        asked.map_or(i64::MAX, |t| t.0)
    ])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()?
        && out.len() < most
    {
        let other = sessions::get(tx, &r.get::<_, String>(0)?)?;
        if link::may_pair(&end(this), &end(&other)).is_ok() && (after || !is_continued(tx, &other)?)
        {
            out.push(LinkCandidate {
                near: near_of(r.get(1)?),
                stopped_at: if after { this } else { &other }.worked_at,
                back_at: None,
                other,
            });
        }
    }
    Ok(out)
}

/// The earlier stops that no link stands for: those of `this` conversation (`its_own`), with the
/// sessions that worked meanwhile; or those of other ones that this one worked in. In the order
/// of [`candidates`], the newest stop first.
fn earlier_candidates(
    tx: &Transaction<'_>,
    this: &SessionRow,
    its_own: bool,
) -> Result<Vec<LinkCandidate>> {
    let (mine, other) = if its_own {
        ("session_id", "other_session")
    } else {
        ("other_session", "session_id")
    };
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT o.id, {near} AS near, e.at, e.back_at
         FROM sessions s JOIN sessions t ON {this_one}
         JOIN earlier_stops e ON e.{mine} = t.id
         JOIN sessions o ON o.id = e.{other}
         JOIN sessions stopped ON stopped.id = e.session_id
         WHERE s.id = ?1 AND NOT EXISTS (SELECT 1 FROM sessions f
             JOIN session_links l ON l.from_session = f.id
             WHERE {conversation} AND l.state = 'linked'
               AND l.from_mark <= e.mark AND l.to_mark > e.mark)
           AND NOT EXISTS (SELECT 1 FROM sessions f
             JOIN team_links l ON l.from_session = f.id
             WHERE {conversation} AND l.state = 'linked'
               AND l.from_at <= e.at AND l.to_at > e.at)
         ORDER BY near, e.mark DESC, e.other_mark DESC, o.id LIMIT ?3",
        near = near("o", "?2"),
        this_one = since_continued("t", "s"),
        conversation = same("f", "stopped"),
    ))?;
    let mut rows = stmt.query(params![
        this.id,
        this.repository_id,
        CANDIDATES_LIMIT as i64
    ])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let other = newest(tx, &r.get::<_, String>(0)?)?;
        if link::may_pair(&end(this), &end(&other)).is_ok() {
            out.push(LinkCandidate {
                other,
                near: near_of(r.get(1)?),
                stopped_at: Millis(r.get(2)?),
                back_at: Some(Millis(r.get(3)?)),
            });
        }
    }
    Ok(out)
}

/// Keeps the stop that a prompt ends, when the person may link it later
/// (`rules::session_link::ends_a_stop`), with the sessions that worked meanwhile. `before`: the
/// session as it was; `lease`: its repository's; `back`: the prompt's number, and its time.
///
/// The stop lasted from the session's last work to this prompt, whenever the prompt is read: a
/// start hook in between doesn't make it shorter, nor the spool longer.
pub(crate) fn keep_ended_stop(
    tx: &Transaction<'_>,
    before: &SessionRow,
    lease: Millis,
    back: (i64, Millis),
) -> Result<()> {
    let word = session_word(before.status, is_fresh(before.worked_at, lease, back.1));
    // Opened again and not worked in since: its mark is from before.
    let reopened = before.started_at.is_after(before.worked_at);
    // A script's own runs are no stops of a person.
    if !before.attended || before.is_child || !link::ends_a_stop(before.state, word, reopened) {
        return Ok(());
    }
    tx.prepare_cached(&format!(
        "INSERT INTO earlier_stops (session_id, mark, at, back_mark, back_at,
                                    other_session, other_mark, other_at)
         SELECT s.id, {this}, {this_at}, ?2, ?3, o.id, min({mark}, ?2), min({worked_at}, ?3)
         FROM sessions s JOIN sessions o ON {mark} > {this} AND NOT ({same_one})
         WHERE s.id = ?1 AND o.attended = 1 AND o.parent_external_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM sessions t
             WHERE {conversation} AND t.generation > o.generation)
           AND {this_worked} AND {other_worked}
           -- One that rondun continued went on there.
           AND NOT EXISTS (SELECT 1 FROM sessions t
             WHERE {earlier} AND {its_mark} = {this} AND {is_taken_over})
         -- Those of its own repository first: work elsewhere never pushes them out.
         ORDER BY o.repository_id <> s.repository_id, {mark} DESC, o.id LIMIT ?4",
        this = mark("s"),
        this_at = worked_at("s"),
        mark = mark("o"),
        worked_at = worked_at("o"),
        same_one = same("o", "s"),
        conversation = same("t", "o"),
        earlier = same("t", "s"),
        its_mark = mark("t"),
        this_worked = did_work("s"),
        other_worked = did_work("o"),
        is_taken_over = is_taken_over("t"),
    ))?
    .execute(params![before.id, back.0, back.1.0, MEANWHILE_LIMIT])?;
    Ok(())
}

/// The two ends of a link as it is kept: the rows of the sessions, and their marks when `from`
/// stopped and when `to` had worked last.
struct Stop {
    from: String,
    mark: i64,
    to: String,
    to_mark: i64,
}

/// The earlier stop of `from`'s conversation that ended at `back_at`, with `to`'s work meanwhile.
fn earlier_stop(
    tx: &Transaction<'_>,
    from: &SessionRow,
    to: &SessionRow,
    at: Millis,
    back_at: Millis,
) -> Result<Option<Stop>> {
    Ok(tx
        .prepare_cached(&format!(
            "SELECT e.session_id, e.mark, e.other_session, e.other_mark
             FROM sessions a JOIN sessions s ON {}
             JOIN earlier_stops e ON e.session_id = s.id
             JOIN sessions t ON t.id = e.other_session
             JOIN sessions b ON {}
             WHERE a.id = ?1 AND b.id = ?2 AND e.at = ?3 AND e.back_at = ?4 LIMIT 1",
            since_continued("s", "a"),
            same("t", "b")
        ))?
        .query_row(params![from.id, to.id, at.0, back_at.0], |r| {
            Ok(Stop {
                from: r.get(0)?,
                mark: r.get(1)?,
                to: r.get(2)?,
                to_mark: r.get(3)?,
            })
        })
        .optional()?)
}

pub(crate) fn end(s: &SessionRow) -> link::End<'_> {
    link::End {
        session: &s.id,
        machine: &s.machine_id,
        agent: s.agent,
        conversation: &s.external_id,
        is_child: s.is_child,
        mark: s.mark,
    }
}

/// When what the person says about a pair counts as said: now, but never before what was said of
/// it last. They answer that, and this machine's clock may be behind the one it was said by.
fn said_at(tx: &Transaction<'_>, said: &LinkSaid<'_>, now: Millis) -> Result<Millis> {
    let last: Option<i64> = tx
        .prepare_cached(&format!(
            "SELECT max(at) FROM (SELECT from_session, to_session, from_at, at FROM session_links
               UNION ALL SELECT from_session, to_session, from_at, at FROM team_links)
             WHERE from_at = ?3 AND from_session IN {} AND to_session IN {}",
            run_of("?1"),
            run_of("?2")
        ))?
        .query_row(params![said.from, said.to, said.stopped_at.0], |r| r.get(0))?;
    Ok(last.map_or(now, |last| now.max(Millis(last))))
}

/// [`Store::decide_link`] for two sessions of this machine, inside a write.
fn decide(
    tx: &Transaction<'_>,
    from: &SessionRow,
    to: &SessionRow,
    said: &LinkSaid<'_>,
    now: Millis,
) -> Result<()> {
    if said.state == LinkState::Dismissed {
        link::may_pair(&end(from), &end(to))?;
        // A link of the past is taken back by the time it was made for.
        let changed = tx.execute(
            &format!(
                "UPDATE session_links SET state = ?4, at = ?5
                 WHERE from_at = ?3 AND from_session IN {} AND to_session IN {}",
                run_of("?1"),
                run_of("?2")
            ),
            params![
                from.id,
                to.id,
                said.stopped_at.0,
                said.state.as_str(),
                now.0
            ],
        )?;
        if changed > 0 {
            return Ok(());
        }
    }
    let stale = || Refusal::new(Code::Stale);
    let stop = match said.back_at {
        Some(back_at) => {
            Some(earlier_stop(tx, from, to, said.stopped_at, back_at)?.ok_or_else(stale)?)
        }
        None => (from.worked_at == said.stopped_at).then(|| Stop {
            from: from.id.clone(),
            mark: from.mark,
            to: to.id.clone(),
            to_mark: to.mark,
        }),
    };
    if said.state == LinkState::Linked {
        let mark = stop.as_ref().map_or(from.mark, |s| s.mark);
        let stands = link_at(tx, from, mark)?;
        if let Some((row, linked)) = &stands
            && linked.id == to.id
        {
            if let Some(plan) = said.plan {
                // The team is told of the link again, with the other plan.
                tx.execute(
                    "UPDATE session_links SET plan_file = ?2, sent = NULL
                     WHERE rowid = ?1 AND plan_file IS NOT ?2",
                    params![row, plan],
                )?;
            }
            return Ok(());
        }
        let mut linked_to = stands.map(|(_, to)| to.agent);
        if linked_to.is_none()
            && let Some((session, agent)) = team_links::standing(tx, &from.id, said.stopped_at)?
        {
            if newest_here(tx, &session)?.is_some_and(|s| s.id == to.id) {
                return Ok(());
            }
            linked_to = agent;
        }
        if said.back_at.is_some() {
            link::may_link_earlier(&end(from), &end(to), linked_to)?;
        } else {
            let taken_over = taken_over(tx, from)?;
            let seen = stop.is_some();
            link::may_link(&end(from), &end(to), seen, taken_over, linked_to)?;
        }
    }
    let stop = stop.ok_or_else(stale)?;
    // A pair has one row for a stop, also when it was spoken of under earlier sessions of its
    // conversations: a board would answer either.
    tx.execute(
        &format!(
            "DELETE FROM session_links
             WHERE from_at = ?3 AND from_session IN {} AND to_session IN {}",
            run_of("?1"),
            run_of("?2")
        ),
        params![stop.from, stop.to, said.stopped_at.0],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO session_links (from_session, from_mark, from_at, to_session,
                                               to_mark, state, plan_file, at, back_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            stop.from,
            stop.mark,
            said.stopped_at.0,
            stop.to,
            stop.to_mark,
            said.state.as_str(),
            said.plan.or(said.first_plan),
            now.0,
            said.back_at.map(|t| t.0)
        ],
    )?;
    team_links::forget(tx, &from.id, &to.id, said.stopped_at)?;
    if said.state == LinkState::Linked && said.back_at.is_none() {
        hide_stop(tx, &from.id, now)?;
    }
    Ok(())
}

/// [`Store::decide_link`], but for what waits for the session that stopped.
fn keep_said(tx: &Transaction<'_>, said: &LinkSaid<'_>, now: Millis) -> Result<()> {
    let at = said_at(tx, said, now)?;
    if said.state == LinkState::Dismissed && team_links::take_back(tx, said, at)? {
        return Ok(());
    }
    let ends = (newest_here(tx, said.from)?, newest_here(tx, said.to)?);
    let (Some(from), Some(to)) = ends else {
        return team_links::decide(tx, said, at);
    };
    decide(tx, &from, &to, said, at)?;
    team_links::queue(tx)?;
    Ok(())
}

/// The person knows of the stop their link is about: taking the link back doesn't notify them
/// hours later. The stop stays as it is, hidden while the link is current.
pub(crate) fn hide_stop(tx: &Transaction<'_>, session: &str, now: Millis) -> Result<()> {
    tx.execute(
        "UPDATE stops SET notified_at = ?2
         WHERE session_id = ?1 AND state = 'open' AND notified_at IS NULL",
        params![session, now.0],
    )?;
    Ok(())
}

/// The plan file `from` is `to` now, under another id: the links that carry it follow. The core's
/// next round tells the team, once it has the file under that id ([`team_links::queue`]).
pub(crate) fn move_plan(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    tx.execute(
        "UPDATE session_links SET plan_file = ?2 WHERE plan_file = ?1",
        params![from, to],
    )?;
    Ok(())
}

impl Store {
    /// The links the person made, those of the past too, newest stop first.
    pub fn session_links(&mut self, now: Millis) -> Result<Vec<LinkRow>> {
        self.read(now, |tx| linked(tx, None))
    }

    /// The newest row of a session's conversation, closed and opened again since: itself when it
    /// wasn't. One that rondun continued in another session is the last of its own.
    pub fn newest_session(&mut self, session: &str, now: Millis) -> Result<SessionRow> {
        self.read(now, |tx| newest(tx, session))
    }

    /// The rows a conversation had before this one, newest first, down to one that rondun
    /// continued in another session: that work is no longer this conversation's.
    pub fn earlier_sessions(
        &mut self,
        session: &SessionRow,
        now: Millis,
    ) -> Result<Vec<SessionRow>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT t.id FROM sessions s JOIN sessions t ON {} AND t.generation < s.generation
                 WHERE s.id = ?1 ORDER BY t.generation DESC",
                same("t", "s")
            ))?;
            let mut rows = stmt.query([&session.id])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let s = sessions::get(tx, &r.get::<_, String>(0)?)?;
                if taken_over(tx, &s)? {
                    break;
                }
                out.push(s);
            }
            Ok(out)
        })
    }

    /// Keeps what the person said about a pair: the work of `from` went on in `to`, or it
    /// didn't. Both are conversations: said about an older session of one, it is kept for the
    /// newest. The same thing said twice changes nothing, but another plan chosen for a link
    /// that stands. One of them may be the person's on another machine. What the team should
    /// hear is queued in the same write.
    pub fn decide_link(&mut self, said: &LinkSaid<'_>, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            keep_said(tx, said, now)?;
            // What waits for `from` goes to `to`, or comes back. No event of the team brings a
            // round that would see to it.
            if let Some(from) = newest_here(tx, said.from)?
                && let Some((board, seq)) = sent::copy(tx, &from.repository_id)?
            {
                deliveries::hand_on(tx, &from.repository_id, &board, seq, false, now)?;
            }
            Ok(())
        })
    }

    /// The sessions a person may choose for this one, open or ended, of every repository of this
    /// machine; never a subagent. The first list: where its work may have gone on, after its last
    /// work and then while an earlier stop lasted. The second one: where its work may have come
    /// from, those that did nothing since, and then those that worked again. Each the nearest
    /// repository first, then the newest.
    pub fn link_candidates(
        &mut self,
        session: &str,
        now: Millis,
    ) -> Result<(Vec<LinkCandidate>, Vec<LinkCandidate>)> {
        self.read(now, |tx| {
            let this = sessions::get(tx, session)?;
            let mut went_on = candidates(tx, &this, true, None)?;
            went_on.extend(earlier_candidates(tx, &this, true)?);
            let mut came_from = candidates(tx, &this, false, None)?;
            came_from.extend(earlier_candidates(tx, &this, false)?);
            Ok((went_on, came_from))
        })
    }

    /// The sessions rondun may ask about for this one: in its repository and the others of its
    /// project, those that worked after it and had started by `until`.
    pub fn worked_after(
        &mut self,
        session: &SessionRow,
        until: Millis,
        now: Millis,
    ) -> Result<Vec<SessionRow>> {
        let found = self.read(now, |tx| candidates(tx, session, true, Some(until)))?;
        Ok(found.into_iter().map(|c| c.other).collect())
    }

    /// The plans that came to a session, or to an earlier one of its conversation, with the
    /// links to it, the newest link first. Each stays the session's until the person takes the
    /// link back, or rondun continues the conversation in another session.
    pub fn linked_plans(&mut self, to: &str) -> Result<Vec<LinkedPlan>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT l.plan_file, l.from_at, l.back_at IS NOT NULL FROM sessions s
                 JOIN sessions t ON {}
                 JOIN session_links l ON l.to_session = t.id
                 WHERE s.id = ?1 AND l.state = 'linked' AND l.plan_file IS NOT NULL
                 ORDER BY l.from_at DESC, l.from_session LIMIT ?2",
                since_continued("t", "s")
            ))?;
            let rows = stmt.query_map(params![to, LINKS_LIMIT], |r| {
                Ok(LinkedPlan {
                    file: r.get(0)?,
                    from_at: Millis(r.get(1)?),
                    went_back: r.get(2)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The pairs of this conversation's present stop that the person dismissed: every session
    /// of the other conversations.
    pub fn dismissed_links(&mut self, from: &SessionRow) -> Result<HashSet<String>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT b.id FROM sessions s
                 JOIN sessions f ON {}
                 JOIN session_links l ON l.from_session = f.id
                 JOIN sessions t ON t.id = l.to_session
                 JOIN sessions b ON {}
                 WHERE s.id = ?1 AND l.from_mark = ?2 AND l.state = 'dismissed'",
                same("f", "s"),
                same("b", "t")
            ))?;
            let rows = stmt.query_map(params![from.id, from.mark], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// What `session`'s conversation did after the last work of `source`'s.
    pub fn work_after(
        &mut self,
        source: &SessionRow,
        session: &SessionRow,
        now: Millis,
    ) -> Result<WorkAfter> {
        self.read(now, |tx| {
            let all_of = |session: &str| {
                format!(
                    "(SELECT t.id FROM sessions s JOIN sessions t ON {} WHERE s.id = {session})",
                    same("t", "s")
                )
            };
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT at, text FROM prompts WHERE session_id IN {} AND seq > ?2 ORDER BY seq",
                all_of("?1")
            ))?;
            let prompts = stmt
                .query_map(params![session.id, source.mark], |r| {
                    Ok((Millis(r.get(0)?), r.get(1)?))
                })?
                .collect::<rusqlite::Result<Vec<(Millis, String)>>>()?;
            let (first, last): (Option<i64>, Option<i64>) = tx
                .prepare_cached(&format!(
                    "SELECT min(CASE WHEN first_at > ?2 THEN first_at ELSE last_at END),
                            max(last_at)
                     FROM touches
                     WHERE session_id IN {} AND last_at > ?2 AND path NOT LIKE '.rondun/%'",
                    all_of("?1")
                ))?
                .query_row(params![session.id, source.worked_at.0], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            let claimed: Option<i64> = tx
                .prepare_cached(&format!(
                    "SELECT min(c.created_at) FROM claims c
                     WHERE c.session_id IN {} AND c.created_at > ?2
                       AND c.item_id = (SELECT item_id FROM claims WHERE session_id IN {}
                                        ORDER BY created_at DESC, rowid DESC LIMIT 1)",
                    all_of("?1"),
                    all_of("?3")
                ))?
                .query_row(params![session.id, source.worked_at.0, source.id], |r| {
                    r.get(0)
                })?;
            let worked_at = prompts
                .first()
                .map(|(at, _)| *at)
                .into_iter()
                .chain(first.map(Millis))
                .chain((session.mark > source.mark).then_some(session.worked_at))
                .min();
            Ok(WorkAfter {
                worked_at,
                edited_at: last.map(Millis),
                claimed_item_at: claimed.map(Millis),
                came_from: went_on(tx, session, source)?,
                prompts,
            })
        })
    }

    /// The sessions that edited a file of their repository.
    pub fn sessions_with_edits(&mut self) -> Result<HashSet<String>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT DISTINCT session_id FROM touches WHERE path NOT LIKE '.rondun/%'",
            )?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// A plan file that moved to another project is another file ([`move_plan`]).
    pub fn move_linked_plan(&mut self, from: &str, to: &str) -> Result<()> {
        self.write(Millis::ZERO, |tx| move_plan(tx, from, to))
    }

    /// The checkout folder a session works in: the one its hooks named, or the repository's only
    /// one. `None` when it could be any of several.
    pub fn session_folder(&mut self, session: &SessionRow) -> Result<Option<String>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(
                "SELECT coalesce((SELECT folder FROM loop_watch WHERE session_id = ?1),
                   (SELECT max(folder) FROM checkouts WHERE repository_id = ?2
                    HAVING count(*) = 1))",
            )?;
            Ok(stmt.query_row(params![session.id, session.repository_id], |r| r.get(0))?)
        })
    }

    /// Accepted takeovers between two sessions of this machine: the old one, the new one, and
    /// when.
    pub fn takeovers_accepted(&mut self) -> Result<Vec<(String, String, Millis)>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT from_session, to_session, coalesce(accepted_at, offered_at) FROM takeovers
                 WHERE state IN ({}) AND from_session IN (SELECT id FROM sessions)",
                continued_by()
            ))?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, Millis(r.get(2)?))))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{Event, tests::event};
    use crate::test_support::{T0, store};
    use api::Word;
    use rules::actions::Surface;
    use rules::session::{Agent, HookEvent, PauseReason, SessionWord};

    const MIN: i64 = 60_000;

    /// An event of `agent`'s conversation `id`, `minute` minutes after T0. The store's number
    /// grows with it, as the hook's clock does.
    fn ev(agent: Agent, id: &str, kind: HookEvent, minute: i64) -> Event {
        let mut e = event(kind, minute * MIN);
        e.agent = Word(agent);
        e.external_id = id.into();
        e.folder = Some("/work/app".into());
        e.prompt = (kind == HookEvent::Prompt).then(|| "Go on".into());
        e
    }

    fn at(minute: i64) -> Millis {
        Millis(T0.0 + minute * MIN)
    }

    fn apply(s: &mut Store, e: &Event) -> SessionRow {
        s.apply_event(e, Millis(e.at)).unwrap().session.unwrap()
    }

    fn limit(agent: Agent, id: &str, minute: i64) -> Event {
        let mut e = ev(agent, id, HookEvent::TurnFailed, minute);
        e.reason = Some(Word(PauseReason::RateLimit));
        e
    }

    fn edit(agent: Agent, id: &str, path: &str, minute: i64) -> Event {
        let mut e = ev(agent, id, HookEvent::AfterTools, minute);
        e.paths = vec![path.into()];
        e
    }

    /// `from` works at minute 1 and hits its limit at 2; `to` works at minute 10.
    fn stopped_and_gone_on(s: &mut Store, from: Agent, to: Agent) -> (SessionRow, SessionRow) {
        apply(s, &edit(from, "old", "src/a.rs", 1));
        let old = apply(s, &limit(from, "old", 2));
        let new = apply(s, &ev(to, "new", HookEvent::Prompt, 10));
        (old, new)
    }

    fn link(s: &mut Store, from: &SessionRow, to: &SessionRow, minute: i64) -> Result<()> {
        let from = s.session(&from.id, at(minute)).unwrap();
        say(s, &from, to, from.worked_at, LinkState::Linked, minute)
    }

    /// What the person says about a pair, for the stop after `from`'s work at `stopped_at`.
    fn say(
        s: &mut Store,
        from: &SessionRow,
        to: &SessionRow,
        stopped_at: Millis,
        state: LinkState,
        minute: i64,
    ) -> Result<()> {
        s.decide_link(&said(from, to, stopped_at, state), at(minute))
    }

    fn said<'a>(
        from: &'a SessionRow,
        to: &'a SessionRow,
        stopped_at: Millis,
        state: LinkState,
    ) -> LinkSaid<'a> {
        LinkSaid {
            from: &from.id,
            to: &to.id,
            stopped_at,
            back_at: None,
            state,
            plan: None,
            first_plan: None,
        }
    }

    fn current(s: &mut Store, minute: i64) -> Vec<(String, String)> {
        s.session_links(at(minute))
            .unwrap()
            .into_iter()
            .filter(|l| l.current)
            .map(|l| (l.from.external_id, l.to.external_id))
            .collect()
    }

    fn code(r: Result<()>) -> Code {
        match r.unwrap_err() {
            crate::StoreError::Refused(r) => r.code,
            other => panic!("{other}"),
        }
    }

    fn rows(s: &Store, sql: &str) -> i64 {
        s.conn().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// The person links two sessions with the plan in the project of this machine. The team has
    /// the repository in a project of its own, with the same plan, and the two become one: the
    /// team's file is the one that stays. The link kept the other, whose file is gone, so the
    /// second session showed no plan.
    #[test]
    fn the_plan_of_a_link_is_the_file_that_stays_when_two_projects_become_one() {
        let mut s = store();
        let (old, new) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        for project in ["p-mine", "p-team"] {
            s.create_project(project, project, project).unwrap();
            let plan = crate::DiskChange {
                project: project.into(),
                path: "plans/login.md".into(),
                new_id: format!("{project}-plan"),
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
            s.record_change(&plan, T0).unwrap();
        }
        let linked = LinkSaid {
            plan: Some("p-mine-plan"),
            ..said(&old, &new, old.worked_at, LinkState::Linked)
        };
        s.decide_link(&linked, at(11)).unwrap();
        s.adopt_project("p-mine", "p-team").unwrap();
        let plans = s.linked_plans(&new.id).unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].file, "p-team-plan");
        assert!(s.file("p-team-plan").unwrap().on_disk);
    }

    #[test]
    fn every_pair_of_tools_links_hides_the_stop_and_shows_it_again_when_taken_back() {
        for &a in Agent::ALL {
            for &b in Agent::ALL {
                let mut s = store();
                let (old, new) = stopped_and_gone_on(&mut s, a, b);
                assert_eq!(s.open_stops(at(11)).unwrap().len(), 1, "{a} {b}");
                link(&mut s, &old, &new, 11).unwrap();
                assert_eq!(current(&mut s, 11), [("old".into(), "new".into())]);
                assert!(s.open_stops(at(11)).unwrap().is_empty(), "{a} {b}");
                // The session itself is as it was: a link is history only.
                let same = s.session(&old.id, at(11)).unwrap();
                assert_eq!((same.state, same.mark), (old.state, old.mark));

                say(&mut s, &old, &new, old.worked_at, LinkState::Dismissed, 12).unwrap();
                assert!(current(&mut s, 12).is_empty());
                let stops = s.open_stops(at(12)).unwrap();
                assert_eq!(stops.len(), 1, "{a} {b}");
                assert!(stops[0].notified_at.is_some(), "no late notification");
                assert!(s.dismissed_links(&same).unwrap().contains(&new.id));
            }
        }
    }

    #[test]
    fn a_link_moves_no_claim_ends_no_session_and_sends_nothing() {
        let mut s = store();
        let (old, new) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        let counts = |s: &Store| {
            [
                "SELECT count(*) FROM claims WHERE state = 'held'",
                "SELECT count(*) FROM sessions WHERE ended_at IS NULL",
                "SELECT count(*) FROM outbox",
                "SELECT count(*) FROM takeovers",
                "SELECT count(*) FROM stops WHERE state = 'open'",
            ]
            .map(|sql| rows(s, sql))
        };
        let before = counts(&s);
        link(&mut s, &old, &new, 11).unwrap();
        // Said twice, it answers the same.
        link(&mut s, &old, &new, 12).unwrap();
        assert_eq!(counts(&s), before);
        assert_eq!(rows(&s, "SELECT count(*) FROM session_links"), 1);
    }

    #[test]
    fn opening_closing_and_failing_again_keep_the_link_and_new_work_ends_it() {
        let mut s = store();
        let (old, new) = stopped_and_gone_on(&mut s, Agent::OpenCode, Agent::Codex);
        link(&mut s, &old, &new, 11).unwrap();
        let a = Agent::OpenCode;
        for e in [
            ev(a, "old", HookEvent::Start, 20),
            ev(a, "old", HookEvent::BeforeEdit, 21),
            limit(a, "old", 22),
            ev(a, "old", HookEvent::End, 23),
        ] {
            s.apply_event(&e, Millis(e.at)).unwrap();
            s.sweep_stops(at(24)).unwrap();
            assert_eq!(current(&mut s, 24).len(), 1, "{:?}", e.event);
            assert!(s.open_stops(at(24)).unwrap().is_empty(), "{:?}", e.event);
        }
        // Long after its lease: still nothing to ask, and nothing to notify if it is taken back.
        // The other session went quiet by then, and that stop is its own.
        s.sweep_stops(at(300)).unwrap();
        let stops = s.open_stops(at(300)).unwrap();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].session.as_str(), new.id);
        assert_eq!(
            s.conn()
                .query_row(
                    "SELECT count(*) FROM stops WHERE session_id = ?1 AND notified_at IS NULL",
                    [&old.id],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap(),
            0
        );

        apply(&mut s, &ev(a, "old", HookEvent::Prompt, 301));
        assert!(current(&mut s, 301).is_empty());
        assert_eq!(s.session_links(at(301)).unwrap().len(), 1, "history stays");
        // A new limit is a new stop, with its own notification.
        apply(&mut s, &limit(a, "old", 302));
        let stops = s.open_stops(at(302)).unwrap();
        let mine = stops.iter().find(|x| x.session.as_str() == old.id);
        assert_eq!(mine.expect("a stop of its own").notified_at, None);
    }

    #[test]
    fn a_missed_limit_noted_when_the_old_window_closes_does_not_bring_it_back() {
        let mut s = store();
        apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        let old = s.session(&s_id(&s, "old"), at(2)).unwrap();
        let new = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 10));
        // Still `working`: nothing told rondun that the person stopped it.
        assert_eq!(old.word, SessionWord::Working);
        link(&mut s, &old, &new, 11).unwrap();
        apply(&mut s, &limit(Agent::ClaudeCode, "old", 12));
        assert_eq!(current(&mut s, 12).len(), 1);
        assert!(s.open_stops(at(12)).unwrap().is_empty());
    }

    fn s_id(s: &Store, external: &str) -> String {
        s.conn()
            .query_row(
                "SELECT id FROM sessions WHERE external_id = ?1",
                [external],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[test]
    fn work_goes_there_and_back_and_each_stop_is_its_own() {
        let mut s = store();
        let (a, b) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        link(&mut s, &a, &b, 11).unwrap();
        // Codex stops too. The first conversation only being open doesn't make it the next one.
        let b = apply(&mut s, &limit(Agent::Codex, "new", 20));
        apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Start, 21));
        assert_eq!(code(link(&mut s, &b, &a, 22)), Code::WrongState);
        assert_eq!(s.open_stops(at(22)).unwrap().len(), 1, "Codex's own stop");

        apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 23));
        assert!(current(&mut s, 23).is_empty());
        link(&mut s, &b, &a, 24).unwrap();
        assert_eq!(current(&mut s, 24), [("new".into(), "old".into())]);
        assert!(s.open_stops(at(24)).unwrap().is_empty());
        // And it stops again: only the newest stop asks.
        apply(&mut s, &limit(Agent::ClaudeCode, "old", 30));
        let stops = s.open_stops(at(30)).unwrap();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].session.as_str(), a.id);
        assert_eq!(s.session_links(at(30)).unwrap().len(), 2);
    }

    #[test]
    fn two_stopped_sessions_may_go_on_in_one_and_one_session_goes_on_in_one_place() {
        let mut s = store();
        let (a, new) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        let other = apply(&mut s, &limit(Agent::ClaudeCode, "old-2", 3));
        link(&mut s, &a, &new, 11).unwrap();
        link(&mut s, &other, &new, 11).unwrap();
        assert_eq!(current(&mut s, 11).len(), 2);

        let third = apply(&mut s, &ev(Agent::Cursor, "third", HookEvent::Prompt, 12));
        assert_eq!(code(link(&mut s, &a, &third, 13)), Code::WrongState);
        assert_eq!(current(&mut s, 13).len(), 2);
    }

    #[test]
    fn what_the_person_saw_must_still_be_so() {
        let mut s = store();
        let (old, new) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 11));
        for decision in [LinkState::Linked, LinkState::Dismissed] {
            assert_eq!(
                code(say(&mut s, &old, &new, old.worked_at, decision, 12)),
                Code::Stale
            );
        }
        assert_eq!(rows(&s, "SELECT count(*) FROM session_links"), 0);
        // The other one did nothing after this one's last work.
        assert_eq!(code(link(&mut s, &old, &new, 12)), Code::WrongState);
        let nobody = LinkSaid {
            from: "nobody",
            ..said(&old, &new, at(1), LinkState::Linked)
        };
        assert_eq!(code(s.decide_link(&nobody, at(12))), Code::NotFound);
    }

    #[test]
    fn a_late_event_from_before_the_other_sessions_work_keeps_the_link() {
        let mut s = store();
        apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        let old = s.session(&s_id(&s, "old"), at(1)).unwrap();
        let new = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 10));
        link(&mut s, &old, &new, 11).unwrap();
        // Read back from the spool: it happened at minute 2.
        let late = edit(Agent::ClaudeCode, "old", "src/b.rs", 2);
        s.apply_event(&late, at(12)).unwrap();
        assert_eq!(current(&mut s, 12).len(), 1);
    }

    #[test]
    fn an_ended_session_is_linked_and_a_takeover_wins() {
        let mut s = store();
        apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        let old = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::End, 2));
        let new = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 10));
        assert_eq!(old.word, SessionWord::Ended);
        assert_eq!(old.worked_at, at(1), "an end is not work");
        link(&mut s, &old, &new, 11).unwrap();
        assert_eq!(current(&mut s, 11).len(), 1);

        // Accepted from a session that had ended: it stays `ended`, and is taken over all the
        // same.
        s.conn()
            .execute_batch(&format!(
                "INSERT INTO takeovers (id, item_id, from_session, reason, state, to_session,
                                        offered_at, offered_until, accepted_at)
                 SELECT 't', (SELECT min(id) FROM items), '{}', 'limit', 'accepted', '{}', 1, 2, 2;",
                old.id, new.id
            ))
            .unwrap();
        assert!(current(&mut s, 12).is_empty());
        let third = apply(&mut s, &ev(Agent::Cursor, "third", HookEvent::Prompt, 12));
        assert_eq!(code(link(&mut s, &old, &third, 13)), Code::WrongState);
    }

    /// A prompt in a session of another repository.
    fn elsewhere(id: &str, root_key: &str, minute: i64) -> Event {
        let mut e = ev(Agent::Codex, id, HookEvent::Prompt, minute);
        e.root_key = root_key.into();
        e.folder = Some(root_key.trim_start_matches("path:").into());
        e
    }

    fn names(list: &[LinkCandidate]) -> Vec<&str> {
        list.iter().map(|c| c.other.external_id.as_str()).collect()
    }

    #[test]
    fn the_candidates_are_other_conversations_the_nearest_repository_first() {
        let mut s = store();
        let (old, new) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        let mut child = ev(Agent::OpenCode, "child", HookEvent::Prompt, 11);
        child.parent_id = Some("new".into());
        apply(&mut s, &child);
        // Two of other repositories worked later: one of the same project, and one of none.
        let sister = apply(&mut s, &elsewhere("sister", "path:/work/web", 11));
        let elsewhere = apply(&mut s, &elsewhere("elsewhere", "path:/work/other", 12));
        s.conn()
            .execute_batch(&format!(
                "INSERT INTO projects (id, name, folder) VALUES ('p', 'app', 'app');
                 INSERT INTO project_repositories (repository_id, project_id)
                   VALUES ('{}', 'p'), ('{}', 'p');",
                old.repository_id, sister.repository_id
            ))
            .unwrap();
        let (went_on, came_from) = s.link_candidates(&old.id, at(12)).unwrap();
        assert_eq!(names(&went_on), ["new", "sister", "elsewhere"]);
        let near: Vec<Near> = went_on.iter().map(|c| c.near).collect();
        assert_eq!(
            near,
            [Near::SameRepository, Near::SameProject, Near::Elsewhere]
        );
        assert!(came_from.is_empty());
        // rondun asks only about those of the project.
        let asked = s.worked_after(&old, at(60), at(12)).unwrap();
        let asked: Vec<&str> = asked.iter().map(|s| s.external_id.as_str()).collect();
        assert_eq!(asked, ["new", "sister"]);
        s.conn()
            .execute(
                "DELETE FROM sessions WHERE id IN (?1, ?2)",
                [&sister.id, &elsewhere.id],
            )
            .unwrap();
        let (went_on, came_from) = s.link_candidates(&new.id, at(12)).unwrap();
        assert!(went_on.is_empty());
        assert_eq!(names(&came_from), ["old"]);
        // Its work went on already: not offered for another one, and it is offered none.
        link(&mut s, &old, &new, 12).unwrap();
        assert!(s.link_candidates(&old.id, at(12)).unwrap().0.is_empty());
        let third = apply(&mut s, &ev(Agent::Cursor, "third", HookEvent::Prompt, 13));
        let (_, came_from) = s.link_candidates(&third.id, at(13)).unwrap();
        assert_eq!(names(&came_from), ["new"]);
        // The same conversation, opened again after its end, is not another one.
        apply(&mut s, &ev(Agent::Codex, "new", HookEvent::End, 14));
        let again = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 15));
        assert_eq!(again.generation, 2);
        let (_, came_from) = s.link_candidates(&again.id, at(15)).unwrap();
        assert_eq!(names(&came_from), ["third"]);
    }

    #[test]
    fn a_conversation_closed_and_opened_again_is_the_same_one_to_a_link() {
        let mut s = store();
        apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        let old = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::End, 2));
        let new = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 10));
        let third = apply(&mut s, &ev(Agent::Cursor, "third", HookEvent::Prompt, 11));
        let (linked, dismissed) = (LinkState::Linked, LinkState::Dismissed);
        say(&mut s, &old, &third, old.worked_at, dismissed, 12).unwrap();
        say(&mut s, &old, &new, old.worked_at, linked, 12).unwrap();
        let new = apply(&mut s, &limit(Agent::Codex, "new", 20));

        // Opened again only to read it: no work, so the link stays and nothing came back.
        let again = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Start, 21));
        assert_eq!((again.generation, again.worked_at), (2, at(1)));
        assert_eq!(current(&mut s, 21).len(), 1);
        assert_eq!(s.work_after(&new, &again, at(21)).unwrap().worked_at, None);
        assert!(s.dismissed_links(&again).unwrap().contains(&third.id));

        // It works again: the link is history, and the work came from this conversation.
        let again = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 22));
        assert!(current(&mut s, 22).is_empty());
        let after = s.work_after(&new, &again, at(22)).unwrap();
        assert_eq!((after.worked_at, after.came_from), (Some(at(22)), true));

        // The link shows the conversation as it is now, and the old session can't be linked
        // again: its work went on. The picker offers the conversation once.
        let l = &s.session_links(at(22)).unwrap()[0];
        assert_eq!((&l.from.id, &l.to.id), (&again.id, &new.id));
        let last = apply(&mut s, &ev(Agent::Cursor, "third", HookEvent::Prompt, 30));
        let said_twice = say(&mut s, &old, &last, at(1), linked, 30);
        assert_eq!(code(said_twice), Code::Stale);
        let (_, came_from) = s.link_candidates(&last.id, at(30)).unwrap();
        let ids: Vec<_> = came_from.iter().map(|c| c.other.id.clone()).collect();
        assert_eq!(ids, [again.id.clone(), new.id.clone()]);
        // Said about the old session and its present stop, it is kept for the new one.
        say(&mut s, &old, &last, at(22), linked, 30).unwrap();
        let now = s.session_links(at(30)).unwrap();
        assert_eq!((now[0].current, &now[0].from.id), (true, &again.id));
        say(&mut s, &old, &last, at(22), dismissed, 31).unwrap();
        assert!(current(&mut s, 31).is_empty());
    }

    #[test]
    fn a_stop_of_a_conversation_opened_again_is_hidden_by_its_link() {
        let mut s = store();
        apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::End, 2));
        let again = apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 5));
        apply(&mut s, &limit(Agent::ClaudeCode, "old", 6));
        let new = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 10));
        assert_eq!(s.open_stops(at(10)).unwrap().len(), 1);
        let (_, came_from) = s.link_candidates(&new.id, at(10)).unwrap();
        assert_eq!(came_from.len(), 1);
        assert_eq!(came_from[0].other.id, again.id);
        link(&mut s, &came_from[0].other, &new, 10).unwrap();
        assert!(s.open_stops(at(10)).unwrap().is_empty());
    }

    #[test]
    fn a_conversation_that_rondun_continued_starts_anew_when_it_opens_again() {
        let mut s = store();
        let old = apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        let next = apply(&mut s, &ev(Agent::Codex, "next", HookEvent::Prompt, 2));
        let item = s.held_claim(&old.id, at(2)).unwrap().unwrap().item_id;
        let limit = rules::takeover::TakeoverReason::Limit;
        let offer = s.offer_takeover(&item, &old.id, limit, at(2)).unwrap();
        apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::End, 2));
        s.accept_takeover(&offer.id, &next.id, None, at(3)).unwrap();
        let again = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 4));
        assert_ne!(again.id, old.id);
        assert_eq!(s.newest_session(&old.id, at(4)).unwrap().id, old.id);
        assert!(s.earlier_sessions(&again, at(4)).unwrap().is_empty());
        // A plan that came to it by a link went on with the work.
        s.conn().execute("PRAGMA foreign_keys = OFF", []).unwrap();
        s.conn()
            .execute(
                "INSERT INTO session_links (from_session, from_mark, from_at, to_session, to_mark,
                                            state, plan_file, at)
                 VALUES (?1, 1, 1, ?2, 2, 'linked', 'plan', 1)",
                [&next.id, &old.id],
            )
            .unwrap();
        let came = s.linked_plans(&old.id).unwrap();
        assert_eq!(came.len(), 1);
        assert_eq!((&*came[0].file, came[0].went_back), ("plan", false));
        assert_eq!(s.linked_plans(&again.id).unwrap(), []);
    }

    #[test]
    fn the_same_item_is_the_one_the_other_session_held_last() {
        let mut s = store();
        let mut item = |id: &str| {
            let row = apply(&mut s, &edit(Agent::Cursor, id, "src/x.rs", 0));
            let item = s.held_claim(&row.id, at(0)).unwrap().unwrap().item_id;
            s.release(&row.id, Surface::Command, at(0)).unwrap();
            item
        };
        let (before, last) = (item("one"), item("two"));
        let old = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 1));
        s.claim(&before, &old.id, None, Surface::Agent, at(1))
            .unwrap();
        s.release(&old.id, Surface::Command, at(2)).unwrap();
        s.claim(&last, &old.id, None, Surface::Agent, at(3))
            .unwrap();
        let old = apply(&mut s, &limit(Agent::ClaudeCode, "old", 5));
        s.release(&old.id, Surface::Command, at(6)).unwrap();
        let new = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 10));
        for (item, minute, told) in [(&before, 11, None), (&last, 13, Some(at(13)))] {
            s.claim(item, &new.id, None, Surface::Agent, at(minute))
                .unwrap();
            let after = s.work_after(&old, &new, at(minute)).unwrap();
            assert_eq!(after.claimed_item_at, told);
            s.release(&new.id, Surface::Command, at(minute + 1))
                .unwrap();
        }
    }

    #[test]
    fn the_work_after_a_stop_is_what_came_after_it() {
        let mut s = store();
        apply(&mut s, &edit(Agent::Codex, "new", "src/before.rs", 0));
        let (old, _) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        let mut p = ev(Agent::Codex, "new", HookEvent::Prompt, 11);
        p.prompt = Some("Go on with plans/a.md".into());
        let new = apply(&mut s, &p);
        let after = s.work_after(&old, &new, at(12)).unwrap();
        assert_eq!(after.edited_at, None, "edited before the stop");
        let second = "Go on with plans/a.md";
        let prompts = [(at(10), "Go on".into()), (at(11), second.into())];
        assert_eq!(after.prompts, prompts);
        assert_eq!(after.worked_at, Some(at(10)));

        let new = apply(
            &mut s,
            &edit(Agent::Codex, "new", ".rondun/files/app/reviews/r.md", 12),
        );
        let after = s.work_after(&old, &new, at(12)).unwrap();
        assert_eq!(
            after.edited_at, None,
            "a project file is not the repository's"
        );
        let new = apply(&mut s, &edit(Agent::Codex, "new", "src/b.rs", 13));
        let after = s.work_after(&old, &new, at(13)).unwrap();
        assert_eq!(after.edited_at, Some(at(13)));
        assert!(!after.came_from);
        assert_eq!(
            s.session_folder(&new).unwrap().as_deref(),
            Some("/work/app")
        );

        // Back from `new` to `old`: a link says where `new`'s work came from.
        link(&mut s, &old, &new, 14).unwrap();
        let new = apply(&mut s, &limit(Agent::Codex, "new", 15));
        let old = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 16));
        assert!(s.work_after(&new, &old, at(16)).unwrap().came_from);
    }

    #[test]
    fn a_session_that_could_be_in_several_folders_has_none() {
        let mut s = store();
        let one = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 1));
        assert_eq!(
            s.session_folder(&one).unwrap().as_deref(),
            Some("/work/app")
        );
        let mut other = ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 2);
        other.folder = Some("/work/app-2".into());
        apply(&mut s, &other);
        assert_eq!(s.session_folder(&one).unwrap(), None);
    }

    #[test]
    fn a_row_from_before_marks_reads_its_last_event_until_the_next_one() {
        let mut s = store();
        let old = apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        s.conn()
            .execute(
                "UPDATE sessions SET worked_seq = NULL, worked_at = NULL",
                [],
            )
            .unwrap();
        let same = s.session(&old.id, at(2)).unwrap();
        assert_eq!((same.mark, same.worked_at), (old.mark, old.worked_at));
        let opened = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Start, 3));
        assert_eq!((opened.mark, opened.worked_at), (old.mark, old.worked_at));
        assert_eq!(opened.last_event_at, at(3));
    }

    #[test]
    fn sessions_of_other_repositories_never_push_out_the_ones_here() {
        let mut s = store();
        let (old, _) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        for i in 0..CANDIDATES_LIMIT as i64 + 5 {
            let mut e = elsewhere(&format!("busy-{i}"), &format!("path:/work/{}", i % 7), 11);
            e.seq += i;
            apply(&mut s, &e);
        }
        let (went_on, _) = s.link_candidates(&old.id, at(12)).unwrap();
        assert_eq!(went_on.len(), CANDIDATES_LIMIT);
        assert_eq!(went_on[0].other.external_id, "new");
        // Nor when they stop being the present ones: of an earlier stop only a few are kept.
        apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 20));
        let (went_on, _) = s.link_candidates(&old.id, at(20)).unwrap();
        assert_eq!(went_on.len() as i64, MEANWHILE_LIMIT);
        assert_eq!(went_on[0].other.external_id, "new");
    }

    #[test]
    fn sessions_of_two_repositories_are_linked_like_any_other() {
        let mut s = store();
        let (old, _) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        let other = apply(&mut s, &elsewhere("other", "path:/work/other", 12));
        link(&mut s, &old, &other, 13).unwrap();
        assert_eq!(current(&mut s, 13), [("old".into(), "other".into())]);
        assert!(s.open_stops(at(13)).unwrap().is_empty());
        // The same chat, in another repository, is the same conversation.
        let mut again = elsewhere("old", "path:/work/other", 14);
        again.agent = Word(Agent::ClaudeCode);
        let again = apply(&mut s, &again);
        assert_ne!(again.repository_id, old.repository_id);
        assert_eq!(code(link(&mut s, &old, &again, 15)), Code::BadInput);
        let offered = s.link_candidates(&other.id, at(15)).unwrap().0;
        assert_eq!(names(&offered), ["old"]);
    }

    fn earlier(c: &LinkCandidate) -> (&str, i64, i64) {
        let minute = |at: Millis| (at.0 - T0.0) / MIN;
        let back_at = c.back_at.expect("an earlier stop");
        (&c.other.external_id, minute(c.stopped_at), minute(back_at))
    }

    /// Links `from`'s stop after `stopped_at` that ended at `back_at`.
    fn link_earlier(
        s: &mut Store,
        (from, to): (&SessionRow, &SessionRow),
        (stopped_at, back_at): (i64, i64),
        minute: i64,
    ) -> Result<()> {
        let said = LinkSaid {
            back_at: Some(at(back_at)),
            ..said(from, to, at(stopped_at), LinkState::Linked)
        };
        s.decide_link(&said, at(minute))
    }

    #[test]
    fn a_stop_the_session_worked_past_may_be_linked_as_history() {
        let mut s = store();
        let (_, new) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        apply(&mut s, &limit(Agent::Codex, "new", 12));
        // The person is back before they linked anything, and both go on: then it stops again.
        apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 20));
        apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 25));
        let old = apply(&mut s, &limit(Agent::ClaudeCode, "old", 30));
        let (went_on, came_from) = s.link_candidates(&old.id, at(31)).unwrap();
        assert_eq!(names(&went_on), ["new", "new"], "now, and before");
        assert_eq!(went_on[0].back_at, None);
        assert_eq!(earlier(&went_on[1]), ("new", 1, 20));
        // The other one stopped at 12 and worked again at 25; `old` was at work then.
        assert_eq!(names(&came_from), ["new"]);
        assert_eq!(earlier(&came_from[0]), ("new", 10, 25));
        let (_, came_from) = s.link_candidates(&new.id, at(31)).unwrap();
        let last = came_from.last().unwrap();
        assert_eq!(earlier(last), ("old", 1, 20));

        // Without the word that it is an earlier stop, the person looked at something old.
        assert_eq!(
            code(say(&mut s, &old, &new, at(1), LinkState::Linked, 31)),
            Code::Stale
        );
        assert_eq!(
            code(link_earlier(&mut s, (&old, &new), (1, 21), 31)),
            Code::Stale
        );
        link_earlier(&mut s, (&old, &new), (1, 20), 31).unwrap();
        link_earlier(&mut s, (&old, &new), (1, 20), 32).unwrap();
        let links = s.session_links(at(32)).unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!((links[0].current, links[0].back_at), (false, Some(at(20))));
        // The present stop asks as before, with its own notification.
        let stops = s.open_stops(at(32)).unwrap();
        let mine = stops.iter().find(|x| x.session.as_str() == old.id);
        assert_eq!(mine.expect("still a stop").notified_at, None);
        let (went_on, _) = s.link_candidates(&old.id, at(32)).unwrap();
        assert_eq!(went_on.len(), 1, "only the present stop");
        // And it is linked on its own.
        link(&mut s, &old, &new, 33).unwrap();
        assert_eq!(current(&mut s, 33).len(), 1);
        assert_eq!(s.session_links(at(33)).unwrap().len(), 2);

        // Taken back, the earlier stop is offered again.
        say(&mut s, &old, &new, at(1), LinkState::Dismissed, 34).unwrap();
        assert_eq!(s.session_links(at(34)).unwrap().len(), 1);
        let (went_on, _) = s.link_candidates(&old.id, at(34)).unwrap();
        assert_eq!(earlier(&went_on[0]), ("new", 1, 20));
        link_earlier(&mut s, (&old, &new), (1, 20), 35).unwrap();
        assert_eq!(s.session_links(at(35)).unwrap().len(), 2);
    }

    #[test]
    fn one_link_stands_for_each_stop_of_a_conversation() {
        let mut s = store();
        apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        let first = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::End, 2));
        let new = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 10));
        let third = apply(&mut s, &ev(Agent::Cursor, "third", HookEvent::Prompt, 11));
        link(&mut s, &first, &new, 12).unwrap();
        // Closed, and opened again in a new row: the stop is one it worked past, and linked.
        let again = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 20));
        assert_ne!(again.id, first.id);
        assert!(s.link_candidates(&again.id, at(21)).unwrap().0.is_empty());
        let refused = link_earlier(&mut s, (&again, &third), (1, 20), 21);
        assert_eq!(code(refused), Code::WrongState);
        // The same thing said again, of the stop as the person sees it now.
        link_earlier(&mut s, (&again, &new), (1, 20), 21).unwrap();
        assert_eq!(rows(&s, "SELECT count(*) FROM session_links"), 1);
        say(&mut s, &again, &new, at(1), LinkState::Dismissed, 22).unwrap();
        let offered = s.link_candidates(&again.id, at(22)).unwrap().0;
        let offered: Vec<_> = offered.iter().map(earlier).collect();
        assert_eq!(offered, [("third", 1, 20), ("new", 1, 20)]);
        link_earlier(&mut s, (&again, &third), (1, 20), 23).unwrap();
        let links = s.session_links(at(23)).unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!((&links[0].from.id, &links[0].to.id), (&again.id, &third.id));
    }

    /// The sessions kept for the stops of the conversation `id`, the newest stop first.
    fn kept(s: &Store, id: &str) -> String {
        let sql = "SELECT coalesce(group_concat(name, ' '), '') FROM (
            SELECT o.external_id AS name FROM earlier_stops e
              JOIN sessions s ON s.id = e.session_id JOIN sessions o ON o.id = e.other_session
            WHERE s.external_id = ?1 ORDER BY e.mark DESC, e.other_mark DESC)";
        s.conn().query_row(sql, [id], |r| r.get(0)).unwrap()
    }

    #[test]
    fn only_a_stop_in_the_middle_with_work_elsewhere_is_kept_for_later() {
        let a = Agent::ClaudeCode;
        // A turn that ended is no stop, however long ago, and nor is one nobody worked in.
        let mut s = store();
        apply(&mut s, &edit(a, "old", "src/a.rs", 1));
        apply(&mut s, &ev(a, "old", HookEvent::TurnDone, 2));
        apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 10));
        apply(&mut s, &ev(a, "old", HookEvent::Prompt, 300));
        apply(&mut s, &limit(a, "old", 301));
        apply(&mut s, &ev(a, "old", HookEvent::Prompt, 302));
        assert_eq!(kept(&s, "old"), "");
        // Silence during a turn. Unattended sessions and subagents are no place to go on.
        for (id, attended, parent) in [
            ("script", Some(false), None),
            ("child", None, Some("new")),
            ("watched", None, None),
        ] {
            let mut e = ev(Agent::OpenCode, id, HookEvent::Prompt, 310);
            (e.attended, e.parent_id) = (attended, parent.map(Into::into));
            apply(&mut s, &e);
        }
        apply(
            &mut s,
            &ev(Agent::OpenCode, "child", HookEvent::Prompt, 311),
        );
        apply(&mut s, &ev(a, "old", HookEvent::Prompt, 900));
        assert_eq!(kept(&s, "old"), "watched");
        // A subagent's own stop is its parent's.
        apply(
            &mut s,
            &ev(Agent::OpenCode, "child", HookEvent::Prompt, 1800),
        );
        assert_eq!(kept(&s, "child"), "");
        // Opened again, a conversation goes on where it was closed.
        apply(&mut s, &ev(a, "old", HookEvent::End, 1801));
        apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 1802));
        apply(&mut s, &ev(a, "old", HookEvent::Start, 1803));
        assert_eq!(kept(&s, "old"), "watched", "only opened");
        let again = apply(&mut s, &ev(a, "old", HookEvent::Prompt, 1804));
        assert_eq!(kept(&s, "old"), "new watched");
        assert_eq!(again.generation, 2);
    }

    #[test]
    fn a_start_hook_before_the_prompt_ends_no_silence() {
        let a = Agent::ClaudeCode;
        for opened in [false, true] {
            let mut s = store();
            apply(&mut s, &edit(a, "old", "src/a.rs", 1));
            apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 50));
            // The terminal died, so no end came; the tool starts again with the conversation.
            if opened {
                apply(&mut s, &ev(a, "old", HookEvent::Start, 100));
            }
            let old = apply(&mut s, &ev(a, "old", HookEvent::Prompt, 101));
            assert_eq!(old.generation, 1);
            let (went_on, _) = s.link_candidates(&old.id, at(102)).unwrap();
            let went_on: Vec<_> = went_on.iter().map(earlier).collect();
            assert_eq!(went_on, [("new", 1, 101)], "opened: {opened}");
        }
    }

    #[test]
    fn a_prompt_read_back_late_is_as_old_as_it_was() {
        let mut s = store();
        let spool = std::env::temp_dir().join(format!("as-links-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&spool);
        apply(&mut s, &ev(Agent::Codex, "other", HookEvent::Start, 0));
        // The first one makes its session, and the others came two minutes apart: no silence.
        for minute in [1, 3, 5] {
            let prompt = ev(Agent::ClaudeCode, "new", HookEvent::Prompt, minute);
            crate::spool::write(&spool, &prompt).unwrap();
        }
        apply(&mut s, &ev(Agent::Codex, "other", HookEvent::Prompt, 4));
        assert_eq!(s.drain_spool(&spool, at(30)).unwrap().done, 3);
        let new = s.session(&s_id(&s, "new"), at(30)).unwrap();
        assert_eq!((new.worked_at, new.word), (at(5), SessionWord::Quiet));
        assert_eq!(kept(&s, "new"), "");
        std::fs::remove_dir_all(&spool).unwrap();
    }

    #[test]
    fn the_runs_of_a_script_are_no_stops_and_a_persons_return_to_them_is_one() {
        let mut s = store();
        let a = Agent::ClaudeCode;
        apply(&mut s, &edit(Agent::Cursor, "real", "src/a.rs", 0));
        apply(&mut s, &limit(Agent::Cursor, "real", 1));
        apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 2));
        apply(&mut s, &ev(Agent::Cursor, "real", HookEvent::Prompt, 3));
        for minute in [10, 20, 30] {
            for (i, kind) in [
                HookEvent::Start,
                HookEvent::Prompt,
                HookEvent::TurnDone,
                HookEvent::End,
            ]
            .into_iter()
            .enumerate()
            {
                let mut e = ev(a, "script", kind, minute + i as i64);
                e.attended = Some(false);
                apply(&mut s, &e);
            }
            let new = apply(
                &mut s,
                &ev(Agent::Codex, "new", HookEvent::Prompt, minute + 5),
            );
            let (_, came_from) = s.link_candidates(&new.id, at(minute + 5)).unwrap();
            let back = came_from.iter().filter(|c| c.back_at.is_some());
            assert_eq!(back.map(earlier).collect::<Vec<_>>(), [("real", 0, 3)]);
        }
        apply(&mut s, &ev(a, "script", HookEvent::Prompt, 40));
        assert_eq!(kept(&s, "script"), "new");
    }

    #[test]
    fn a_conversation_that_was_only_opened_has_no_stop() {
        let a = Agent::ClaudeCode;
        let ended = |id| ev(a, id, HookEvent::End, 2);
        let prompt = ev(a, "prompt", HookEvent::Prompt, 1);
        for (events, stops) in [
            (vec![ev(a, "opened", HookEvent::Start, 1)], ""),
            (
                vec![ev(a, "closed", HookEvent::Start, 1), ended("closed")],
                "",
            ),
            // Work that is the first thing rondun saw of it.
            (vec![prompt, ended("prompt")], "new"),
            (vec![edit(a, "edit", "src/a.rs", 1), ended("edit")], "new"),
            (vec![limit(a, "limit", 1)], "new"),
        ] {
            let mut s = store();
            let id = events[0].external_id.clone();
            for e in &events {
                apply(&mut s, e);
            }
            let new = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 5));
            apply(&mut s, &ev(a, &id, HookEvent::Prompt, 40));
            assert_eq!(kept(&s, &id), stops, "{id}");
            let (_, came_from) = s.link_candidates(&new.id, at(41)).unwrap();
            assert_eq!(came_from.len(), usize::from(!stops.is_empty()), "{id}");
        }
    }

    #[test]
    fn a_conversation_that_was_only_opened_is_none_the_work_went_on_in() {
        let (a, b) = (Agent::ClaudeCode, Agent::Codex);
        for (events, went_on) in [
            (vec![ev(b, "opened", HookEvent::Start, 10)], ""),
            // Nor one closed before the stop and opened again only to read it.
            (
                vec![
                    ev(b, "read", HookEvent::Prompt, 0),
                    ev(b, "read", HookEvent::End, 1),
                    ev(b, "read", HookEvent::Start, 10),
                ],
                "",
            ),
            (
                vec![
                    ev(b, "asked", HookEvent::Start, 10),
                    ev(b, "asked", HookEvent::Prompt, 11),
                ],
                "asked",
            ),
            (vec![ev(b, "prompt", HookEvent::Prompt, 10)], "prompt"),
            (vec![limit(b, "limit", 10)], "limit"),
        ] {
            let mut s = store();
            let mut events = events;
            events.extend([edit(a, "old", "src/a.rs", 2), limit(a, "old", 3)]);
            events.sort_by_key(|e| e.at);
            for e in &events {
                apply(&mut s, e);
            }
            apply(&mut s, &ev(a, "old", HookEvent::Prompt, 40));
            assert_eq!(kept(&s, "old"), went_on);
        }
    }

    #[test]
    fn a_stop_that_rondun_continued_is_not_one_to_link() {
        let mut s = store();
        let old = apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        let next = apply(&mut s, &ev(Agent::Codex, "next", HookEvent::Prompt, 2));
        let item = s.held_claim(&old.id, at(2)).unwrap().unwrap().item_id;
        let limit = rules::takeover::TakeoverReason::Limit;
        let offer = s.offer_takeover(&item, &old.id, limit, at(2)).unwrap();
        apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::End, 2));
        s.accept_takeover(&offer.id, &next.id, None, at(3)).unwrap();
        let again = apply(&mut s, &ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 4));
        assert_ne!(again.id, old.id);
        assert_eq!(rows(&s, "SELECT count(*) FROM earlier_stops"), 0);
    }

    /// The prompt came late, from the spool: what the other session did after it is not
    /// what it did meanwhile, and the link is still one of the past.
    #[test]
    fn an_earlier_stop_is_never_where_the_work_is_now() {
        let mut s = store();
        apply(&mut s, &edit(Agent::ClaudeCode, "old", "src/a.rs", 1));
        let old = apply(&mut s, &limit(Agent::ClaudeCode, "old", 2));
        let new = apply(&mut s, &ev(Agent::Codex, "new", HookEvent::Prompt, 40));
        s.apply_event(&ev(Agent::ClaudeCode, "old", HookEvent::Prompt, 20), at(41))
            .unwrap();
        link_earlier(&mut s, (&old, &new), (1, 20), 42).unwrap();
        assert!(current(&mut s, 42).is_empty());
    }

    #[test]
    fn another_plan_chosen_for_a_link_replaces_it_and_a_repeat_keeps_it() {
        let mut s = store();
        s.conn().execute("PRAGMA foreign_keys = OFF", []).unwrap();
        let (old, new) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        let say = |s: &mut Store, plan, first_plan, minute| {
            let said = LinkSaid {
                plan,
                first_plan,
                ..said(&old, &new, old.worked_at, LinkState::Linked)
            };
            s.decide_link(&said, at(minute)).unwrap();
            s.linked_plans(&new.id).unwrap()
        };
        let came = |file: &str| {
            [LinkedPlan {
                file: file.into(),
                from_at: old.worked_at,
                went_back: false,
            }]
        };
        assert_eq!(say(&mut s, None, Some("a"), 11), came("a"));
        assert_eq!(say(&mut s, Some("b"), Some("a"), 12), came("b"));
        assert_eq!(say(&mut s, None, Some("a"), 13), came("b"));
        // The link is still from when it was made.
        assert_eq!(
            s.ledger_facts(at(0), "", None, at(13)).unwrap().links,
            [at(11)]
        );
    }

    #[test]
    fn a_link_counts_when_it_was_made_for_the_repository_that_stopped() {
        let mut s = store();
        let (old, new) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        let other = apply(&mut s, &elsewhere("other", "path:/work/other", 12));
        let stopped = apply(&mut s, &limit(Agent::Cursor, "stopped", 3));
        link(&mut s, &old, &other, 20).unwrap();
        link(&mut s, &stopped, &new, 21).unwrap();
        let mut made = |since, repository: Option<&str>| {
            let facts = s.ledger_facts(at(since), "", repository, at(22)).unwrap();
            let mut links = facts.links;
            links.sort();
            links
        };
        assert_eq!(made(0, None), [at(20), at(21)]);
        assert_eq!(made(21, None), [at(21)]);
        assert_eq!(made(0, Some(&old.repository_id)), [at(20), at(21)]);
        assert_eq!(made(0, Some(&other.repository_id)), []);
        say(
            &mut s,
            &old,
            &other,
            old.worked_at,
            LinkState::Dismissed,
            23,
        )
        .unwrap();
        assert_eq!(
            s.ledger_facts(at(0), "", None, at(23)).unwrap().links,
            [at(21)]
        );
    }
}
