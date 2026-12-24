//! Links between sessions (`rules::session_link`, the table `session_links`): what the person said
//! about a pair, and the facts rondun needs to ask about one. A link changes no session, claim,
//! stop or takeover. What waits for a session that is over goes to the linked one
//! (`sent::Lines::way`). Which project a repository is in is another link: `project_links`.

use crate::{Result, SessionRow, Store, deliveries, sent, sessions};
use rules::session_link::{self as link, LinkState};
use rules::takeover::TakeoverState;
use rules::{ClosedList, Code, Millis, Refusal, session::SessionState};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::HashSet;

/// The most links and the most sessions of one list the store reads at once. Newest first.
const LINKS_LIMIT: i64 = 500;
const CANDIDATES_LIMIT: usize = 50;

/// A link the person made, with both sessions as they are now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkRow {
    pub from: SessionRow,
    pub to: SessionRow,
    /// The last work of `from` when it was linked.
    pub from_at: Millis,
    /// The plan `from` worked on: the work, and so the plan, went on in `to`.
    pub plan_file: Option<String>,
    /// `rules::session_link::is_current`, now.
    pub current: bool,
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

fn quoted(states: &[TakeoverState]) -> String {
    let words: Vec<String> = states.iter().map(|s| format!("'{}'", s.as_str())).collect();
    words.join(",")
}

/// Two rows of one conversation. A tool that closes a conversation and opens it again gets a new
/// row, with the next `generation`; a link is about the conversation, so it shows the newest.
pub(crate) fn same(a: &str, b: &str) -> String {
    format!(
        "{a}.repository_id = {b}.repository_id AND {a}.agent = {b}.agent
         AND {a}.machine_id = {b}.machine_id AND {a}.external_id = {b}.external_id"
    )
}

/// Whether rondun continued this session: a takeover closed it, or one was accepted from it
/// after it had ended.
fn is_taken_over(s: &str) -> String {
    format!(
        "({s}.state = '{}' OR EXISTS (SELECT 1 FROM takeovers k
            WHERE k.from_session = {s}.id AND k.state IN ({})))",
        SessionState::TakenOver.as_str(),
        quoted(&[TakeoverState::Accepted, TakeoverState::Confirmed])
    )
}

fn taken_over(tx: &Transaction<'_>, s: &SessionRow) -> Result<bool> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {} FROM sessions s WHERE s.id = ?1",
        is_taken_over("s")
    ))?;
    Ok(stmt.query_row([&s.id], |r| r.get(0))?)
}

/// The newest row of a session's conversation. One that rondun continued in another session is
/// the last of its own: opened again after that, the conversation starts anew.
fn newest(tx: &Transaction<'_>, session: &str) -> Result<SessionRow> {
    let id: Option<String> = tx
        .prepare_cached(&format!(
            "SELECT t.id FROM sessions s JOIN sessions t ON {} AND t.generation > s.generation
             WHERE s.id = ?1 AND NOT EXISTS (
               SELECT 1 FROM sessions o WHERE {} AND o.generation >= s.generation
                 AND o.generation < t.generation AND {})
             ORDER BY t.generation DESC LIMIT 1",
            same("t", "s"),
            same("o", "s"),
            is_taken_over("o")
        ))?
        .query_row([session], |r| r.get(0))
        .optional()?;
    sessions::get(tx, id.as_deref().unwrap_or(session))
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
        "SELECT from_session, to_session, from_at, to_mark, plan_file FROM session_links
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
            from,
            to,
        });
    }
    Ok(out)
}

/// The link that says where this session's work is now.
pub(crate) fn current(tx: &Transaction<'_>, s: &SessionRow) -> Result<Option<LinkRow>> {
    let mut links = linked(tx, Some(s))?.into_iter();
    Ok(links.find(|l| l.current && l.from.id == s.id))
}

/// Whether the person said that this session's work went on in another one, and it still is
/// there.
pub(crate) fn is_continued(tx: &Transaction<'_>, s: &SessionRow) -> Result<bool> {
    Ok(current(tx, s)?.is_some())
}

