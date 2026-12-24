//! Messages to sessions, on the side that sends them (`rules::message::SentState`), and who goes
//! on with the work of a session that is over (`rules::message::reach`).
//!
//! The team server keeps a message for the session it was sent to, also when that one is over by
//! then or is over before it hears it. So the machine that sent it follows it: every round of the
//! core asks `rules::message::fate` what becomes of it, passes it on to the session that goes on
//! with the work, or tells its sender that it didn't arrive. The other half is in
//! [`crate::deliveries`]: the machine of the new session gives it what waits for the old one. A
//! message and what passes it on have one key, so the two together give it once.

use crate::error::word;
use crate::{Result, Store, outbox};
use api::requests::{Board, MessagePut};
use api::{MessageId, SessionId, Word};
use rules::actions::Surface;
use rules::message::{
    Fate, Line, MessageKind, NotArrived, Reach, SentMove, SentState, fate, for_successor,
    passed_on, passed_on_id, passed_on_line, reach, send, sent_step,
};
use rules::session::{SessionState, SessionWord, handle};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};

/// How long a message is remembered after it was heard or given up.
const KEEP: Millis = Millis::days(30);

/// What this machine knows of a repository's sessions.
pub(crate) struct Lines<'a> {
    pub repository: &'a str,
    /// The copy of the team's board, for the sessions of other machines.
    pub board: Option<&'a Board>,
}

impl Lines<'_> {
    /// Who gets a message to `session`.
    pub fn reach(&self, tx: &Transaction<'_>, session: &str) -> Result<Reach<String>> {
        reach(&session.to_owned(), |s| self.line(tx, s))
    }

    /// Only sessions of this repository follow each other here: whoever may write to one may
    /// write to the other.
    fn line(&self, tx: &Transaction<'_>, session: &str) -> Result<Line<String>> {
        let read: Option<String> = tx
            .prepare_cached(
                "SELECT to_session FROM successors WHERE session_id = ?1 AND repository_id = ?2",
            )?
            .query_row(params![session, self.repository], |r| r.get(0))
            .optional()?;
        if let Some(next) = read {
            return Ok(Line::Replaced(next));
        }
        let here: Option<(String, Option<i64>)> = tx
            .prepare_cached(
                "SELECT state, ended_at FROM sessions WHERE id = ?1 AND repository_id = ?2",
            )?
            .query_row(params![session, self.repository], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let over = match here {
            Some((state, ended)) => match word::<SessionState>(&state)? {
                s if s.is_open() => return Ok(Line::Open),
                SessionState::TakenOver => Line::TakenOver,
                _ => Line::Over(Millis(ended.unwrap_or(0))),
            },
            None => {
                let on_board = self.board.and_then(|b| {
                    let found = b.sessions.iter().find(|s| s.id.as_str() == session)?;
                    Some((found.word.known()?, found.ended_at))
                });
                match on_board {
                    Some((SessionWord::TakenOver, _)) => Line::TakenOver,
                    Some((SessionWord::Ended, at)) => {
                        Line::Over(at.map_or(Millis::ZERO, Into::into))
                    }
                    _ => return Ok(Line::Open),
                }
            }
        };
        // Continued on this machine, or the same conversation opened again.
        let next: Option<String> = tx
            .prepare_cached(
                "SELECT t.to_session FROM takeovers t JOIN items i ON i.id = t.item_id
                  WHERE t.from_session = ?1 AND i.repository_id = ?2 AND t.to_session IS NOT NULL
                  ORDER BY t.accepted_at DESC, t.id LIMIT 1",
            )?
            .query_row(params![session, self.repository], |r| r.get(0))
            .optional()?;
        if let Some(next) = next {
            return Ok(Line::Replaced(next));
        }
        let again: Option<String> = tx
            .prepare_cached(
                "SELECT n.id FROM sessions s JOIN sessions n
                     ON n.repository_id = s.repository_id AND n.agent = s.agent
                    AND n.machine_id = s.machine_id AND n.external_id = s.external_id
                    AND n.generation > s.generation
                  WHERE s.id = ?1 ORDER BY n.generation LIMIT 1",
            )?
            .query_row([session], |r| r.get(0))
            .optional()?;
        Ok(again.map_or(over, Line::Replaced))
    }
}

