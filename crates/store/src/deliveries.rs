//! Messages on their way to this machine's agents (`rules::message::DeliveryState`): what the
//! team server lists for a session, what a hook takes and gives to the agent, and what is still
//! to be reported.
//!
//! One row per message and session, and `rules::message::delivery_step` decides every move. The
//! row stays after the message was given, without its text, so the same message is never given
//! twice, however often the server lists it. A list replaces what waits: a question that was
//! answered or withdrawn meanwhile is no longer given.
//!
//! An agent hears a message, not a session. A tool that closes a conversation and opens it again
//! gets a new session, and the server, which knows only sessions, lists for it everything of the
//! last day: also what the conversation was given before ([`given_before`]) and what it sent itself
//! ([`sent::Own`]). Neither is given to it (again). A cloud session is closed and opened each time
//! its sandbox sleeps.
//!
//! What waits for a session that is over goes to the one that goes on with its work ([`hand_on`]):
//! the server lists nothing for a session that is over. When both are of this machine, the new one
//! gets it here; otherwise this machine passes it on by the team server ([`crate::sent`]), as its
//! sender's machine may do too. `rules::message::message_key` says that all of these are one.
//!
//! A message that was handed on is a row of the new session that names the old one (`for_session`).
//! Until a hook takes it, that is only where it is laid out: the hook asks once more who goes on
//! with the work, because a person can take a link back.

use crate::error::word;
use crate::sent::{self, Heard, Lines};
use crate::{Result, Store, sessions};
use api::delivery::{LISTED_MAX, SHOWN_MAX, SessionMessages, SessionShown};
use api::requests::Board;
use api::views::MessageView;
use api::{MessageId, SessionId};
use rules::message::{
    DeliveryMove, DeliveryState, GIVING_FOR, Hearing, MessageKind, MessageWord, NEWS_FOR, Passing,
    Reach, SentState, answer_id, delivery_now, delivery_step, heard_before, message_key,
    still_news,
};
use rules::session::SessionState;
use rules::{ClosedList, Millis};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::{HashMap, HashSet};

/// How long a message that was given and reported is remembered.
const KEEP: Millis = Millis::days(30);

/// Messages a hook took to give to its agent: it has [`GIVING_FOR`] to print them, and then says
/// so ([`Store::messages_printed`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakenMessages {
    pub text: String,
    pub messages: Vec<MessageId>,
    /// Those of them that were handed on, each with the session it is for. An answer has the id of
    /// its question, and may take its place meanwhile ([`answer_there`]): this tells them apart.
    pub handed: Vec<(MessageId, SessionId)>,
}

impl TakenMessages {
    /// The session `message` is for, when that is another one than the one that took it.
    fn for_session(&self, message: &MessageId) -> Option<&str> {
        let mut handed = self.handed.iter();
        let (_, to) = handed.find(|(id, _)| id == message)?;
        Some(to.as_str())
    }
}

/// What the core has to tell and ask the team server about a repository's messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveriesDue {
    /// The feed number of the copy the question goes with.
    pub feed_seq: i64,
    pub shown: Vec<SessionShown>,
}

/// The open session states, as SQL text.
fn open_states() -> String {
    let open: Vec<String> = SessionState::ALL
        .iter()
        .filter(|s| s.is_open())
        .map(|s| format!("'{}'", s.as_str()))
        .collect();
    open.join(",")
}

/// A delivery's state at `now`, or `None` when this machine doesn't know the message.
fn state(
    tx: &Transaction<'_>,
    session: &str,
    message: &str,
    now: Millis,
) -> Result<Option<DeliveryState>> {
    let row: Option<(String, Option<i64>)> = tx
        .query_row(
            "SELECT state, giving_until FROM message_deliveries
              WHERE session_id = ?1 AND message_id = ?2",
            params![session, message],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(s, until)| Ok(delivery_now(word(&s)?, until.map(Millis), now)))
        .transpose()
}

/// The reports of `messages`, made for `session`, are dealt with. A message that was handed on is
/// reported for the session it was for: the team server knows of no other.
fn settle(tx: &Transaction<'_>, session: &str, messages: &[MessageId]) -> Result<()> {
    for m in messages {
        let from = Some(DeliveryState::Given);
        if let Some(to) = delivery_step(from, DeliveryMove::Settled) {
            tx.execute(
                "UPDATE message_deliveries SET state = ?3
                  WHERE coalesce(for_session, session_id) = ?1 AND message_id = ?2
                    AND state = 'given'",
                params![session, m.as_str(), to.as_str()],
            )?;
        }
    }
    Ok(())
}

/// SQL: what the agent of session `?1` was given and no report says yet: in this session, or in an
/// earlier one of its conversation.
fn unreported() -> String {
    format!(
        "state = 'given' AND (session_id = ?1 OR (for_session IS NULL AND session_id IN (
           SELECT s.id FROM sessions n
             JOIN sessions s ON {} AND s.generation < n.generation
            WHERE n.id = ?1)))",
        crate::session_links::same("s", "n")
    )
}

/// The rows of `session` that are the message with `key`: its id and its state.
pub(crate) fn same_message(
    tx: &Transaction<'_>,
    session: &str,
    key: &str,
    now: Millis,
) -> Result<Vec<(String, DeliveryState)>> {
    rows_of(tx, "session_id = ?1", session, key, now)
}

/// SQL: a delivery `d` of session `s` that this one's own agent was given. One from after the
/// session's end was heard by another agent ([`heard_later`]).
const BY_ITS_AGENT: &str =
    "d.state IN ('given', 'reported') AND (s.ended_at IS NULL OR d.given_at <= s.ended_at)";

/// The messages, by `rules::message::message_key`, that the agent of `session` was given in an
/// earlier session of the same conversation, or is being given there now: closed and opened again,
/// the agent still has them. What a hook took and didn't print in its time never reached the agent,
/// so it isn't among them. Nor is what counts as given to a session since it is over: another agent
/// heard that ([`heard_later`]).
pub(crate) fn given_before(
    tx: &Transaction<'_>,
    session: &str,
    now: Millis,
) -> Result<HashMap<String, Hearing>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT d.message_id, coalesce(d.for_session, d.session_id), d.state, d.giving_until
           FROM sessions n
           JOIN sessions s ON {} AND s.generation < n.generation
           JOIN message_deliveries d ON d.session_id = s.id
          WHERE n.id = ?1 AND (d.state = 'giving' OR ({BY_ITS_AGENT}))",
        crate::session_links::same("s", "n")
    ))?;
    let mut rows = stmt.query([session])?;
    let mut out: HashMap<String, Hearing> = HashMap::new();
    while let Some(r) = rows.next()? {
        let key = message_key(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?);
        let until: Option<i64> = r.get(3)?;
        let state = delivery_now(word(&r.get::<_, String>(2)?)?, until.map(Millis), now);
        let heard = out.entry(key).or_default();
        *heard = state.heard().max(*heard);
    }
    Ok(out)
}

/// The rows that are the message with `key`, of those `whose` holds for.
fn rows_of(
    tx: &Transaction<'_>,
    whose: &str,
    session: &str,
    key: &str,
    now: Millis,
) -> Result<Vec<(String, DeliveryState)>> {
    let rows: Vec<(String, String, Option<i64>, Option<String>)> = tx
        .prepare_cached(&format!(
            "SELECT message_id, state, giving_until, for_session FROM message_deliveries
              WHERE {whose}"
        ))?
        .query_map([session], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (id, state, until, for_session) in rows {
        if message_key(&id, for_session.as_deref().unwrap_or(session)) == key {
            let state = delivery_now(word(&state)?, until.map(Millis), now);
            out.push((id, state));
        }
    }
    Ok(out)
}

/// Whether the message with `key` was heard for `session`: by its own agent or by the one of
/// another session that was given it in its place. That stays heard when the link to that one is
/// taken back.
pub(crate) fn heard_for(
    tx: &Transaction<'_>,
    session: &str,
    key: &str,
    now: Millis,
) -> Result<Hearing> {
    let whose = "session_id = ?1 OR for_session = ?1";
    let rows = rows_of(tx, whose, session, key, now)?;
    let heard = rows.iter().map(|(_, state)| state.heard());
    Ok(heard.max().unwrap_or_default())
}

/// Whether the answer to the question `id` that `session` asked was heard for it. The answer has the
/// id of its question, which a session on the way may have been asked itself, or passed on to the one
/// who asked: only a row with that id for the one who asked is the answer's.
fn answer_heard(tx: &Transaction<'_>, session: &str, id: &str, now: Millis) -> Result<Hearing> {
    let rows: Vec<(String, Option<i64>)> = tx
        .prepare_cached(
            "SELECT state, giving_until FROM message_deliveries
              WHERE message_id = ?2 AND coalesce(for_session, session_id) = ?1",
        )?
        .query_map([session, id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut heard = Hearing::No;
    for (state, until) in rows {
        heard = heard.max(delivery_now(word(&state)?, until.map(Millis), now).heard());
    }
    Ok(heard)
}

/// What a hook took and didn't note in its time waits again ([`delivery_now`]). An open session's
/// next hook finds that out. For one that is over, for what was handed on, and for a question whose
/// answer waits for its place ([`answer_there`]), nothing that happens in the team says it, so every
/// round asks. Whether there was any: [`hand_on`] sees to it then.
pub(crate) fn times_ran_out(tx: &Transaction<'_>, repository: &str, now: Millis) -> Result<bool> {
    let n = tx
        .prepare_cached(&format!(
            "UPDATE message_deliveries AS d SET state = ?3, giving_until = NULL
              WHERE d.state = 'giving' AND d.giving_until <= ?2
                AND EXISTS (SELECT 1 FROM sessions s WHERE s.id = d.session_id
                              AND s.repository_id = ?1
                              AND (d.for_session IS NOT NULL OR s.state NOT IN ({})
                                OR EXISTS (SELECT 1 FROM message_deliveries a
                                            WHERE a.message_id = d.message_id
                                              AND a.session_id <> d.session_id
                                              AND a.state = 'waiting')))",
            open_states()
        ))?
        .execute(params![repository, now.0, DeliveryState::Waiting.as_str()])?;
    Ok(n > 0)
}

/// Whether the answer to `session`'s own question is here, for it or for whoever goes on with its
/// work.
pub(crate) fn has_answer(tx: &Transaction<'_>, session: &str, question: &str) -> Result<bool> {
    Ok(tx
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM message_deliveries
              WHERE message_id = ?2 AND coalesce(for_session, session_id) = ?1)",
        )?
        .query_row(params![session, question], |r| r.get(0))?)
}

/// `m`, the answer to `session`'s own question, waits for it, as when the team server lists it. A
/// session this store doesn't know is left to the server.
pub(crate) fn wait_for(tx: &Transaction<'_>, session: &str, m: &MessageView) -> Result<()> {
    let Some(state) = delivery_step(None, DeliveryMove::Listed) else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO message_deliveries (session_id, message_id, state, view, sent_at)
         SELECT id, ?2, ?3, ?4, ?5 FROM sessions WHERE id = ?1
         ON CONFLICT DO NOTHING",
        params![
            session,
            m.id.as_str(),
            state.as_str(),
            serde_json::to_string(m)?,
            m.created_at.0
        ],
    )?;
    Ok(())
}