/// Every session [`is_continued`] says so of.
pub(crate) fn continued(tx: &Transaction<'_>) -> Result<HashSet<String>> {
    Ok(linked(tx, None)?
        .into_iter()
        .filter(|l| l.current)
        .map(|l| l.from.id)
        .collect())
}

/// The sessions `this` may be linked to: `after`, those that worked after it, none once its work
/// went on somewhere; or those that didn't and whose work is still theirs. One of each
/// conversation, the newest. `until`: only conversations that had started by then.
fn candidates(
    tx: &Transaction<'_>,
    this: &SessionRow,
    after: bool,
    until: Option<Millis>,
) -> Result<Vec<SessionRow>> {
    if after && (taken_over(tx, this)? || is_continued(tx, this)?) {
        return Ok(Vec::new());
    }
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {} FROM temp.session_now
         WHERE repository_id = ?1 AND (coalesce(worked_seq, last_event_seq) > ?2) = ?3
           AND NOT EXISTS (SELECT 1 FROM main.sessions t
             WHERE {conversation} AND t.generation > session_now.generation)
           AND (?4 IS NULL OR EXISTS (SELECT 1 FROM main.sessions t
             WHERE {conversation} AND t.started_at <= ?4))
         ORDER BY coalesce(worked_seq, last_event_seq) DESC, id",
        sessions::COLUMNS,
        conversation = same("t", "session_now")
    ))?;
    let until = until.map(|t| t.0);
    let mut rows = stmt.query(params![this.repository_id, this.mark, after, until])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()?
        && out.len() < CANDIDATES_LIMIT
    {
        let s = sessions::from_row(r)?;
        if link::may_pair(&end(this), &end(&s)).is_ok()
            && s.mark != this.mark
            && (after || !(taken_over(tx, &s)? || is_continued(tx, &s)?))
        {
            out.push(s);
        }
    }
    Ok(out)
}

fn end(s: &SessionRow) -> link::End<'_> {
    link::End {
        session: &s.id,
        repository: &s.repository_id,
        agent: s.agent,
        conversation: &s.external_id,
        is_child: s.is_child,
        mark: s.mark,
    }
}

/// The plan file `from` is `to` now, under another id: the links that carry it follow.
pub(crate) fn plan_is_now(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    tx.execute(
        "UPDATE session_links SET plan_file = ?2 WHERE plan_file = ?1",
        params![from, to],
    )?;
    Ok(())
}