/// The copy of the team's board, and the number of the last feed event it includes.
pub(crate) fn copy(tx: &Transaction<'_>, repository: &str) -> Result<Option<(Board, i64)>> {
    let row: Option<(String, i64)> = tx
        .query_row(
            "SELECT board, last_seq FROM team_copies WHERE repository_id = ?1",
            [repository],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(board, seq)| Ok((serde_json::from_str(&board)?, seq)))
        .transpose()
}

/// A message this machine sent to a session.
struct SentRow {
    /// Its id as its sender sent it.
    id: String,
    repository: String,
    kind: MessageKind,
    from_session: Option<String>,
    first_to: String,
    state: SentState,
    /// The message that is with the team server now: this one, or the notice that passes it on.
    under_id: String,
    to_session: String,
    body: String,
    /// When the team server took it, and the feed number of the board's copy by then.
    sent_at: Millis,
    taken_seq: i64,
}

/// The messages not done yet for which `filter` holds, the oldest first.
fn on_their_way(tx: &Transaction<'_>, filter: &str, value: &str) -> Result<Vec<SentRow>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT id, repository_id, kind, from_session, first_to, state, under_id, to_session,
                body, coalesce(sent_at, 0), coalesce(taken_seq, 0)
           FROM sent_messages WHERE body IS NOT NULL AND {filter} ORDER BY sent_at, id"
    ))?;
    let mut rows = stmt.query([value])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(SentRow {
            id: r.get(0)?,
            repository: r.get(1)?,
            kind: word(&r.get::<_, String>(2)?)?,
            from_session: r.get(3)?,
            first_to: r.get(4)?,
            state: word(&r.get::<_, String>(5)?)?,
            under_id: r.get(6)?,
            to_session: r.get(7)?,
            body: r.get(8)?,
            sent_at: Millis(r.get(9)?),
            taken_seq: r.get(10)?,
        });
    }
    Ok(out)
}

fn under_way(tx: &Transaction<'_>, repository: &str) -> Result<Vec<SentRow>> {
    on_their_way(tx, "repository_id = ?1 AND state = 'under_way'", repository)
}

impl SentRow {
    /// Moves it, guarded by the state and the message it was read with. Whether it moved.
    ///
    /// Under way, it keeps when that was, by this machine's clock, which says when a day has
    /// passed, and the feed number: only a copy of the board read later knows the message.
    fn moves(&self, tx: &Transaction<'_>, mv: SentMove) -> Result<bool> {
        let Some(to) = sent_step(self.state, mv) else {
            return Ok(false);
        };
        let n = tx.execute(
            "UPDATE sent_messages SET state = ?1,
                 sent_at = CASE WHEN ?1 = 'under_way' THEN (SELECT now FROM temp.clock) END,
                 taken_seq = CASE WHEN ?1 = 'under_way' THEN coalesce(
                   (SELECT last_seq FROM team_copies c
                     WHERE c.repository_id = sent_messages.repository_id), 0) END,
                 body = CASE WHEN ?1 IN ('queued', 'under_way') THEN body END,
                 done_at = CASE WHEN ?1 NOT IN ('queued', 'under_way')
                   THEN (SELECT now FROM temp.clock) END
              WHERE id = ?2 AND state = ?3 AND under_id = ?4",
            params![to.as_str(), self.id, self.state.as_str(), self.under_id],
        )?;
        Ok(n == 1)
    }

    /// Tells the session that sent it, or the one that goes on with its work.
    fn tell(&self, tx: &Transaction<'_>, lines: &Lines<'_>, line: &str) -> Result<()> {
        let Some(from) = &self.from_session else {
            return Ok(());
        };
        let (session, line) = match lines.reach(tx, from)? {
            Reach::Itself => (from.clone(), line.to_owned()),
            Reach::Successor(s) => (s, for_successor(&handle(from), line)),
            Reach::Unknown | Reach::Nobody(_) => return Ok(()),
        };
        crate::sessions::warn(tx, &session, &line)
    }