/// A later session heard the message that was sent to `session` of this machine under the id
/// `message`: it counts as shown to `session` too, and the team server is told so. Then everybody
/// who asks about that one knows it: its sender, the web app, a machine that doesn't know who goes
/// on with the work. `listed`: the team server says now that it wasn't shown, after it took the
/// report of it.
///
/// Such a row is from after the session's end, also when both are noted in one write: its own agent
/// didn't get the message ([`given_before`]). This store may learn of the end only later, from the
/// board that comes after this news. Then the row is from a time that no such end reaches. A row
/// that the session's agent got keeps its time.
pub(crate) fn heard_later(
    tx: &Transaction<'_>,
    session: &str,
    message: &str,
    sent_at: Millis,
    listed: bool,
    now: Millis,
) -> Result<()> {
    // Given to the one that goes on with its work here, the row for that one says it.
    let handed: Option<String> = tx
        .prepare_cached(
            "SELECT session_id FROM message_deliveries
              WHERE for_session = ?1 AND message_id = ?2 AND state <> 'waiting' LIMIT 1",
        )?
        .query_row([session, message], |r| r.get(0))
        .optional()?;
    let row = handed.as_deref().unwrap_or(session);
    let from = state(tx, row, message, now)?;
    let mv = match from {
        Some(DeliveryState::Reported) if listed => DeliveryMove::Listed,
        _ => DeliveryMove::HasIt,
    };
    let Some(to) = delivery_step(from, mv) else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO message_deliveries (session_id, message_id, state, sent_at, given_at)
         VALUES (?1, ?2, ?3, ?4,
           max(?5, coalesce((SELECT ended_at + 1 FROM sessions WHERE id = ?1), ?6)))
         ON CONFLICT DO UPDATE SET state = ?3, view = NULL, giving_until = NULL,
             given_at = coalesce(given_at, excluded.given_at)
           WHERE state IN ('waiting', 'giving', 'reported')",
        params![row, message, to.as_str(), sent_at.0, now.0, (now + KEEP).0],
    )?;
    Ok(())
}