/// Writes what the person said, for [`Store::decide_link`].
fn decide(
    tx: &Transaction<'_>,
    from: &SessionRow,
    to: &SessionRow,
    stopped_at: Millis,
    decision: LinkState,
    plan_file: Option<&str>,
    now: Millis,
) -> Result<()> {
    let seen = from.worked_at == stopped_at;
    if decision == LinkState::Dismissed {
        link::may_pair(&end(from), &end(to))?;
        // A link of the past is taken back by the time it was made for.
        let changed = tx.execute(
            &format!(
                "UPDATE session_links SET state = ?4, at = ?5
                 WHERE from_at = ?3
                   AND from_session IN (SELECT t.id FROM sessions s
                     JOIN sessions t ON {conversation} WHERE s.id = ?1)
                   AND to_session IN (SELECT t.id FROM sessions s
                     JOIN sessions t ON {conversation} WHERE s.id = ?2)",
                conversation = same("t", "s")
            ),
            params![from.id, to.id, stopped_at.0, decision.as_str(), now.0],
        )?;
        if changed > 0 {
            return Ok(());
        }
        if !seen {
            return Err(Refusal::new(Code::Stale).into());
        }
    } else {
        let current = current(tx, from)?;
        if current.as_ref().is_some_and(|l| l.to.id == to.id) {
            return Ok(());
        }
        link::may_link(
            &end(from),
            &end(to),
            seen,
            taken_over(tx, from)?,
            current.map(|l| l.to.agent),
        )?;
    }
    let kept = tx.execute(
        "INSERT INTO session_links (from_session, from_mark, from_at, to_session, to_mark,
                                    state, plan_file, at)
         SELECT f.id, ?2, ?3, t.id, ?5, ?6, ?7, ?8 FROM sessions f, sessions t
         WHERE f.id = ?1 AND coalesce(f.worked_seq, f.last_event_seq) = ?2
           AND t.id = ?4 AND coalesce(t.worked_seq, t.last_event_seq) = ?5
         ON CONFLICT (from_session, from_mark, to_session) DO UPDATE
           SET state = excluded.state, to_mark = excluded.to_mark,
               plan_file = excluded.plan_file, at = excluded.at",
        params![
            from.id,
            from.mark,
            from.worked_at.0,
            to.id,
            to.mark,
            decision.as_str(),
            plan_file,
            now.0
        ],
    )?;
    if kept != 1 {
        return Err(Refusal::new(Code::Stale).into());
    }
    if decision == LinkState::Linked {
        // The stop stays as it is, hidden while the link is current. The person knows of
        // it, so taking the link back doesn't notify them hours later.
        tx.execute(
            "UPDATE stops SET notified_at = ?2
             WHERE session_id = ?1 AND state = 'open' AND notified_at IS NULL",
            params![from.id, now.0],
        )?;
    }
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
    /// newest. `stopped_at`: the last work of `from` as the person saw it. `plan_file`: the plan
    /// `from` works on, kept with a new link. The same thing said twice changes nothing.
    pub fn decide_link(
        &mut self,
        from: &str,
        to: &str,
        stopped_at: Millis,
        decision: LinkState,
        plan_file: Option<&str>,
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| {
            let (from, to) = (newest(tx, from)?, newest(tx, to)?);
            decide(tx, &from, &to, stopped_at, decision, plan_file, now)?;
            // What waits for `from` goes to `to`, or comes back. No event of the team brings a
            // round that would see to it.
            if let Some((board, seq)) = sent::copy(tx, &from.repository_id)? {
                deliveries::hand_on(tx, &from.repository_id, &board, seq, false, now)?;
            }
            Ok(())
        })
    }

    /// The sessions a person may link this one to: those that worked after its last work, and
    /// those that didn't, each newest work first. Another conversation of the same repository,
    /// open or ended; never a subagent. Of the second, none whose work went on already.
    pub fn link_candidates(
        &mut self,
        session: &str,
        now: Millis,
    ) -> Result<(Vec<SessionRow>, Vec<SessionRow>)> {
        self.read(now, |tx| {
            let this = sessions::get(tx, session)?;
            Ok((
                candidates(tx, &this, true, None)?,
                candidates(tx, &this, false, None)?,
            ))
        })
    }

    /// Of [`Store::link_candidates`], the ones that worked after this session and had started
    /// by `until`.
    pub fn worked_after(
        &mut self,
        session: &SessionRow,
        until: Millis,
        now: Millis,
    ) -> Result<Vec<SessionRow>> {
        self.read(now, |tx| candidates(tx, session, true, Some(until)))
    }

    /// The plan that came to a session, or to an earlier one of its conversation, with the
    /// newest link to it. It stays the session's plan until the person takes the link back, or
    /// rondun continues the conversation in another session.
    pub fn linked_plan(&mut self, to: &str) -> Result<Option<String>> {
        self.read(Millis::ZERO, |tx| {
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT l.plan_file FROM sessions s
                 JOIN sessions t ON {} AND t.generation <= s.generation
                 JOIN session_links l ON l.to_session = t.id
                 WHERE s.id = ?1 AND l.state = 'linked' AND l.plan_file IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM sessions o WHERE {}
                     AND o.generation >= t.generation AND o.generation < s.generation AND {})
                 ORDER BY l.from_at DESC, l.from_session LIMIT 1",
                same("t", "s"),
                same("o", "s"),
                is_taken_over("o")
            ))?;
            Ok(stmt.query_row([to], |r| r.get(0)).optional()?)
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

    /// A plan file that moved to another project is another file: the links that carry it follow.
    pub fn move_linked_plan(&mut self, from: &str, to: &str) -> Result<()> {
        self.write(Millis::ZERO, |tx| plan_is_now(tx, from, to))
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
                quoted(&[TakeoverState::Accepted, TakeoverState::Confirmed])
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
        s.decide_link(
            &from.id,
            &to.id,
            from.worked_at,
            LinkState::Linked,
            None,
            at(minute),
        )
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
        let plan = Some("p-mine-plan");
        let (mark, linked) = (old.worked_at, LinkState::Linked);
        s.decide_link(&old.id, &new.id, mark, linked, plan, at(11))
            .unwrap();
        s.adopt_project("p-mine", "p-team").unwrap();
        let plan = s.linked_plan(&new.id).unwrap().unwrap();
        assert_eq!(plan, "p-team-plan");
        assert!(s.file(&plan).unwrap().on_disk);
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

                s.decide_link(
                    &old.id,
                    &new.id,
                    old.worked_at,
                    LinkState::Dismissed,
                    None,
                    at(12),
                )
                .unwrap();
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
                code(s.decide_link(&old.id, &new.id, old.worked_at, decision, None, at(12))),
                Code::Stale
            );
        }
        assert_eq!(rows(&s, "SELECT count(*) FROM session_links"), 0);
        // The other one did nothing after this one's last work.
        assert_eq!(code(link(&mut s, &old, &new, 12)), Code::WrongState);
        assert_eq!(
            code(s.decide_link("nobody", &new.id, at(1), LinkState::Linked, None, at(12))),
            Code::NotFound
        );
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

    #[test]
    fn the_candidates_are_other_conversations_of_the_repository() {
        let mut s = store();
        let (old, new) = stopped_and_gone_on(&mut s, Agent::ClaudeCode, Agent::Codex);
        let mut child = ev(Agent::OpenCode, "child", HookEvent::Prompt, 11);
        child.parent_id = Some("new".into());
        apply(&mut s, &child);
        let mut elsewhere = ev(Agent::Codex, "elsewhere", HookEvent::Prompt, 11);
        elsewhere.root_key = "path:/work/other".into();
        apply(&mut s, &elsewhere);
        let names = |list: &[SessionRow]| -> Vec<String> {
            list.iter().map(|s| s.external_id.clone()).collect()
        };
        let (went_on, came_from) = s.link_candidates(&old.id, at(12)).unwrap();
        assert_eq!(names(&went_on), ["new"]);
        assert!(came_from.is_empty());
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
        let (said, dismissed) = (LinkState::Linked, LinkState::Dismissed);
        s.decide_link(&old.id, &third.id, old.worked_at, dismissed, None, at(12))
            .unwrap();
        s.decide_link(&old.id, &new.id, old.worked_at, said, None, at(12))
            .unwrap();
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
        let said_twice = s.decide_link(&old.id, &last.id, at(1), said, None, at(30));
        assert_eq!(code(said_twice), Code::Stale);
        let (_, came_from) = s.link_candidates(&last.id, at(30)).unwrap();
        let ids: Vec<_> = came_from.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, [again.id.clone(), new.id.clone()]);
        // Said about the old session and its present stop, it is kept for the new one.
        s.decide_link(&old.id, &last.id, at(22), said, None, at(30))
            .unwrap();
        let now = s.session_links(at(30)).unwrap();
        assert_eq!((now[0].current, &now[0].from.id), (true, &again.id));
        s.decide_link(&old.id, &last.id, at(22), dismissed, None, at(31))
            .unwrap();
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
        assert_eq!(came_from[0].id, again.id);
        link(&mut s, &came_from[0], &new, 10).unwrap();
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
                "INSERT INTO session_links VALUES (?1, 1, 1, ?2, 2, 'linked', 'plan', 1)",
                [&next.id, &old.id],
            )
            .unwrap();
        assert_eq!(s.linked_plan(&old.id).unwrap().as_deref(), Some("plan"));
        assert_eq!(s.linked_plan(&again.id).unwrap(), None);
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
        assert_eq!(after.prompts, [(at(11), "Go on with plans/a.md".into())]);
        assert_eq!(after.worked_at, Some(at(11)));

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
}