    fn give_up(&self, tx: &Transaction<'_>, lines: &Lines<'_>, why: NotArrived) -> Result<()> {
        if self.moves(tx, SentMove::GiveUp)? {
            self.tell(tx, lines, &self.not_arrived(why))?;
        }
        Ok(())
    }

    fn not_arrived(&self, why: NotArrived) -> String {
        why.line(
            self.kind,
            &handle(&self.first_to),
            &handle(&self.to_session),
            &self.body,
        )
    }

    /// Sends it again, to the session that goes on with the work. From nobody: its text says from
    /// whom it is, and the team server takes nothing from a session that is over by then.
    fn pass_on(
        &self,
        tx: &Transaction<'_>,
        lines: &Lines<'_>,
        to: &str,
        now: Millis,
    ) -> Result<()> {
        if !self.moves(tx, SentMove::PassOn)? {
            return Ok(());
        }
        let id = passed_on_id(&self.id, to).unwrap_or_else(crate::new_id);
        tx.execute(
            "UPDATE sent_messages SET under_id = ?1, to_session = ?2 WHERE id = ?3",
            params![id, to, self.id],
        )?;
        let from = self.from_session.as_deref().map(handle);
        let first = handle(&self.first_to);
        let put = MessagePut {
            kind: Word(MessageKind::Notice),
            to_item: None,
            to_session: Some(SessionId::new(to)),
            from_session: None,
            about_item: None,
            body: passed_on(self.kind, &self.id, from.as_deref(), &first, &self.body),
            due_at: None,
        };
        let put = serde_json::to_value(&put)?;
        let asked_by = Surface::Agent;
        outbox::enqueue_request(
            tx,
            &self.repository,
            "message",
            &[&id],
            &put,
            &id,
            asked_by,
            now,
        )?;
        let line = passed_on_line(self.kind, &first, &handle(to), &self.body);
        self.tell(tx, lines, &line)
    }
}

/// The team server answered the outbox row that sent the message `under_id`.
pub(crate) fn answered(tx: &Transaction<'_>, under_id: &str, accepted: bool) -> Result<()> {
    let mv = if accepted {
        SentMove::Accepted
    } else {
        SentMove::Refused
    };
    for row in on_their_way(tx, "under_id = ?1", under_id)? {
        // A message's own refusal is told as every other refused write (`outbox::settle`).
        if row.moves(tx, mv)? && !accepted && row.under_id != row.id {
            let copy = copy(tx, &row.repository)?;
            let lines = Lines {
                repository: &row.repository,
                board: copy.as_ref().map(|(b, _)| b),
            };
            row.tell(tx, &lines, &row.not_arrived(NotArrived::Refused))?;
        }
    }
    Ok(())
}

/// A message this machine queued for the team server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMessage {
    /// The outbox row's number.
    pub seq: i64,
    /// What its sender must know: it goes to another session than the one it named.
    pub instead: Option<String>,
}