/// Takes the server's list of what `session` hasn't been shown. `settled`: the reports the same
/// answer deals with, so none of them is due again because of it.
fn list(
    tx: &Transaction<'_>,
    session: &str,
    listed: &[MessageView],
    settled: &[MessageId],
    now: Millis,
) -> Result<()> {
    let known: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
        [session],
        |r| r.get(0),
    )?;
    if !known {
        return Ok(());
    }
    // Its own messages aren't given back to it, nor reported: nobody else heard them because of
    // that. But they keep their places in the server's list until they are reported, and a full list
    // leaves newer messages out. So then its notices count as given. One to a session doesn't: it
    // would count as heard by that one. Nor do its questions: under a question's id its answer comes.
    let own = sent::Own::of(tx, session)?;
    let full = listed.len() >= LISTED_MAX;
    let makes_room = |m: &MessageView| full && m.is_notice() && m.to_session.is_none();
    let listed: Vec<&MessageView> = listed
        .iter()
        .filter(|m| makes_room(m) || !own.has(m))
        .collect();
    // What an earlier session's hook has to print now may never reach the agent: it is given here.
    let before = given_before(tx, session, now)?;
    // An answer is one to the session's own question, and its id is the question's. So what was
    // given under that id before, or passed it on, was the question.
    let has_before = |m: &MessageView| {
        m.answer.is_none()
            && before.get(&message_key(m.id.as_str(), session)) == Some(&Hearing::Yes)
    };
    // What waits and isn't listed any more: answered or withdrawn, or shown by another report.
    let mut waiting: Vec<String> = tx
        .prepare_cached(
            "SELECT message_id FROM message_deliveries
              WHERE session_id = ?1 AND for_session IS NULL
                AND (state = 'waiting' OR (state = 'giving' AND giving_until <= ?2))",
        )?
        .query_map(params![session, now.0], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    waiting.retain(|id| !listed.iter().any(|m| m.id.as_str() == id));
    for id in &waiting {
        tx.execute(
            "DELETE FROM message_deliveries WHERE session_id = ?1 AND message_id = ?2",
            params![session, id],
        )?;
    }
    for m in listed {
        let from = state(tx, session, m.id.as_str(), now)?;
        let view = serde_json::to_string(m)?;
        match (from, delivery_step(from, DeliveryMove::Listed)) {
            (None, Some(to)) => {
                // Its sender passes on what this machine handed on: one message.
                let key = message_key(m.id.as_str(), session);
                let mut has_it = has_before(m) || own.has(m);
                let mut being_given = false;
                let same = match m.answer {
                    Some(_) => Vec::new(),
                    None => same_message(tx, session, &key, now)?,
                };
                for (id, state) in same {
                    match state {
                        DeliveryState::Waiting => drop_row(tx, session, &id)?,
                        DeliveryState::Giving => being_given = true,
                        DeliveryState::Given | DeliveryState::Reported => has_it = true,
                    }
                }
                if being_given && !has_it {
                    // Whether that hook printed it isn't known yet. The server lists this one
                    // again.
                    continue;
                }
                if let (true, Some(to)) = (has_it, delivery_step(from, DeliveryMove::HasIt)) {
                    tx.execute(
                        "INSERT INTO message_deliveries
                           (session_id, message_id, state, sent_at, given_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![session, m.id.as_str(), to.as_str(), m.created_at.0, now.0],
                    )?;
                    continue;
                }
                tx.execute(
                    "INSERT INTO message_deliveries (session_id, message_id, state, view, sent_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![session, m.id.as_str(), to.as_str(), view, m.created_at.0],
                )?;
            }
            (Some(_), Some(to)) if !settled.contains(&m.id) => {
                tx.execute(
                    "UPDATE message_deliveries SET state = ?3
                      WHERE session_id = ?1 AND message_id = ?2 AND state = 'reported'",
                    params![session, m.id.as_str(), to.as_str()],
                )?;
            }
            (Some(DeliveryState::Waiting), None) => {
                let has_it = has_before(m) || own.has(m);
                // A version before 0.2.21 let it wait for this session all the same.
                if let (true, Some(to)) = (has_it, delivery_step(from, DeliveryMove::HasIt)) {
                    tx.execute(
                        "UPDATE message_deliveries
                            SET state = ?3, view = NULL, giving_until = NULL, given_at = ?4
                          WHERE session_id = ?1 AND message_id = ?2 AND for_session IS NULL
                            AND state IN ('waiting', 'giving')",
                        params![session, m.id.as_str(), to.as_str(), now.0],
                    )?;
                    continue;
                }
                // Still waiting: its words may have changed (a question is overdue now). An answer
                // that took its place since stays.
                tx.execute(
                    "UPDATE message_deliveries SET view = ?3
                      WHERE session_id = ?1 AND message_id = ?2 AND for_session IS NULL
                        AND state IN ('waiting', 'giving')",
                    params![session, m.id.as_str(), view],
                )?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Drops what was handed on, or waits for a session that is over, and was answered or shown to
/// another since: the server lists neither.
fn drop_settled(tx: &Transaction<'_>, repository: &str, board: &Board, now: Millis) -> Result<()> {
    let handed: Vec<(String, String, String)> = tx
        .prepare_cached(&format!(
            "SELECT d.session_id, d.message_id, d.view FROM message_deliveries d
               JOIN sessions s ON s.id = d.session_id
              WHERE s.repository_id = ?1 AND (d.for_session IS NOT NULL OR s.state NOT IN ({}))
                AND (d.state = 'waiting' OR (d.state = 'giving' AND d.giving_until <= ?2))",
            open_states()
        ))?
        .query_map(params![repository, now.0], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (session, id, view) in handed {
        let Ok(m) = serde_json::from_str::<MessageView>(&view) else {
            continue;
        };
        let settled = if m.is_notice() {
            let mut notices = board.notices.iter();
            notices.any(|b| b.id == m.id && b.shown_at.is_some())
        } else {
            m.answer.is_none() && sent::is_closed(board, m.id.as_str())
        };
        if settled {
            drop_row(tx, &session, &id)?;
        }
    }
    Ok(())
}

/// `message` isn't for `session` after all: it no longer waits for it.
pub(crate) fn forget_waiting(tx: &Transaction<'_>, session: &str, message: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM message_deliveries
          WHERE session_id = ?1 AND message_id = ?2 AND state = 'waiting'",
        params![session, message],
    )?;
    Ok(())
}

fn drop_row(tx: &Transaction<'_>, session: &str, message: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM message_deliveries WHERE session_id = ?1 AND message_id = ?2",
        params![session, message],
    )?;
    Ok(())
}

/// A message that waits for a session, by what is known here.
struct Waits {
    /// The session it is for.
    to: String,
    /// The session it is with: that one, or one of this machine that it was passed on to, for a
    /// question that one heard as a notice.
    with: String,
    message: MessageView,
    /// The session that has its row here: one that is over, or one it was handed on to.
    listed_for: Option<String>,
}

/// What waits for sessions of `repository`: what this machine had listed for those that are over,
/// what it handed on, and what the board has. Messages this machine's person may not read are in
/// none of them.
fn waiting(
    tx: &Transaction<'_>,
    repository: &str,
    board: &Board,
    open: &OpenQuestions<'_>,
    now: Millis,
) -> Result<Vec<Waits>> {
    let listed: Vec<(String, String, Option<String>, String)> = tx
        .prepare_cached(&format!(
            "SELECT d.session_id, d.message_id, d.for_session, d.view FROM message_deliveries d
               JOIN sessions s ON s.id = d.session_id
              WHERE s.repository_id = ?1 AND (d.for_session IS NOT NULL OR s.state NOT IN ({}))
                AND (d.state = 'waiting' OR (d.state = 'giving' AND d.giving_until <= ?2))
              ORDER BY d.sent_at, d.message_id",
            open_states()
        ))?
        .query_map(params![repository, now.0], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (session, id, for_session, view) in listed {
        let to = for_session.unwrap_or_else(|| session.clone());
        match serde_json::from_str::<MessageView>(&view) {
            Ok(message)
                if message.answer.is_some()
                    || message
                        .to_session
                        .as_ref()
                        .is_some_and(|s| s.as_str() == to) =>
            {
                out.push(Waits {
                    with: to.clone(),
                    to,
                    message,
                    listed_for: Some(session),
                });
            }
            // One to an item or to everyone, the server lists for the new session itself.
            _ => drop_row(tx, &session, &id)?,
        }
    }
    let unshown = board.notices.iter().filter(|m| m.shown_at.is_none());
    for m in unshown.chain(&board.questions) {
        if let Some(to) = &m.to_session {
            out.push(Waits {
                to: to.as_str().to_owned(),
                with: to.as_str().to_owned(),
                message: m.clone(),
                listed_for: None,
            });
        }
    }
    out.extend(questions_passed_on(tx, repository, open)?);
    Ok(out)
}

/// The open questions to a session, by what each has in common with the notices that pass it on
/// ([`message_key`]).
type OpenQuestions<'a> = HashMap<String, (&'a str, &'a MessageView)>;

fn open_questions(board: &Board) -> OpenQuestions<'_> {
    let to_sessions = board.questions.iter().filter_map(|q| {
        let to = q.to_session.as_ref()?.as_str();
        Some((message_key(q.id.as_str(), to), (to, q)))
    });
    to_sessions.collect()
}

/// The questions of `open` that a session of this machine heard as a notice that passed them
/// on, and that is over by now.
fn questions_passed_on(
    tx: &Transaction<'_>,
    repository: &str,
    open: &OpenQuestions<'_>,
) -> Result<Vec<Waits>> {
    if open.is_empty() {
        return Ok(Vec::new());
    }
    let heard: Vec<(String, String)> = tx
        .prepare_cached(&format!(
            "SELECT DISTINCT d.message_id, coalesce(d.for_session, d.session_id)
               FROM message_deliveries d JOIN sessions s ON s.id = d.session_id
              WHERE s.repository_id = ?1 AND s.state NOT IN ({}) AND {BY_ITS_AGENT}",
            open_states()
        ))?
        .query_map([repository], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (id, with) in heard {
        if let Some((to, q)) = open.get(&message_key(&id, &with))
            && *to != with
        {
            out.push(Waits {
                to: (*to).to_owned(),
                with,
                message: (*q).clone(),
                listed_for: None,
            });
        }
    }
    Ok(out)
}

/// Sees to what waits for sessions of `repository` that are over and whose work another one goes on
/// with, and to what was handed on to one that doesn't any more. When both are of this machine, the
/// new one gets it here. When one of those on the way is, this machine passes it on by the team
/// server ([`sent::take_up`]): the machine of the new session can't say for the old one that it was
/// shown, and the machine of the old one is the only one that surely sees it. What a later session
/// heard already counts as shown to the old one. What a hook is giving now stays where it is until
/// that is known ([`Hearing::Now`]): a round sees to it again ([`times_ran_out`]).
///
/// `copy_seq`: the feed number of `board`. `fresh`: it was read just now. Repeating it changes
/// nothing.
pub(crate) fn hand_on(
    tx: &Transaction<'_>,
    repository: &str,
    board: &Board,
    copy_seq: i64,
    fresh: bool,
    now: Millis,
) -> Result<()> {
    let lines = Lines {
        repository,
        board: Some(board),
    };
    drop_settled(tx, repository, board, now)?;
    let open = open_questions(board);
    for w in waiting(tx, repository, board, &open, now)? {
        let done = hand_on_one(tx, &lines, &w, &open, (copy_seq, fresh), now)?;
        if let (true, Some(session)) = (done, &w.listed_for) {
            drop_row(tx, session, w.message.id.as_str())?;
        }
    }
    Ok(())
}

/// [`hand_on`], of one message. Whether nothing more is to be done with its row here.
fn hand_on_one(
    tx: &Transaction<'_>,
    lines: &Lines<'_>,
    w: &Waits,
    open: &OpenQuestions<'_>,
    (copy_seq, fresh): (i64, bool),
    now: Millis,
) -> Result<bool> {
    let (m, to) = (&w.message, w.to.as_str());
    let (id, way) = (m.id.as_str(), lines.way(tx, &w.with)?);
    if matches!(way.reach, Reach::Itself | Reach::OverElsewhere(_)) {
        return Ok(true);
    }
    let key = message_key(id, to);
    // An answer that is passed on is a message of its own.
    let followed = match &m.answer {
        Some(_) => match answer_id(id) {
            Some(answer) => sent::followed(tx, &message_key(&answer, to))?,
            None => None,
        },
        None => sent::followed(tx, &key)?,
    };
    let old_here = lines.here(tx, to)?;
    let notice = m.answer.is_none() && m.is_notice();
    let heard = match notice {
        true => sent::heard(tx, lines, (id, to), &way.through, &[], now)?,
        false => Heard::No,
    };
    let mut by_any = heard.hearing();
    // Also by one that nothing here says is on the way from `to`. An open question goes on all the
    // same: the notice that passes it on was heard, and it has no answer yet.
    if notice && followed == Some(SentState::Heard) && !open.contains_key(&key) {
        by_any = Hearing::Yes;
    }
    // Only this machine gives or sends an answer.
    if m.answer.is_some() {
        by_any = by_any.max(answer_heard(tx, to, id, now)?);
    }
    // Of a notice too: it may pass on a question that this conversation was given before.
    let by_conversation = match way.reach.goes_on() {
        Some(next) if m.answer.is_none() => sent::heard_by_conversation(tx, next, &key, now)?,
        _ => Hearing::No,
    };
    // An answer is heard once, like a notice.
    let kind = if notice || m.answer.is_some() {
        MessageKind::Notice
    } else {
        MessageKind::Question
    };
    match heard_before(kind, by_any, by_conversation) {
        Hearing::No => {}
        Hearing::Now => return Ok(false),
        Hearing::Yes => {
            if notice && old_here {
                let listed = fresh && w.listed_for.is_none();
                heard_later(tx, to, id, m.created_at.into(), listed, now)?;
            }
            // The row of `to` says now that a notice was heard.
            return Ok(!notice || w.listed_for.as_deref() != Some(to));
        }
    }
    let linked = matches!(way.reach, Reach::Linked(_));
    let next = match way.reach {
        // It waits there already.
        Reach::Successor(next) | Reach::Linked(next) if w.listed_for.as_ref() == Some(&next) => {
            return Ok(false);
        }
        Reach::Successor(next) | Reach::Linked(next) => next,
        Reach::Itself | Reach::OverElsewhere(_) => return Ok(true),
        // Its conversation may be opened again, or another session take the work over: as long as
        // the message is news, counted from the end of a session that didn't hear it before.
        reach @ (Reach::Unknown | Reach::Nobody(_)) => {
            let mut since = Millis::from(m.answered_at.unwrap_or(m.created_at));
            if let Reach::Nobody(ended) = reach {
                since = since.max(ended);
            }
            return Ok(now.0.saturating_sub(since.0) >= NEWS_FOR.0);
        }
    };
    let mut one_is_here = false;
    for session in &way.through {
        one_is_here |= lines.here(tx, session)?;
    }
    let own_words = sent::Own::of(tx, &next)?.has(m);
    let answer_followed = m.answer.is_some() && followed.is_some();
    if own_words || !one_is_here || answer_followed {
        return Ok(true);
    }
    match heard {
        Heard::No if old_here && w.with == to && lines.here(tx, &next)? => {
            let there = match m.answer {
                Some(_) => match answer_there(tx, to, &next, id, now)? {
                    Some(there) => there,
                    None => return Ok(false),
                },
                None => !same_message(tx, &next, &key, now)?.is_empty(),
            };
            if !there {
                give(tx, m, to, &next, now)?;
            }
        }
        // Only this machine knows of a link, and can't say for a session of another one that it was
        // shown.
        _ if linked => {}
        // Whoever follows it asks the team server first.
        _ => sent::take_up(tx, lines, m, (to, &w.with), copy_seq)?,
    }
    Ok(true)
}

/// Whether `next` has the answer to the question `id` that `to` asked. When it was asked that itself,
/// its row of the question gives way: a question that has an answer isn't given any more. `None`: not
/// yet, because a hook is giving the question now, or it is still to be reported. A round sees to it
/// after that ([`times_ran_out`], [`Store::deliveries_answered`]).
fn answer_there(
    tx: &Transaction<'_>,
    to: &str,
    next: &str,
    id: &str,
    now: Millis,
) -> Result<Option<bool>> {
    let there: bool = tx
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM message_deliveries
              WHERE session_id = ?1 AND message_id = ?2 AND for_session = ?3)",
        )?
        .query_row([next, id, to], |r| r.get(0))?;
    if there {
        return Ok(Some(true));
    }
    match state(tx, next, id, now)? {
        Some(DeliveryState::Giving | DeliveryState::Given) => return Ok(None),
        Some(DeliveryState::Waiting | DeliveryState::Reported) => drop_row(tx, next, id)?,
        None => {}
    }
    Ok(Some(false))
}

/// `m`, a message for session `to`, waits for `next`, which goes on with the work of `to`.
fn give(tx: &Transaction<'_>, m: &MessageView, to: &str, next: &str, now: Millis) -> Result<()> {
    let Some(state) = delivery_step(None, DeliveryMove::Listed) else {
        return Ok(());
    };
    let mut m = m.clone();
    if m.word.known() == Some(MessageWord::Undeliverable) {
        m.word = MessageWord::Waiting.into();
    }
    m.word = m.word_now(Some(Reach::<String>::Itself), Passing::Nobody, now);
    tx.execute(
        "INSERT INTO message_deliveries
           (session_id, message_id, state, view, sent_at, for_session)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            next,
            m.id.as_str(),
            state.as_str(),
            serde_json::to_string(&m)?,
            m.created_at.0,
            to
        ],
    )?;
    Ok(())
}

/// The hook of `session` printed `message`, which is for `to` when that is another session.
fn printed(
    tx: &Transaction<'_>,
    session: &str,
    message: &MessageId,
    to: Option<&str>,
    now: Millis,
) -> Result<()> {
    let from = state(tx, session, message.as_str(), now)?;
    if let Some(given) = delivery_step(from, DeliveryMove::Printed) {
        // The session may be over by now. Its own agent got it all the same, and a time after the
        // end says that another one did ([`BY_ITS_AGENT`]).
        tx.execute(
            "UPDATE message_deliveries
                SET state = ?3, view = NULL, giving_until = NULL,
                    given_at = min(?4, coalesce(
                      (SELECT ended_at FROM sessions WHERE id = ?1), ?4))
              WHERE session_id = ?1 AND message_id = ?2 AND for_session IS ?5
                AND state IN ('waiting', 'giving')",
            params![session, message.as_str(), given.as_str(), now.0, to],
        )?;
    }
    Ok(())
}

/// Of the sessions `handed` whose messages were handed on to `session`, those whose work goes on
/// elsewhere by now, or whose link was taken back.
fn no_longer_for<'a>(
    tx: &Transaction<'_>,
    session: &str,
    handed: impl Iterator<Item = &'a str>,
) -> Result<HashSet<String>> {
    let handed: HashSet<&str> = handed.collect();
    let mut out = HashSet::new();
    if handed.is_empty() {
        return Ok(out);
    }
    let repository = sessions::get(tx, session)?.repository_id;
    let copy = sent::copy(tx, &repository)?;
    let lines = Lines {
        repository: &repository,
        board: copy.as_ref().map(|(board, _)| board),
    };
    for to in handed {
        if !lines.leads_to(tx, to, session)? {
            out.insert(to.to_owned());
        }
    }
    Ok(out)
}

impl Store {
    /// Takes the team server's answer about one session: the reports it dealt with
    /// ([`Store::reports_due`]), and what the session hasn't been shown.
    pub fn save_messages(
        &mut self,
        session: &str,
        listed: &[MessageView],
        settled: &[MessageId],
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| {
            settle(tx, session, settled)?;
            if let Some(to) = delivery_step(Some(DeliveryState::Given), DeliveryMove::Settled) {
                let mut settles = tx.prepare_cached(&format!(
                    "UPDATE message_deliveries SET state = ?3 WHERE message_id = ?2 AND {}",
                    unreported()
                ))?;
                for m in settled {
                    settles.execute(params![session, m.as_str(), to.as_str()])?;
                }
            }
            list(tx, session, listed, settled, now)
        })
    }

    /// Takes the messages that wait for `session`, the newest first, as many as fit whole in `room`
    /// characters, for the hook to print. Another hook can't take them until [`GIVING_FOR`] has
    /// passed. `None` when nothing waits or fits. Without a message it is one read.
    pub fn take_messages(
        &mut self,
        session: &str,
        room: usize,
        now: Millis,
    ) -> Result<Option<TakenMessages>> {
        const WAITING: &str =
            "session_id = ?1 AND (state = 'waiting' OR (state = 'giving' AND giving_until <= ?2))";
        let any: bool = self.read(now, |tx| {
            Ok(tx.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM message_deliveries WHERE {WAITING})"),
                params![session, now.0],
                |r| r.get(0),
            )?)
        })?;
        if !any {
            return Ok(None);
        }
        self.write(now, |tx| {
            let rows: Vec<(String, String, Option<String>)> = tx
                .prepare_cached(&format!(
                    "SELECT message_id, view, for_session FROM message_deliveries WHERE {WAITING}
                      ORDER BY sent_at DESC, message_id DESC"
                ))?
                .query_map(params![session, now.0], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let handed = rows.iter().filter_map(|(_, _, to)| to.as_deref());
            let elsewhere = no_longer_for(tx, session, handed)?;
            let mut views = Vec::with_capacity(rows.len());
            for (id, view, for_session) in rows {
                // The next round sees to it ([`hand_on`]).
                if for_session.as_ref().is_some_and(|to| elsewhere.contains(to)) {
                    continue;
                }
                // A message this version can't read, or one that is no news any more, isn't given.
                match serde_json::from_str::<MessageView>(&view) {
                    Ok(m)
                        if still_news(
                            m.address(),
                            m.created_at.into(),
                            m.answered_at.map(Into::into),
                            now,
                        ) =>
                    {
                        views.push((m, for_session.map(SessionId::new)));
                    }
                    _ => {
                        tx.execute(
                            "DELETE FROM message_deliveries WHERE session_id = ?1 AND message_id = ?2",
                            params![session, id],
                        )?;
                    }
                }
            }
            // An answer is news from when it was given, however old the question is.
            let news = |m: &MessageView| Millis::from(m.answered_at.unwrap_or(m.created_at));
            views.sort_by_key(|(m, _)| std::cmp::Reverse(news(m)));
            let told: Vec<String> = views
                .iter()
                .map(|(m, to)| m.told(to.as_ref(), now))
                .collect();
            let Some((text, n)) = api::delivery::told_in(&told, room) else {
                return Ok(None);
            };
            let mut messages = Vec::with_capacity(n);
            let mut handed = Vec::new();
            for (m, to_another) in &views[..n] {
                let from = state(tx, session, m.id.as_str(), now)?;
                let Some(to) = delivery_step(from, DeliveryMove::Take) else {
                    continue;
                };
                tx.execute(
                    &format!(
                        "UPDATE message_deliveries SET state = ?3, giving_until = ?4
                          WHERE {WAITING} AND message_id = ?5"
                    ),
                    params![
                        session,
                        now.0,
                        to.as_str(),
                        (now + GIVING_FOR).0,
                        m.id.as_str()
                    ],
                )?;
                messages.push(m.id.clone());
                handed.extend(to_another.clone().map(|to| (m.id.clone(), to)));
            }
            Ok(Some(TakenMessages {
                text,
                messages,
                handed,
            }))
        })
    }

    /// The hook printed the messages it took: the agent has them, and the report is due. Their
    /// text is forgotten. What took the place of one of them since waits as before.
    pub fn messages_printed(
        &mut self,
        session: &str,
        taken: &TakenMessages,
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| {
            for m in &taken.messages {
                printed(tx, session, m, taken.for_session(m), now)?;
            }
            Ok(())
        })
    }

    /// The same for a fenced hook, which says only the ids: what is there under them counts as what
    /// it printed.
    pub fn messages_printed_by_id(
        &mut self,
        session: &str,
        messages: &[MessageId],
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| {
            for m in messages {
                let to: Option<Option<String>> = tx
                    .query_row(
                        "SELECT for_session FROM message_deliveries
                          WHERE session_id = ?1 AND message_id = ?2",
                        params![session, m.as_str()],
                        |r| r.get(0),
                    )
                    .optional()?;
                printed(tx, session, m, to.flatten().as_deref(), now)?;
            }
            Ok(())
        })
    }

    /// [`Store::messages_printed`] as the last thing this process does. A tool that stops it later
    /// drops what it printed, so nothing slow comes after the note: the disk isn't waited for, and
    /// the store isn't closed, which would write the log back into its file. When the power goes,
    /// the note can be lost, and the messages are given once more. The next process reads the log,
    /// as after any that was stopped.
    pub fn messages_printed_last(
        self,
        session: &str,
        taken: &TakenMessages,
        now: Millis,
    ) -> Result<()> {
        let mut store = std::mem::ManuallyDrop::new(self);
        store.conn.execute_batch("PRAGMA synchronous = NORMAL;")?;
        store.messages_printed(session, taken, now)
    }

    /// The messages given to `session`'s agent that the team server hasn't taken the report of,
    /// at most [`SHOWN_MAX`]. Also what it was given in an earlier session of the conversation, one
    /// that ended before any report of it arrived: then this one says it, in its own name, after its
    /// own.
    pub fn reports_due(&mut self, session: &str, now: Millis) -> Result<Vec<MessageId>> {
        self.read(now, |tx| {
            Ok(tx
                .prepare_cached(&format!(
                    "SELECT message_id FROM message_deliveries WHERE {}
                      GROUP BY message_id
                      ORDER BY max(session_id = ?1) DESC, min(given_at), message_id LIMIT ?2",
                    unreported()
                ))?
                .query_map(params![session, SHOWN_MAX as i64], |r| {
                    r.get::<_, String>(0)
                })?
                .map(|id| id.map(MessageId::new))
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    /// What the core has to tell and ask about `repository`'s messages: `None` when no report is
    /// due, and the messages were read at the copy's feed number or no session is open.
    pub fn deliveries_due(
        &mut self,
        repository: &str,
        now: Millis,
    ) -> Result<Option<DeliveriesDue>> {
        self.read(now, |tx| {
            let copy: Option<(i64, i64)> = tx
                .prepare_cached(
                    "SELECT last_seq, messages_seq FROM team_copies WHERE repository_id = ?1",
                )?
                .query_row([repository], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((feed_seq, read_at)) = copy else {
                return Ok(None);
            };
            let given: Vec<(String, String)> = tx
                .prepare_cached(&format!(
                    "SELECT coalesce(d.for_session, d.session_id) AS reader, d.message_id
                       FROM message_deliveries d JOIN sessions s ON s.id = d.session_id
                      WHERE s.repository_id = ?1 AND d.state = 'given'
                      ORDER BY reader, d.given_at, d.message_id LIMIT {SHOWN_MAX}"
                ))?
                .query_map([repository], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            if given.is_empty() {
                // Only an open session hears anything.
                let hears = feed_seq != read_at
                    && tx.query_row(
                        &format!(
                            "SELECT EXISTS(SELECT 1 FROM sessions
                              WHERE repository_id = ?1 AND state IN ({}))",
                            open_states()
                        ),
                        [repository],
                        |r| r.get(0),
                    )?;
                if !hears {
                    return Ok(None);
                }
            }
            let mut shown: Vec<SessionShown> = Vec::new();
            for (session, message) in given {
                let message = MessageId::new(message);
                match shown.last_mut() {
                    Some(s) if s.session.as_str() == session => s.messages.push(message),
                    _ => shown.push(SessionShown {
                        session: api::SessionId::new(session),
                        messages: vec![message],
                    }),
                }
            }
            Ok(Some(DeliveriesDue { feed_seq, shown }))
        })
    }

    /// The team server answered `due`: its reports are dealt with, and with `listed`, what each
    /// open session of this machine hasn't been shown replaces what waits, unless a list the
    /// server made later was saved meanwhile. `listed`: `None` when the server has no such route;
    /// it is asked again once the feed moves.
    pub fn deliveries_answered(
        &mut self,
        repository: &str,
        due: &DeliveriesDue,
        listed: Option<(&[SessionMessages], Millis)>,
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| {
            for s in &due.shown {
                settle(tx, s.session.as_str(), &s.messages)?;
            }
            let (sessions, as_of) = listed.map_or((None, 0), |(s, at)| (Some(s), at.0));
            let newest = tx.execute(
                "UPDATE team_copies SET messages_seq = ?2, messages_as_of = max(messages_as_of, ?3)
                  WHERE repository_id = ?1 AND (?4 = 0 OR messages_as_of <= ?3)",
                params![repository, due.feed_seq, as_of, sessions.is_some()],
            )?;
            let Some(sessions) = sessions.filter(|_| newest == 1) else {
                return Ok(());
            };
            for s in sessions {
                let settled = due
                    .shown
                    .iter()
                    .find(|d| d.session == s.session)
                    .map_or(&[][..], |d| &d.messages);
                list(tx, s.session.as_str(), &s.messages, settled, now)?;
            }
            if let Some((board, seq)) = sent::copy(tx, repository)? {
                hand_on(tx, repository, &board, seq, false, now)?;
            }
            tx.execute(
                "DELETE FROM message_deliveries WHERE state = 'reported' AND given_at < ?1",
                [now.0.saturating_sub(KEEP.0)],
            )?;
            Ok(())
        })
    }
}

/// Forgets the messages of a repository's sessions: this machine left its team.
pub(crate) fn clear(tx: &Transaction<'_>, repository: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM message_deliveries
          WHERE session_id IN (SELECT id FROM sessions WHERE repository_id = ?1)",
        [repository],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::session::HookEvent;

    fn message(id: &str, body: &str) -> MessageView {
        let one: api::requests::One<MessageView> = serde_json::from_value(
            api::examples::all()
                .into_iter()
                .find(|e| e.name == "message.sent")
                .expect("an example")
                .json,
        )
        .unwrap();
        MessageView {
            id: MessageId::new(id),
            body: body.into(),
            to_item: None,
            to_session: Some(api::SessionId::new("s")),
            created_at: api::Time(T0.0),
            ..one.view
        }
    }

    fn session(s: &mut Store, conv: &str, seq: i64) -> String {
        let mut e = event(HookEvent::Start, seq);
        e.external_id = conv.into();
        s.apply_event(&e, T0).unwrap().session.unwrap().id
    }

    fn after(ms: i64) -> Millis {
        Millis(T0.0 + ms)
    }

    fn ids(names: &[&str]) -> Vec<MessageId> {
        names.iter().map(|n| MessageId::new(*n)).collect()
    }

    #[test]
    fn a_message_is_given_once_however_often_it_is_listed() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        let other = session(&mut s, "conv-2", 2);
        let listed = [message("m-1", "The tests moved.")];
        s.save_messages(&me, &listed, &[], T0).unwrap();
        assert_eq!(s.take_messages(&other, 10_000, T0).unwrap(), None);
        let taken = s.take_messages(&me, 10_000, T0).unwrap().unwrap();
        assert_eq!(taken.messages, ids(&["m-1"]));
        assert!(taken.text.contains("> The tests moved."));
        // A second hook at the same moment gets nothing, and it isn't reported yet.
        assert_eq!(s.take_messages(&me, 10_000, T0).unwrap(), None);
        assert!(s.reports_due(&me, T0).unwrap().is_empty());
        s.messages_printed(&me, &taken, T0).unwrap();
        assert_eq!(s.reports_due(&me, T0).unwrap(), ids(&["m-1"]));
        let kept: Option<String> = s
            .conn()
            .query_row("SELECT view FROM message_deliveries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, None, "its text is forgotten");
        // The report was lost: the server lists it again. It is never given again.
        s.save_messages(&me, &listed, &[], T0).unwrap();
        assert_eq!(s.take_messages(&me, 10_000, after(60_000)).unwrap(), None);
        assert_eq!(s.reports_due(&me, T0).unwrap(), ids(&["m-1"]));
        // The report was taken; a list made before it changes nothing for the agent, and the
        // report goes once more.
        s.save_messages(&me, &listed, &ids(&["m-1"]), T0).unwrap();
        assert!(s.reports_due(&me, T0).unwrap().is_empty());
        s.save_messages(&me, &listed, &[], T0).unwrap();
        assert_eq!(s.take_messages(&me, 10_000, after(60_000)).unwrap(), None);
        assert_eq!(s.reports_due(&me, T0).unwrap(), ids(&["m-1"]));
    }

    #[test]
    fn a_hook_that_died_before_it_printed_leaves_the_message_for_the_next() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        s.save_messages(&me, &[message("m-1", "Hi")], &[], T0)
            .unwrap();
        s.take_messages(&me, 10_000, T0).unwrap().unwrap();
        // The server still lists it while the hook runs: it stays that hook's.
        s.save_messages(&me, &[message("m-1", "Hi")], &[], after(1))
            .unwrap();
        assert_eq!(
            s.take_messages(&me, 10_000, after(GIVING_FOR.0 - 1))
                .unwrap(),
            None
        );
        let again = s
            .take_messages(&me, 10_000, after(GIVING_FOR.0))
            .unwrap()
            .unwrap();
        assert_eq!(again.messages, ids(&["m-1"]));
    }

    #[test]
    fn what_is_no_longer_listed_or_no_news_is_not_given() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        s.save_messages(
            &me,
            &[message("m-1", "Which port?"), message("m-2", "Hi")],
            &[],
            T0,
        )
        .unwrap();
        // m-1 was answered by someone else meanwhile.
        s.save_messages(&me, &[message("m-2", "Hi")], &[], T0)
            .unwrap();
        let taken = s.take_messages(&me, 10_000, T0).unwrap().unwrap();
        assert_eq!(taken.messages, ids(&["m-2"]));
        s.messages_printed(&me, &taken, T0).unwrap();
        // A notice to everyone, read a day later.
        let everyone = MessageView {
            to_session: None,
            ..message("m-3", "The build is red.")
        };
        s.save_messages(&me, &[everyone], &[], T0).unwrap();
        let late = after(rules::message::NEWS_FOR.0);
        assert_eq!(s.take_messages(&me, 10_000, late).unwrap(), None);
    }

    #[test]
    fn what_does_not_fit_waits_whole() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        let second = MessageView {
            created_at: api::Time(T0.0 + 1),
            ..message("m-0", &"y".repeat(500))
        };
        s.save_messages(&me, &[second, message("m-1", "First")], &[], T0)
            .unwrap();
        assert_eq!(s.take_messages(&me, 500, T0).unwrap(), None);
        let taken = s.take_messages(&me, 750, T0).unwrap().unwrap();
        assert_eq!(taken.messages, ids(&["m-0"]), "the newest first");
        assert!(taken.text.chars().count() <= 750);
        let rest = s.take_messages(&me, 10_000, T0).unwrap().unwrap();
        assert_eq!(rest.messages, ids(&["m-1"]));
    }

    /// `n` notices to everyone, a minute apart, the oldest first.
    fn notices(n: usize) -> Vec<MessageView> {
        let one = |i: usize| MessageView {
            to_session: None,
            from_session: None,
            created_at: api::Time(T0.0 + i as i64 * 60_000),
            ..message(&format!("m-{i:03}"), &format!("{i} {}", "y".repeat(900)))
        };
        (0..n).map(one).collect()
    }

    /// Takes and prints until nothing waits: the ids of each page.
    fn pages(s: &mut Store, session: &str, now: Millis) -> Vec<Vec<MessageId>> {
        let mut out = Vec::new();
        while let Some(taken) = s.take_messages(session, 10_000, now).unwrap() {
            s.messages_printed(session, &taken, now).unwrap();
            out.push(taken.messages);
        }
        out
    }

    #[test]
    fn a_new_message_never_waits_behind_a_long_backlog() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        let now = after(3_600_000);
        s.save_messages(&me, &notices(40), &[], now).unwrap();
        let first = s.take_messages(&me, 10_000, now).unwrap().unwrap();
        assert_eq!(first.messages[0].as_str(), "m-039");
        s.messages_printed(&me, &first, now).unwrap();
        // One more is sent while 30 old ones still wait.
        let given = first.messages.len();
        s.save_messages(&me, &notices(41), &first.messages, now)
            .unwrap();
        let next = s.take_messages(&me, 10_000, now).unwrap().unwrap();
        assert_eq!(next.messages[0].as_str(), "m-040");
        s.messages_printed(&me, &next, now).unwrap();
        // The old ones follow, each once.
        let mut all: Vec<MessageId> = pages(&mut s, &me, now).concat();
        all.extend(first.messages);
        all.extend(next.messages);
        assert_eq!(all.len(), 41, "{given} at first");
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), 41);
    }

    /// Closes `conv`'s session and opens the conversation again: a new session.
    fn open_again(s: &mut Store, conv: &str, seq: i64, now: Millis) -> String {
        let mut e = event(HookEvent::End, seq);
        e.external_id = conv.into();
        s.apply_event(&e, now).unwrap();
        session(s, conv, seq + 1)
    }

    #[test]
    fn a_conversation_that_opens_again_gets_only_what_it_was_not_given() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        let now = after(3_600_000);
        s.save_messages(&me, &notices(3), &[], now).unwrap();
        let given = s.take_messages(&me, 10_000, now).unwrap().unwrap();
        s.messages_printed(&me, &given, now).unwrap();
        // Two more come: a hook took one of them, and was stopped before it printed it.
        s.save_messages(&me, &notices(4), &given.messages, now)
            .unwrap();
        s.take_messages(&me, 10_000, now).unwrap().unwrap();

        let again = open_again(&mut s, "conv-1", 10, now);
        assert_ne!(again, me);
        s.save_messages(&again, &notices(5), &[], now).unwrap();
        let taken = s.take_messages(&again, 10_000, now).unwrap().unwrap();
        assert_eq!(taken.messages, ids(&["m-004", "m-003"]));
        // The team server hears that the new session has the others: it lists them no more.
        let mut due = s.reports_due(&again, now).unwrap();
        due.sort();
        assert_eq!(due, ids(&["m-000", "m-001", "m-002"]));
        s.messages_printed(&again, &taken, now).unwrap();

        // Another conversation gets everything, and a third opening of this one nothing.
        let other = session(&mut s, "conv-2", 20);
        s.save_messages(&other, &notices(5), &[], now).unwrap();
        assert_eq!(pages(&mut s, &other, now).concat().len(), 5);
        let third = open_again(&mut s, "conv-1", 30, now);
        s.save_messages(&third, &notices(5), &[], now).unwrap();
        assert_eq!(s.take_messages(&third, 10_000, now).unwrap(), None);
    }

    /// The team server says of a message that another session of the person was shown it.
    #[test]
    fn what_another_session_was_shown_is_given_all_the_same() {
        let mut s = store();
        let (me, other) = (session(&mut s, "conv-1", 1), session(&mut s, "conv-2", 2));
        let seen = MessageView {
            shown_at: Some(api::Time(T0.0 + 9_000)),
            word: MessageWord::Shown.into(),
            ..notices(1).remove(0)
        };
        for session in [&other, &me] {
            s.save_messages(session, std::slice::from_ref(&seen), &[], after(60_000))
                .unwrap();
            assert_eq!(
                pages(&mut s, session, after(60_000)).concat(),
                ids(&["m-000"])
            );
        }
    }

    #[test]
    fn a_conversation_never_gets_its_own_words_back() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        let other = session(&mut s, "conv-2", 2);
        let now = after(3_600_000);
        // Sent through the connector: the server doesn't say by which session. One was listed
        // before the hook saw who sent it.
        s.save_messages(&me, &notices(1), &[], now).unwrap();
        s.sent_through_connector(&me, &ids(&["m-000", "m-001"]), now)
            .unwrap();
        // And one that names it.
        let mut listed = notices(4);
        listed[2].from_session = Some(api::SessionId::new(&me));
        s.save_messages(&me, &listed, &[], now).unwrap();
        assert_eq!(pages(&mut s, &me, now).concat(), ids(&["m-003"]));
        assert_eq!(s.reports_due(&me, now).unwrap(), ids(&["m-003"]));
        // Everyone else gets them; this conversation doesn't after it opens again either.
        s.save_messages(&other, &listed, &[], now).unwrap();
        assert_eq!(pages(&mut s, &other, now).concat().len(), 4);
        let again = open_again(&mut s, "conv-1", 10, now);
        s.save_messages(&again, &listed, &[], now).unwrap();
        assert_eq!(s.take_messages(&again, 10_000, now).unwrap(), None);
        assert_eq!(s.reports_due(&again, now).unwrap(), ids(&["m-003"]));
        // The answer to its own question is no own word.
        let answered = MessageView {
            from_session: Some(api::SessionId::new(&again)),
            answer: Some("8080".into()),
            answered_at: Some(api::Time(T0.0)),
            ..message("m-004", "Which port?")
        };
        s.save_messages(&again, &[answered], &[], now).unwrap();
        assert_eq!(pages(&mut s, &again, now).concat(), ids(&["m-004"]));
        // An id that the hook was told in error hides only what the connector could have sent.
        let to_me = to(&again, FIRST);
        s.sent_through_connector(&again, &ids(&[FIRST]), now)
            .unwrap();
        s.save_messages(&again, &[to_me], &[], now).unwrap();
        assert_eq!(pages(&mut s, &again, now).concat(), ids(&[FIRST]));
    }

    /// The session's reports never arrived. The conversation's next one makes them, after its own,
    /// and nobody makes them again.
    #[test]
    fn the_next_session_makes_the_reports_that_never_arrived() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        let other = session(&mut s, "conv-2", 2);
        s.save_messages(&me, &notices(2), &[], T0).unwrap();
        assert_eq!(pages(&mut s, &me, T0).concat().len(), 2);
        let again = open_again(&mut s, "conv-1", 10, after(1));
        s.save_messages(&again, &[to(&again, FIRST)], &[], after(2))
            .unwrap();
        assert_eq!(pages(&mut s, &again, after(2)).concat(), ids(&[FIRST]));
        let due = s.reports_due(&again, after(3)).unwrap();
        assert_eq!(due, ids(&[FIRST, "m-000", "m-001"]));
        assert_eq!(s.reports_due(&other, after(3)).unwrap(), []);
        s.save_messages(&again, &[], &due, after(3)).unwrap();
        for session in [&me, &again] {
            assert_eq!(s.reports_due(session, after(4)).unwrap(), []);
        }
    }

    /// The team server lists the 50 oldest messages a session hasn't been shown. A conversation's
    /// own ones make room there for what others write.
    #[test]
    fn own_messages_do_not_fill_the_servers_list() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        let now = after(3_600_000);
        let mut all = notices(LISTED_MAX + 1);
        let new = all[LISTED_MAX].id.clone();
        let own: Vec<MessageId> = all[..LISTED_MAX].iter().map(|m| m.id.clone()).collect();
        // Half through the connector, half with the session's name on them.
        s.sent_through_connector(&me, &own[..25], now).unwrap();
        for m in &mut all[25..LISTED_MAX] {
            m.from_session = Some(api::SessionId::new(&me));
        }
        let again = open_again(&mut s, "conv-1", 10, now);
        let mut shown: Vec<MessageId> = Vec::new();
        let mut given = Vec::new();
        for _ in 0..3 {
            let unshown = all.iter().filter(|m| !shown.contains(&m.id));
            let listed: Vec<MessageView> = unshown.take(LISTED_MAX).cloned().collect();
            s.save_messages(&again, &listed, &shown, now).unwrap();
            given.extend(pages(&mut s, &again, now).concat());
            shown.extend(s.reports_due(&again, now).unwrap());
        }
        assert_eq!(given, [new]);
    }

    #[test]
    fn a_new_answer_does_not_wait_behind_old_notices() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        let now = after(3_600_000);
        let answered = MessageView {
            kind: rules::message::MessageKind::Question.into(),
            word: MessageWord::Answered.into(),
            from_session: Some(api::SessionId::new(&me)),
            to_session: None,
            created_at: api::Time(T0.0 - 3_600_000),
            answer: Some("8080".into()),
            answered_at: Some(api::Time(now.0 - 1_000)),
            ..message("q-1", "Which port?")
        };
        let listed: Vec<MessageView> = notices(40).into_iter().chain([answered]).collect();
        s.save_messages(&me, &listed, &[], now).unwrap();
        assert_eq!(pages(&mut s, &me, now)[0][0].as_str(), "q-1");
    }

    fn replaced(s: &Store, old: &str, new: &str) {
        s.conn()
            .execute(
                "INSERT INTO successors (session_id, repository_id, to_session, known_at)
                 SELECT ?1, repository_id, ?2, 0 FROM sessions WHERE id = ?1",
                [old, new],
            )
            .unwrap();
    }

    /// A copy of the board with these notices and questions on it.
    fn board((notices, questions): (Vec<MessageView>, Vec<MessageView>)) -> Board {
        let example = api::examples::all().into_iter().find(|e| e.name == "board");
        let board: Board = serde_json::from_value(example.expect("an example").json).unwrap();
        Board {
            notices,
            questions,
            sessions: vec![],
            ..board
        }
    }

    /// The next copy of the board, looked at for what waits.
    fn board_comes(
        s: &mut Store,
        old: &str,
        notices: Vec<MessageView>,
        questions: Vec<MessageView>,
        now: Millis,
    ) {
        let repository = s.session(old, now).unwrap().repository_id;
        let board = board((notices, questions));
        s.write(now, |tx| hand_on(tx, &repository, &board, 1, true, now))
            .unwrap();
    }

    /// The next copy of the board, kept as the core does.
    fn copy_comes(
        s: &mut Store,
        old: &str,
        messages: (Vec<MessageView>, Vec<MessageView>),
        seq: i64,
        now: Millis,
    ) {
        let repository = s.session(old, now).unwrap().repository_id;
        s.save_copy(&repository, &board(messages), seq, now, now)
            .unwrap();
    }

    const FIRST: &str = "11111111-1111-4111-8111-111111111111";

    fn to(session: &str, id: &str) -> MessageView {
        MessageView {
            to_session: Some(api::SessionId::new(session)),
            ..message(id, "For whoever goes on.")
        }
    }

    /// A hook takes what was handed on and is stopped, while the sender's machine passes the same
    /// message on.
    #[test]
    fn what_a_stopped_hook_took_is_given_although_it_was_also_passed_on() {
        let mut s = store();
        let old = session(&mut s, "conv-1", 1);
        let next = session(&mut s, "conv-2", 2);
        replaced(&s, &old, &next);
        let m = to(&old, FIRST);
        s.write(T0, |tx| give(tx, &m, &old, &next, T0)).unwrap();
        s.take_messages(&next, 10_000, T0).unwrap().unwrap();
        let passed_on = rules::message::passed_on_id(FIRST, &old, &next).unwrap();
        s.save_messages(&next, &[to(&next, &passed_on)], &[], after(5_000))
            .unwrap();
        let later = after(GIVING_FOR.0);
        board_comes(&mut s, &old, vec![m], vec![], later);
        assert_eq!(pages(&mut s, &next, later).concat().len(), 1);
    }

    /// The session that goes on with the work was asked the question itself, and somebody else answers
    /// it. The answer has the id of the question. It is given once, whatever became of the question:
    /// not yet while a hook is giving that one, or while it is to be reported. A hook that notes the
    /// question after the answer took its place, because the computer slept, notes nothing: nobody
    /// has the answer by then.
    #[test]
    fn an_answer_takes_the_place_of_its_question() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Question {
            Waits,
            Printed,
            HookStopped,
            NotedLate,
            Reported,
        }
        for case in [
            Question::Waits,
            Question::Printed,
            Question::HookStopped,
            Question::NotedLate,
            Question::Reported,
        ] {
            let mut s = store();
            let old = session(&mut s, "conv-1", 1);
            let next = session(&mut s, "conv-2", 2);
            let repository = s.session(&old, T0).unwrap().repository_id;
            s.apply_event(&event(HookEvent::End, 5), T0).unwrap();
            replaced(&s, &old, &next);
            let question = MessageView {
                kind: rules::message::MessageKind::Question.into(),
                word: MessageWord::Waiting.into(),
                from_session: Some(api::SessionId::new(&old)),
                ..to(&next, FIRST)
            };
            s.save_messages(&next, std::slice::from_ref(&question), &[], T0)
                .unwrap();
            let taken = match case {
                Question::Waits => None,
                _ => s.take_messages(&next, 10_000, T0).unwrap(),
            };
            let notes = |s: &mut Store, now| {
                let taken = taken.as_ref().expect("the hook took it");
                s.messages_printed(&next, taken, now).unwrap();
            };
            if case == Question::Reported {
                notes(&mut s, T0);
                s.save_messages(&next, &[], &ids(&[FIRST]), T0).unwrap();
            }
            let answer = MessageView {
                word: MessageWord::Answered.into(),
                answer: Some("Port 8080.".into()),
                answered_at: Some(api::Time(T0.0 + 1)),
                ..question.clone()
            };
            s.write(after(1), |tx| wait_for(tx, &old, &answer)).unwrap();
            copy_comes(&mut s, &old, (vec![], vec![]), 1, after(1));
            let mut now = after(1);
            if !matches!(case, Question::Waits | Question::Reported) {
                assert_eq!(s.take_messages(&next, 10_000, now).unwrap(), None);
            }
            if case == Question::Printed {
                notes(&mut s, now);
                copy_comes(&mut s, &old, (vec![], vec![]), 2, now);
                assert_eq!(s.take_messages(&next, 10_000, now).unwrap(), None);
                let due = s.deliveries_due(&repository, now).unwrap().unwrap();
                assert_eq!(due.shown[0].session.as_str(), next);
                s.deliveries_answered(&repository, &due, Some((&[], now)), now)
                    .unwrap();
            }
            if matches!(case, Question::HookStopped | Question::NotedLate) {
                now = after(GIVING_FOR.0);
                s.follow_sent(&repository, &[], now).unwrap();
            }
            if case == Question::NotedLate {
                notes(&mut s, now);
                let due = s.deliveries_due(&repository, now).unwrap();
                assert!(due.is_none_or(|due| due.shown.is_empty()), "nobody has it");
            }
            // A list of before the answer comes late.
            s.save_messages(&next, std::slice::from_ref(&question), &[], now)
                .unwrap();
            let given = s.take_messages(&next, 10_000, now).unwrap().expect("it");
            assert!(given.text.contains("Port 8080."), "{case:?}: {given:?}");
            s.messages_printed(&next, &given, now).unwrap();
            assert_eq!(s.take_messages(&next, 10_000, now).unwrap(), None);
            let due = s.deliveries_due(&repository, now).unwrap().unwrap();
            assert_eq!(due.shown[0].session.as_str(), old, "{case:?}");
            copy_comes(&mut s, &old, (vec![], vec![]), 3, now);
            assert_eq!(s.take_messages(&next, 10_000, now).unwrap(), None);
        }
    }

    /// The board says that a message was heard once a hook noted that it printed it.
    #[test]
    fn what_a_hook_is_giving_is_not_said_to_be_heard() {
        let mut s = store();
        let old = session(&mut s, "conv-1", 1);
        let next = session(&mut s, "conv-2", 2);
        let repository = s.session(&old, T0).unwrap().repository_id;
        replaced(&s, &old, &next);
        let m = to(&old, FIRST);
        s.write(T0, |tx| give(tx, &m, &old, &next, T0)).unwrap();
        let taken = s.take_messages(&next, 10_000, T0).unwrap().unwrap();
        let through = [old, next.clone()];
        let passing = |s: &mut Store| {
            let lines = Lines {
                repository: &repository,
                board: None,
            };
            s.read(T0, |tx| sent::passing(tx, &lines, &m, &through, T0))
                .unwrap()
        };
        assert_eq!(passing(&mut s), Passing::On);
        s.messages_printed(&next, &taken, T0).unwrap();
        assert_eq!(passing(&mut s), Passing::Heard);
    }

    /// An open question was passed on to a conversation that ended before it heard it, and from
    /// there to another one, which heard it. The first conversation is opened again and goes on
    /// with the work: its agent never got the question.
    #[test]
    fn what_another_agent_heard_was_not_given_to_this_conversation() {
        let mut s = store();
        let first = "00000000-0000-4000-8000-00000000abcd";
        let one = session(&mut s, "conv-1", 1);
        let two = session(&mut s, "conv-2", 2);
        let mut end = event(HookEvent::End, 5);
        end.external_id = "conv-1".into();
        s.apply_event(&end, T0).unwrap();
        replaced(&s, &one, &two);
        let on = |session: &str| {
            let id = rules::message::passed_on_id(FIRST, first, session).unwrap();
            to(session, &id)
        };
        s.save_messages(&two, &[on(&two)], &[], T0).unwrap();
        assert_eq!(pages(&mut s, &two, T0).concat().len(), 1);
        let question = MessageView {
            kind: rules::message::MessageKind::Question.into(),
            word: MessageWord::Waiting.into(),
            ..to(first, FIRST)
        };
        // At the very moment that the session ended.
        board_comes(&mut s, &one, vec![on(&one)], vec![question], T0);
        let again = session(&mut s, "conv-1", 20);
        // The machine that passes the question on asks the same.
        let key = message_key(FIRST, first);
        let heard = s.write(after(2), |tx| {
            sent::heard_by_conversation(tx, &again, &key, after(2))
        });
        assert_eq!(heard.unwrap(), Hearing::No);
        s.save_messages(&again, &[on(&again)], &[], after(2))
            .unwrap();
        assert_eq!(pages(&mut s, &again, after(2)).concat().len(), 1);
    }

    /// The same, when this machine learns that another agent heard it before it learns that the
    /// session is over, as after it was asleep.
    #[test]
    fn what_another_agent_heard_is_known_before_the_sessions_end() {
        let mut s = store();
        let first = "00000000-0000-4000-8000-00000000abcd";
        let one = session(&mut s, "conv-1", 1);
        let on = |session: &str| {
            let id = rules::message::passed_on_id(FIRST, first, session).unwrap();
            to(session, &id)
        };
        let id = on(&one).id;
        s.write(T0, |tx| heard_later(tx, &one, id.as_str(), T0, false, T0))
            .unwrap();
        assert_eq!(s.reports_due(&one, T0).unwrap(), [id]);
        let again = open_again(&mut s, "conv-1", 5, after(60_000));
        s.save_messages(&again, &[on(&again)], &[], after(60_000))
            .unwrap();
        assert_eq!(pages(&mut s, &again, after(60_000)).concat().len(), 1);
    }

    /// The same, when this machine is the one that passes the question on: it is sent once,
    /// although two sessions on the way have a row for it.
    #[test]
    fn a_question_another_agent_heard_is_passed_on_once() {
        let mut s = store();
        let first = "00000000-0000-4000-8000-00000000abcd";
        let one = session(&mut s, "conv-1", 1);
        let two = session(&mut s, "conv-2", 2);
        let repository = s.session(&one, T0).unwrap().repository_id;
        let on = |session: &str| {
            let id = rules::message::passed_on_id(FIRST, first, session).unwrap();
            to(session, &id)
        };
        let ends = |s: &mut Store, conversation: &str, seq: i64| {
            let mut end = event(HookEvent::End, seq);
            end.external_id = conversation.into();
            s.apply_event(&end, T0).unwrap();
        };
        let follows = |s: &mut Store, old: &str, new: &str| {
            let pair = (api::SessionId::new(old), api::SessionId::new(new));
            s.save_successors(&repository, &[pair], T0).unwrap();
        };
        ends(&mut s, "conv-1", 5);
        follows(&mut s, first, &two);
        follows(&mut s, &one, &two);
        s.save_messages(&two, &[on(&two)], &[], T0).unwrap();
        assert_eq!(pages(&mut s, &two, T0).concat().len(), 1);
        let question = MessageView {
            kind: rules::message::MessageKind::Question.into(),
            word: MessageWord::Waiting.into(),
            ..to(first, FIRST)
        };
        let asked = vec![question];
        copy_comes(&mut s, &one, (vec![on(&one)], asked.clone()), 1, after(1));
        ends(&mut s, "conv-2", 6);
        let again = session(&mut s, "conv-1", 20);
        follows(&mut s, &two, &again);
        for minute in 1..4 {
            let now = after(minute * 60_000);
            copy_comes(&mut s, &one, (vec![], asked.clone()), 1 + minute, now);
            s.follow_sent(&repository, &[], now).unwrap();
        }
        let queued: i64 = s
            .conn()
            .query_row(
                "SELECT count(*) FROM outbox WHERE body LIKE '%' || ?1 || '%'",
                [&again],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(queued, 1);
    }

    /// The team server lost the report of what a session was given, and says so when it is over. The
    /// report goes once more, and the conversation still has the message.
    #[test]
    fn a_report_that_goes_again_does_not_make_a_message_new() {
        let mut s = store();
        let me = session(&mut s, "conv-1", 1);
        let m = notices(1).remove(0);
        s.save_messages(&me, std::slice::from_ref(&m), &[], T0)
            .unwrap();
        assert_eq!(pages(&mut s, &me, T0).concat().len(), 1);
        s.save_messages(&me, &[], &ids(&["m-000"]), T0).unwrap();
        let again = open_again(&mut s, "conv-1", 10, T0);
        s.write(after(1), |tx| {
            heard_later(tx, &me, "m-000", T0, true, after(1))
        })
        .unwrap();
        assert_eq!(s.reports_due(&me, after(1)).unwrap(), ids(&["m-000"]));
        s.save_messages(&again, &[m], &[], after(2)).unwrap();
        assert_eq!(s.take_messages(&again, 10_000, after(2)).unwrap(), None);
    }

    /// Rows of a version that didn't look at the conversation: what it was given before, and its
    /// own words.
    #[test]
    fn what_an_older_version_let_wait_is_not_given_again() {
        for n in [LISTED_MAX - 1, LISTED_MAX] {
            let mut s = store();
            let me = session(&mut s, "conv-1", 1);
            let now = after(3_600_000);
            let listed = notices(n);
            s.save_messages(&me, &listed[..1], &[], now).unwrap();
            assert_eq!(pages(&mut s, &me, now).concat(), ids(&["m-000"]));
            s.sent_through_connector(&me, &ids(&["m-001"]), now)
                .unwrap();
            let again = open_again(&mut s, "conv-1", 10, now);
            for m in &listed[..2] {
                s.write(now, |tx| wait_for(tx, &again, m)).unwrap();
            }
            s.save_messages(&again, &listed, &[], now).unwrap();
            let given = pages(&mut s, &again, now).concat();
            assert_eq!(given.len(), n - 2, "{n}");
            assert!(!given.contains(&listed[0].id) && !given.contains(&listed[1].id));
        }
    }

    /// The conversation asked about the item it holds, and the server lists that question for its
    /// new session. The answer comes under the question's id.
    #[test]
    fn an_own_question_in_a_full_list_leaves_room_for_its_answer() {
        for n in [LISTED_MAX - 1, LISTED_MAX] {
            let mut s = store();
            let me = session(&mut s, "conv-1", 1);
            let now = after(3_600_000);
            let again = open_again(&mut s, "conv-1", 10, now);
            let mut listed = notices(n);
            listed[0] = MessageView {
                kind: rules::message::MessageKind::Question.into(),
                word: MessageWord::Waiting.into(),
                from_session: Some(api::SessionId::new(&me)),
                to_item: Some(api::ItemId::new("i-1")),
                ..listed[0].clone()
            };
            s.save_messages(&again, &listed, &[], now).unwrap();
            assert_eq!(pages(&mut s, &again, now).concat().len(), n - 1, "{n}");
            let answered = MessageView {
                word: MessageWord::Answered.into(),
                answer: Some("8080".into()),
                answered_at: Some(api::Time(now.0)),
                ..listed[0].clone()
            };
            s.write(now, |tx| wait_for(tx, &again, &answered)).unwrap();
            assert_eq!(pages(&mut s, &again, now).concat(), ids(&["m-000"]), "{n}");
        }
    }

    /// The next process finds the note that a hook made last, although the store wasn't closed.
    #[test]
    fn the_last_note_of_a_process_is_kept() {
        let dir = std::env::temp_dir().join(format!("rondun-last-note-{}", crate::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(crate::FILE_NAME);
        let mut s = Store::open(&file).unwrap();
        let me = session(&mut s, "conv-1", 1);
        s.save_messages(&me, &[message("m-1", "Hi")], &[], T0)
            .unwrap();
        let taken = s.take_messages(&me, 10_000, T0).unwrap().unwrap();
        s.messages_printed_last(&me, &taken, T0).unwrap();
        let mut next = Store::open(&file).unwrap();
        assert_eq!(next.reports_due(&me, T0).unwrap(), ids(&["m-1"]));
        drop(next);
        let _ = std::fs::remove_dir_all(dir);
    }
}