impl Store {
    /// Queues a message of an agent or a person here, in one write with the decision who gets it:
    /// one to a session that was replaced goes to the session that goes on with its work, and
    /// one that nobody would hear is refused.
    pub fn send_message(
        &mut self,
        repository: &str,
        id: &str,
        mut put: MessagePut,
        surface: Surface,
        now: Millis,
    ) -> Result<QueuedMessage> {
        self.write(now, |tx| {
            let from = put.from_session.as_ref().map(|s| s.as_str().to_owned());
            if let Some(from) = &from {
                outbox::may_write(tx, from)?;
            }
            let first_to = put.to_session.as_ref().map(|s| s.as_str().to_owned());
            let first_body = put.body.clone();
            let mut instead = None;
            if let Some(to) = &first_to {
                let copy = copy(tx, repository)?;
                let lines = Lines {
                    repository,
                    board: copy.as_ref().map(|(b, _)| b),
                };
                let name = handle(to);
                match lines.reach(tx, to)? {
                    Reach::Itself => {}
                    Reach::Successor(s) if from.as_deref() == Some(s.as_str()) => {
                        return Err(Refusal::with_message(
                            Code::WrongState,
                            format!("Not sent: you go on with the work of {name} yourself."),
                        )
                        .into());
                    }
                    Reach::Successor(s) => {
                        put.body = for_successor(&name, &put.body);
                        send(put.kind.0, &put.body, put.due_at.map(Into::into))?;
                        let by = handle(&s);
                        instead = Some(passed_on_line(put.kind.0, &name, &by, &first_body));
                        put.to_session = Some(SessionId::new(s));
                    }
                    Reach::Unknown => return Err(NotArrived::Unknown.refusal(&name).into()),
                    Reach::Nobody(_) => return Err(NotArrived::Over.refusal(&name).into()),
                }
            }
            let body = serde_json::to_value(&put)?;
            let seq =
                outbox::enqueue_request(tx, repository, "message", &[id], &body, id, surface, now)?;
            if let (Some(first), Some(to)) = (&first_to, &put.to_session) {
                tx.execute(
                    "INSERT INTO sent_messages
                       (id, repository_id, kind, from_session, first_to, state, under_id,
                        to_session, body)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?1, ?7, ?8)
                     ON CONFLICT (id) DO NOTHING",
                    params![
                        id,
                        repository,
                        put.kind.0.as_str(),
                        from,
                        first,
                        SentState::Queued.as_str(),
                        to.as_str(),
                        first_body,
                    ],
                )?;
            }
            Ok(QueuedMessage { seq, instead })
        })
    }

    /// The notices this machine sent that are to be dealt with now, unless they were heard: the
    /// core asks the team server before [`Store::follow_sent`] decides.
    pub fn sent_to_read(&mut self, repository: &str, now: Millis) -> Result<Vec<MessageId>> {
        self.read(now, |tx| {
            let rows = under_way(tx, repository)?;
            if rows.is_empty() {
                return Ok(Vec::new());
            }
            let copy = copy(tx, repository)?;
            let lines = Lines {
                repository,
                board: copy.as_ref().map(|(b, _)| b),
            };
            let mut out = Vec::new();
            for row in rows.iter().filter(|r| r.kind == MessageKind::Notice) {
                let reach = lines.reach(tx, &row.to_session)?;
                if fate(row.kind, false, Some(reach), row.sent_at, now) != Fate::Waits {
                    out.push(MessageId::new(&row.under_id));
                }
            }
            Ok(out)
        })
    }

    /// Decides what becomes of the messages this machine sent to sessions of `repository`
    /// (`rules::message::fate`) and does it. `read`: the notices of [`Store::sent_to_read`], each
    /// with whether it was shown. One that wasn't read waits for the next round. Repeating it
    /// changes nothing. Whether something waits to be sent now.
    pub fn follow_sent(
        &mut self,
        repository: &str,
        read: &[(MessageId, bool)],
        now: Millis,
    ) -> Result<bool> {
        self.write(now, |tx| {
            let rows = under_way(tx, repository)?;
            let copy = if rows.is_empty() {
                None
            } else {
                copy(tx, repository)?
            };
            let lines = Lines {
                repository,
                board: copy.as_ref().map(|(b, _)| b),
            };
            let mut queued = false;
            for row in &rows {
                let known = match row.kind {
                    MessageKind::Notice => read
                        .iter()
                        .find(|(id, _)| id.as_str() == row.under_id)
                        .map(|(_, shown)| *shown),
                    // The board lists every open question.
                    MessageKind::Question => copy
                        .as_ref()
                        .filter(|(_, seq)| *seq > row.taken_seq)
                        .map(|(b, _)| b.questions.iter().all(|q| q.id.as_str() != row.id)),
                };
                let Some(settled) = known else { continue };
                let reach = lines.reach(tx, &row.to_session)?;
                match fate(row.kind, settled, Some(reach), row.sent_at, now) {
                    Fate::Waits => {}
                    Fate::Heard => {
                        row.moves(tx, SentMove::Heard)?;
                    }
                    // Who sent it goes on with the work now, and knows it.
                    Fate::PassOn(to) if row.from_session.as_ref() == Some(&to) => {
                        row.moves(tx, SentMove::Heard)?;
                    }
                    Fate::PassOn(to) => {
                        row.pass_on(tx, &lines, &to, now)?;
                        queued = true;
                    }
                    Fate::NotArrived(why) => row.give_up(tx, &lines, why)?,
                }
            }
            tx.execute(
                "DELETE FROM sent_messages WHERE done_at < ?1",
                [now.0.saturating_sub(KEEP.0)],
            )?;
            Ok(queued)
        })
    }

    /// Remembers which sessions took over the work of others: `(old, new)`, as the team server
    /// says. A session is taken over once, so what is known stays.
    pub fn save_successors(
        &mut self,
        repository: &str,
        pairs: &[(SessionId, SessionId)],
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| {
            for (old, new) in pairs.iter().filter(|(old, new)| old != new) {
                tx.execute(
                    "INSERT INTO successors (session_id, repository_id, to_session)
                     VALUES (?1, ?2, ?3) ON CONFLICT (session_id) DO NOTHING",
                    params![old.as_str(), repository, new.as_str()],
                )?;
            }
            Ok(())
        })
    }

    /// The session of `repository` that `text` names, by its handle or its id: one of this
    /// machine, or of another one on the team's board.
    pub fn addressee(&mut self, repository: &str, text: &str, now: Millis) -> Result<SessionId> {
        self.read(now, |tx| {
            let mut ids: Vec<String> = tx
                .prepare_cached("SELECT id FROM sessions WHERE repository_id = ?1")?
                .query_map([repository], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if let Some((board, _)) = copy(tx, repository)? {
                ids.extend(board.sessions.iter().map(|s| s.id.as_str().to_owned()));
                let holders = board.items.iter().filter_map(|i| i.holder.as_ref());
                ids.extend(holders.map(|h| h.session.as_str().to_owned()));
            }
            match rules::session::resolve_handle(text, ids.iter().map(String::as_str)) {
                rules::session::HandleMatch::None => Err(Refusal::with_message(
                    Code::NotFound,
                    format!("No session {} in this repository.", text.trim()),
                )
                .into()),
                found => Ok(SessionId::new(found.refusal(text)?)),
            }
        })
    }
}

/// Forgets what is known of the team's sessions: this machine left it.
pub(crate) fn clear(tx: &Transaction<'_>, repository: &str) -> Result<()> {
    for table in ["successors", "sent_messages"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE repository_id = ?1"),
            [repository],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::repository::HomeMove;
    use rules::session::HookEvent;

    const ELSEWHERE: &str = "0a0a0000-1234-4567-89ab-0123456789ab";
    const LATER: &str = "0b0b0000-1234-4567-89ab-0123456789ab";

    /// A repository of a team, with an open session here.
    fn team(s: &mut Store) -> (String, String) {
        let r = repo(s);
        s.move_home(&r.id, HomeMove::ConfirmJoin, Some(("t", "tr")), T0)
            .unwrap();
        let answered = HomeMove::JoinAnswered {
            pending_from_join: 0,
        };
        s.move_home(&r.id, answered, None, T0).unwrap();
        let me = s.apply_event(&event(HookEvent::Start, 1), T0).unwrap();
        (r.id, me.session.unwrap().id)
    }

    fn notice(from: &str, to: &str) -> MessagePut {
        MessagePut {
            kind: Word(MessageKind::Notice),
            to_item: None,
            to_session: Some(SessionId::new(to)),
            from_session: Some(SessionId::new(from)),
            about_item: None,
            body: "The tests moved.".into(),
            due_at: None,
        }
    }

    fn states(s: &Store) -> Vec<(String, String)> {
        s.conn()
            .prepare("SELECT id, state FROM sent_messages ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// Whoever may write to a session may write to the one that replaced it, because both are of
    /// one repository. What is known of another repository is never followed.
    #[test]
    fn only_sessions_of_the_repository_follow_each_other() {
        let mut s = store();
        let (r, me) = team(&mut s);
        let spec = crate::RepositorySpec {
            root_key: "path:/work/other".into(),
            name: "other".into(),
        };
        let other = s.ensure_repository(&spec, T0).unwrap().id;
        let pair = [(SessionId::new(ELSEWHERE), SessionId::new(LATER))];
        s.save_successors(&other, &pair, T0).unwrap();
        let sent = s
            .send_message(&r, "m-1", notice(&me, ELSEWHERE), Surface::Agent, T0)
            .unwrap();
        assert_eq!(sent.instead, None);
        let row = s.outbox_row(sent.seq, T0).unwrap();
        assert_eq!(row.body["body"]["to_session"], ELSEWHERE);
    }

    #[test]
    fn a_message_to_a_replaced_session_is_sent_to_the_new_one() {
        let mut s = store();
        let (r, me) = team(&mut s);
        let pair = [(SessionId::new(ELSEWHERE), SessionId::new(LATER))];
        s.save_successors(&r, &pair, T0).unwrap();
        // A session is replaced once: a later word changes nothing.
        let wrong = [(SessionId::new(ELSEWHERE), SessionId::new(&me))];
        s.save_successors(&r, &wrong, T0).unwrap();
        let sent = s
            .send_message(&r, "m-1", notice(&me, ELSEWHERE), Surface::Agent, T0)
            .unwrap();
        let row = s.outbox_row(sent.seq, T0).unwrap();
        assert_eq!(row.body["body"]["to_session"], LATER);
        let body = row.body["body"]["body"].as_str().unwrap();
        assert!(body.contains(&handle(ELSEWHERE)) && body.ends_with("The tests moved."));
        assert!(sent.instead.unwrap().contains(&handle(LATER)));
        // With its line for whom it is, the text is too long: refused, and nothing is queued.
        let before = s.pending(&r, 10, T0).unwrap().len();
        let long = MessagePut {
            body: "x".repeat(rules::message::BODY_MAX_BYTES),
            ..notice(&me, ELSEWHERE)
        };
        let err = s.send_message(&r, "m-2", long, Surface::Agent, T0);
        assert_eq!(err.unwrap_err().code(), Some(Code::BadInput));
        assert_eq!(s.pending(&r, 10, T0).unwrap().len(), before);
    }

    #[test]
    fn an_answer_moves_a_message_once_and_leaving_the_team_forgets_it() {
        use rules::repository::UploadState::{Accepted, Refused};
        let mut s = store();
        let (r, me) = team(&mut s);
        for (id, answer) in [("m-1", Accepted), ("m-2", Refused)] {
            let sent = s
                .send_message(&r, id, notice(&me, ELSEWHERE), Surface::Agent, T0)
                .unwrap();
            let why = (answer == Refused).then_some("{}");
            s.settle(sent.seq, answer, why, T0).unwrap();
            s.settle(sent.seq, answer, why, T0).unwrap();
        }
        let under_way = SentState::UnderWay.as_str().to_owned();
        let gone = SentState::NotArrived.as_str().to_owned();
        assert_eq!(
            states(&s),
            [("m-1".to_owned(), under_way), ("m-2".to_owned(), gone)]
        );
        // The same id again changes nothing.
        s.send_message(&r, "m-2", notice(&me, ELSEWHERE), Surface::Agent, T0)
            .unwrap();
        assert_eq!(states(&s)[1].1, "not_arrived");
        s.not_a_member(&r, T0).unwrap();
        assert!(states(&s).is_empty());
    }

    #[test]
    fn a_session_is_found_by_its_handle_here_and_on_the_teams_board() {
        let mut s = store();
        let (r, me) = team(&mut s);
        assert_eq!(s.addressee(&r, &handle(&me), T0).unwrap().as_str(), me);
        let unknown = s.addressee(&r, &handle(ELSEWHERE), T0).unwrap_err();
        assert_eq!(unknown.code(), Some(Code::NotFound));
        let example = api::examples::all().into_iter().find(|e| e.name == "board");
        let mut board: Board = serde_json::from_value(example.unwrap().json).unwrap();
        board.sessions[0].id = SessionId::new(ELSEWHERE);
        s.save_copy(&r, &board, 3, T0, T0).unwrap();
        let found = s.addressee(&r, &handle(ELSEWHERE), T0).unwrap();
        assert_eq!(found.as_str(), ELSEWHERE);
    }
}
