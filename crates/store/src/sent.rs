//! Messages that this machine follows until they are heard (`rules::message::SentState`), and who
//! goes on with the work of a session that is over (`rules::message::way`).
//!
//! The team server keeps a message for the session it was sent to, also when that one is over by
//! then or is over before it hears it. So a machine follows it: the one that sent it, and one that
//! finds it waiting for a session that is over ([`take_up`]), because a sender in the web app, the
//! connector or a rondun before 0.2.20 follows nothing. Every round of the core asks
//! `rules::message::fate` what becomes of it, passes it on to the session that goes on with the
//! work, or tells its sender that nobody heard it. When both sessions are of this machine, the
//! new one gets what waits for the old one without the team server ([`crate::deliveries`]).
//!
//! Who goes on with the work is known from three things, in this order: a takeover, the same
//! conversation opened again, and a link that the person made ([`crate::session_links`]). The
//! person can take a link back, so it is read each time and never kept as a successor. It leads only
//! from one session of this machine to another one of the same repository: nothing is sent to the
//! linked session by the team server, and what waits for the old one is given to it here.
//!
//! No machine knows all sessions on a message's way: that a conversation was closed and opened
//! again is known only to its own machine. So the message goes to the last session known, also when
//! that one is over, and that one's machine sees to it from there. When a later session heard it,
//! each machine on the way says to the team server that its own was shown it
//! ([`deliveries::heard_later`]), and so the news comes back to the sender the same way.
//!
//! However many machines see to a message, it is heard once: it has one id for each session it is
//! passed on to, whoever does it, and [`heard`] asks of every session on its way whether that one
//! heard it.
//!
//! What a sender is to be told waits in the message's row until a hook gives it to its session's
//! agent, or to the one that goes on with that one's work by then ([`take_lines`]). So a message of
//! a session is followed also when it is to an item or to everyone: until the team server has it,
//! and a question until its answer is on its way to whoever goes on with the work of the one who
//! asked. That nobody heard a message is no end: it is followed further, and its sender is told
//! when it is heard after all.

use crate::deliveries;
use crate::error::word;
use crate::{Result, Store, outbox, session_links, sessions};
use api::requests::{Board, MessagePut};
use api::views::MessageView;
use api::{MessageId, SessionId, Word};
use rules::actions::Surface;
use rules::message::{
    Fate, Followed, Hearing, Line, MessageKind, NEWS_FOR, NotArrived, Passing, Reach, SentMove,
    SentState, Way, answer_for_successor, answer_id, fate, for_successor, heard_after_all_line,
    heard_before, message_key, others_may_pass_on, passed_on, passed_on_id, passed_on_line, send,
    sent_step, unlisted_is_closed, waits_line, way,
};
use rules::session::{SessionState, SessionWord, handle};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::HashSet;

/// How long a message is remembered after it was heard, refused or given up, and how long what its
/// sender is to be told waits for that one's conversation to be opened again.
const KEEP: Millis = Millis::days(30);

/// The most characters of lines about messages that one hook event gives. The others wait for the
/// next one.
const LINES_MAX_CHARS: usize = 4_000;

/// The messages the team server was asked about ([`Store::sent_to_read`]), each as it is now, or
/// `None` when the server has none with that id.
pub type ReadMessages = [(MessageId, Option<MessageView>)];

/// The states for which `is` holds, as SQL text.
pub(crate) fn states(is: fn(SentState) -> bool) -> String {
    let states = SentState::ALL.iter().filter(|s| is(**s));
    let quoted: Vec<String> = states.map(|s| format!("'{}'", s.as_str())).collect();
    quoted.join(",")
}

/// What this machine knows of a repository's sessions.
pub(crate) struct Lines<'a> {
    pub repository: &'a str,
    /// The copy of the team's board, for the sessions of other machines.
    pub board: Option<&'a Board>,
}

impl Lines<'_> {
    /// The way of a message to `session`: through whom, and who gets it now.
    ///
    /// What waits for a session is given by a link only here, and within one repository. So a way
    /// with a link counts while each session on it is of this machine and this repository, and its
    /// end is known; otherwise the way is what it is without the links.
    pub fn way(&self, tx: &Transaction<'_>, session: &str) -> Result<Way<String>> {
        let session = session.to_owned();
        let mut linked = false;
        let found = way(&session, |s| {
            let line = self.line(tx, s, true)?;
            linked |= matches!(line, Line::Linked(_));
            Ok::<_, crate::StoreError>(line)
        })?;
        if linked {
            let mut leaves = found.reach == Reach::Unknown;
            for s in &found.through {
                leaves = leaves || !self.here(tx, s)?;
            }
            if leaves {
                return way(&session, |s| self.line(tx, s, false));
            }
        }
        Ok(found)
    }

    /// Whether what waits for session `to` is given to `session`, of this machine, by what is
    /// known now.
    pub fn leads_to(&self, tx: &Transaction<'_>, to: &str, session: &str) -> Result<bool> {
        Ok(self.way(tx, to)?.reach.goes_on().map(String::as_str) == Some(session))
    }

    /// Whether `session` is one of this machine, over or not.
    pub fn here(&self, tx: &Transaction<'_>, session: &str) -> Result<bool> {
        Ok(tx
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1 AND repository_id = ?2)",
            )?
            .query_row(params![session, self.repository], |r| r.get(0))?)
    }

    /// Whether `session` is over on another machine, which alone knows whether its conversation was
    /// opened again.
    fn over_elsewhere(&self, tx: &Transaction<'_>, session: &str) -> Result<bool> {
        Ok(matches!(
            self.way(tx, session)?.reach,
            Reach::OverElsewhere(_)
        ))
    }

    /// Whether this machine may pass a notice on that went `through` these sessions
    /// ([`others_may_pass_on`]), all but the last of which were replaced.
    fn may_pass_on(&self, tx: &Transaction<'_>, through: &[String], now: Millis) -> Result<bool> {
        for session in through {
            if self.here(tx, session)? {
                continue;
            }
            let known_since: Option<i64> = tx
                .prepare_cached(
                    "SELECT coalesce(
                       (SELECT known_at FROM successors WHERE session_id = ?1),
                       (SELECT max(accepted_at) FROM takeovers WHERE from_session = ?1))",
                )?
                .query_row([session], |r| r.get(0))?;
            if known_since.is_some_and(|since| !others_may_pass_on(Millis(since), now)) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Only sessions of this repository follow each other here: whoever may write to one may
    /// write to the other. `links`: whether the links the person made count.
    fn line(&self, tx: &Transaction<'_>, session: &str, links: bool) -> Result<Line<String>> {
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
        let is_here = here.is_some();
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
                        Line::OverElsewhere(at.map_or(Millis::ZERO, Into::into))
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
            .prepare_cached(&format!(
                "SELECT n.id FROM sessions s JOIN sessions n ON {} AND n.generation > s.generation
                  WHERE s.id = ?1 ORDER BY n.generation LIMIT 1",
                session_links::same("n", "s")
            ))?
            .query_row([session], |r| r.get(0))
            .optional()?;
        if let Some(again) = again {
            return Ok(Line::Replaced(again));
        }
        // The person said where the work went on. Nobody took it over, and it is over: a session
        // that is paused, at its limit or quiet comes back, and hears what is for it.
        if links
            && is_here
            && matches!(over, Line::Over(_))
            && let Some(to) = session_links::went_on_here(tx, &sessions::get(tx, session)?)?
        {
            return Ok(Line::Linked(to));
        }
        Ok(over)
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

/// Whether a session on a message's way heard it.
pub(crate) enum Heard {
    /// This one did, the first of them.
    By(String),
    No,
    /// Not known yet.
    Unknown {
        /// A hook of this machine is giving it to one of them now ([`Hearing::Now`]).
        giving: bool,
        /// The team server has these messages, and says of each whether it was shown.
        ask: Vec<String>,
    },
}

/// Whether one of the sessions `through` which a notice went heard it: `id`, which was sent to
/// `first_to`, or a notice that passed it on. The one definition, for who gives a message to a
/// later one of them and for who passes it on.
///
/// Of a session of this machine only its own hooks know. Of another one the team server says it
/// (`read`). The board's copy, which has the notices to the sessions of this machine's person, is
/// believed only when it says that one was shown: it may be some seconds old.
pub(crate) fn heard(
    tx: &Transaction<'_>,
    lines: &Lines<'_>,
    (id, first_to): (&str, &str),
    through: &[String],
    read: &ReadMessages,
    now: Millis,
) -> Result<Heard> {
    let key = message_key(id, first_to);
    let (mut giving, mut ask) = (false, Vec::new());
    for session in through {
        if lines.here(tx, session)? {
            match deliveries::heard_for(tx, session, &key, now)? {
                Hearing::Yes => return Ok(Heard::By(session.clone())),
                Hearing::Now => giving = true,
                Hearing::No => {}
            }
            continue;
        }
        let Some(under) = under(id, first_to, session) else {
            continue;
        };
        let was_shown = |m: &MessageView| m.id.as_str() == under && m.shown_at.is_some();
        let known = match lines.board {
            Some(b) if b.notices.iter().any(was_shown) => Some(true),
            _ => read
                .iter()
                .find(|(id, _)| id.as_str() == under)
                .map(|(_, m)| m.as_ref().is_some_and(was_shown)),
        };
        match known {
            Some(true) => return Ok(Heard::By(session.clone())),
            Some(false) => {}
            None => ask.push(under),
        }
    }
    Ok(if !giving && ask.is_empty() {
        Heard::No
    } else {
        Heard::Unknown { giving, ask }
    })
}

impl Heard {
    /// The same, by what is known on this machine.
    pub(crate) fn hearing(&self) -> Hearing {
        match self {
            Heard::By(_) => Hearing::Yes,
            Heard::Unknown { giving: true, .. } => Hearing::Now,
            Heard::Unknown { .. } | Heard::No => Hearing::No,
        }
    }
}

/// Whether another session of `next`'s own conversation heard the message with `key`
/// ([`heard_before`]). Only that one's machine knows that.
pub(crate) fn heard_by_conversation(
    tx: &Transaction<'_>,
    next: &str,
    key: &str,
    now: Millis,
) -> Result<Hearing> {
    // A link leads to the newest session of a conversation, so the ones before aren't on the way.
    let given = deliveries::given_before(tx, next, now)?;
    Ok(given.get(key).copied().unwrap_or_default())
}

/// The id under which the team server has message `id`, sent to `first_to`, for `session`.
fn under(id: &str, first_to: &str, session: &str) -> Option<String> {
    if session == first_to {
        return Some(id.to_owned());
    }
    passed_on_id(id, first_to, session)
}

/// What a conversation sent itself, in any of its sessions: its agent has these words. The team
/// server lists a message for every session but the one that sent it. So it lists them for the
/// conversation's next session, and for every session when they were sent through the connector,
/// which names none ([`Store::sent_through_connector`]). And when the conversation goes on with the
/// work of the one it wrote to, another machine may pass its own words on to it, from nobody.
pub(crate) struct Own {
    sessions: HashSet<String>,
    /// [`message_key`] of what this machine sent for them.
    keys: HashSet<String>,
}

impl Own {
    pub(crate) fn of(tx: &Transaction<'_>, session: &str) -> Result<Own> {
        let same = session_links::same("s", "n");
        let read = |sql: &str| -> Result<HashSet<String>> {
            Ok(tx
                .prepare_cached(sql)?
                .query_map([session], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let mut sessions = read(&format!(
            "SELECT s.id FROM sessions n JOIN sessions s ON {same} WHERE n.id = ?1"
        ))?;
        // Of one of another machine only that is known.
        sessions.insert(session.to_owned());
        Ok(Own {
            sessions,
            keys: read(&format!(
                "SELECT m.key FROM sessions n JOIN sessions s ON {same}
                   JOIN sent_messages m ON m.from_session = s.id
                  WHERE n.id = ?1 AND m.why = '{}'",
                Followed::Sent
            ))?,
        })
    }

    /// Whether `m` is one of them. The answer to an own question isn't. One that names no session
    /// is a notice that the connector sent for this conversation, or one that passes its words on.
    pub(crate) fn has(&self, m: &MessageView) -> bool {
        let to = m.to_session.as_ref().map_or("", SessionId::as_str);
        let from = m.from_session.as_ref().map(SessionId::as_str);
        m.answer.is_none()
            && (from.is_some() || m.is_notice())
            && self.sent(from, &message_key(m.id.as_str(), to))
    }

    /// Whether the message with `key`, which names its sender as `from`, is one of them.
    fn sent(&self, from: Option<&str>, key: &str) -> bool {
        match from {
            Some(session) => self.sessions.contains(session),
            None => self.keys.contains(key),
        }
    }
}

/// Where the message with `key` is, when this machine follows it.
pub(crate) fn followed(tx: &Transaction<'_>, key: &str) -> Result<Option<SentState>> {
    let state: Option<String> = tx
        .prepare_cached(
            "SELECT state FROM sent_messages WHERE key = ?1 ORDER BY state = 'heard' DESC LIMIT 1",
        )?
        .query_row([key], |r| r.get(0))
        .optional()?;
    state.map(|s| word(&s)).transpose()
}

/// What passes `m`, a message to session `to`, on to the later sessions on its way (`through`), by
/// what is known here.
pub(crate) fn passing(
    tx: &Transaction<'_>,
    lines: &Lines<'_>,
    m: &MessageView,
    through: &[String],
    now: Millis,
) -> Result<Passing> {
    let Some((to, later)) = through.split_first() else {
        return Ok(Passing::Nobody);
    };
    let key = message_key(m.id.as_str(), to);
    let mut on = false;
    for session in later {
        for (_, state) in deliveries::same_message(tx, session, &key, now)? {
            if state.heard() == Hearing::Yes {
                return Ok(Passing::Heard);
            }
            on = true;
        }
        let under = under(m.id.as_str(), to, session);
        let there = lines.board.and_then(|b| {
            let mut notices = b.notices.iter();
            notices.find(|n| Some(n.id.as_str()) == under.as_deref())
        });
        if let Some(there) = there {
            if there.shown_at.is_some() {
                return Ok(Passing::Heard);
            }
            on = true;
        }
    }
    let row: Option<(String, bool)> = tx
        .prepare_cached(
            "SELECT state, under_id <> id FROM sent_messages WHERE key = ?1
              ORDER BY state = 'heard' DESC, since IS ?2 DESC, row LIMIT 1",
        )?
        .query_row([&key, to], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match row {
        Some((state, passed_on)) => match word::<SentState>(&state)? {
            SentState::Heard if passed_on => Passing::Heard,
            SentState::NotArrived | SentState::Told | SentState::Refused => Passing::GivenUp,
            SentState::Heard | SentState::Queued | SentState::UnderWay => Passing::On,
        },
        None if on => Passing::On,
        None => Passing::Nobody,
    })
}

/// The sessions a message is for.
struct Sessions {
    /// The one its sender named.
    named: String,
    /// The one it was sent to under its own id: another one when the named one was replaced
    /// already.
    first: String,
    /// The one this machine follows it from.
    since: String,
    /// The one it is with now, under the id the team server has it.
    now: String,
}

/// A message that this machine follows.
struct SentRow {
    row: i64,
    /// Its id as its sender sent it.
    id: String,
    repository: String,
    why: Followed,
    kind: MessageKind,
    from_session: Option<String>,
    /// Who sent it, as the notice that passes it on says it.
    from_whom: Option<String>,
    /// `None`: it is to an item or to everyone, and waits for whoever is there.
    to: Option<Sessions>,
    state: SentState,
    /// The message that is with the team server now: this one, or the notice that passes it on.
    under_id: String,
    body: String,
    /// When the team server took it, and the feed number of the board's copy by then.
    sent_at: Millis,
    taken_seq: i64,
}

/// The messages not done yet for which `filter` holds, the oldest first.
fn on_their_way(tx: &Transaction<'_>, filter: &str, value: &str) -> Result<Vec<SentRow>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT id, repository_id, why, kind, from_session, from_whom, named, first_to, state,
                under_id, to_session, body, coalesce(sent_at, 0), coalesce(taken_seq, 0), since,
                row
           FROM sent_messages WHERE body IS NOT NULL AND {filter} ORDER BY sent_at, id, row"
    ))?;
    let mut rows = stmt.query([value])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let to: [Option<String>; 4] = [r.get(6)?, r.get(7)?, r.get(14)?, r.get(10)?];
        let to = match to {
            [Some(named), Some(first), Some(since), Some(now)] => Some(Sessions {
                named,
                first,
                since,
                now,
            }),
            _ => None,
        };
        out.push(SentRow {
            row: r.get(15)?,
            id: r.get(0)?,
            repository: r.get(1)?,
            why: word(&r.get::<_, String>(2)?)?,
            kind: word(&r.get::<_, String>(3)?)?,
            from_session: r.get(4)?,
            from_whom: r.get(5)?,
            to,
            state: word(&r.get::<_, String>(8)?)?,
            under_id: r.get(9)?,
            body: r.get(11)?,
            sent_at: Millis(r.get(12)?),
            taken_seq: r.get(13)?,
        });
    }
    Ok(out)
}

/// Those the team server has and nobody is known to have heard (`SentState::is_followed`).
fn followed_ones(tx: &Transaction<'_>, repository: &str) -> Result<Vec<SentRow>> {
    let followed = states(SentState::is_followed);
    let filter = format!("repository_id = ?1 AND state IN ({followed})");
    on_their_way(tx, &filter, repository)
}

/// What is to be done now about a message this machine follows.
enum Next {
    /// Nothing: it waits for whom it is with, for the hook that is giving it, or for a newer copy of
    /// the board.
    Waits,
    /// The team server is asked about these messages first.
    Ask(Vec<String>),
    /// A notice that this one of the sessions on its way heard.
    Heard(String),
    /// Nothing more to do: a question that is closed, or a notice to nobody in particular.
    Done,
    /// The question of a session of this machine was answered.
    Answered(Box<MessageView>),
    PassOn(String),
    /// Its sender goes on with the work itself, so there is nothing to tell it. `gives_up`: a notice
    /// that nobody heard for a day.
    WithItsSender {
        gives_up: bool,
    },
    /// Nobody heard it. `None`: its sender went on with the work, and knows it.
    GiveUp(Option<NotArrived>),
}

/// What a move does with the line its sender is still to be told.
#[derive(Clone, Copy)]
enum Says<'a> {
    /// It stays as it is.
    Same,
    /// It isn't so any more.
    Nothing,
    This(&'a str),
}

impl SentRow {
    /// The session of this machine that is told what becomes of it, or whoever goes on with that
    /// one's work.
    fn asker(&self) -> Option<&str> {
        match self.why {
            Followed::Sent => self.from_session.as_deref(),
            Followed::Found => None,
        }
    }

    /// The one decision, for what is read from the team server and for what is done.
    fn next(
        &self,
        tx: &Transaction<'_>,
        lines: &Lines<'_>,
        copy_seq: i64,
        read: &ReadMessages,
        now: Millis,
    ) -> Result<Next> {
        if self.kind == MessageKind::Question
            && let Some(next) = self.closed(tx, lines, copy_seq, read)?
        {
            return Ok(next);
        }
        let Some(to) = &self.to else {
            // The team server gives it to whoever is there: only a question is still followed, for
            // its answer.
            return Ok(match self.kind {
                MessageKind::Notice => Next::Done,
                MessageKind::Question => Next::Waits,
            });
        };
        let through = self.through(tx, lines)?;
        let mut ask = Vec::new();
        if self.kind == MessageKind::Notice {
            match heard(tx, lines, (&self.id, &to.first), &through, read, now)? {
                Heard::By(session) => return Ok(Next::Heard(session)),
                Heard::Unknown { giving: true, .. } => return Ok(Next::Waits),
                Heard::Unknown { ask: ids, .. } => ask = ids,
                Heard::No => {}
            }
        }
        let reach = lines.way(tx, &to.now)?.reach;
        // Who sent it goes on with the work now, and knows it. Nobody else heard it: the work may go
        // on once more, or the session it was sent to come back. And a question has no answer yet.
        if let Some(next) = reach.goes_on()
            && self.is_from(tx, next)?
        {
            let gives_up = self.kind == MessageKind::Notice
                && now.0.saturating_sub(self.sent_at.0) >= NEWS_FOR.0;
            return Ok(Next::WithItsSender { gives_up });
        }
        let fate = fate(self.kind, false, Some(reach), self.sent_at, now);
        if let (MessageKind::Question, Fate::PassOn(next)) = (self.kind, &fate) {
            let key = message_key(&self.id, &to.first);
            let by_conversation = heard_by_conversation(tx, next, &key, now)?;
            if heard_before(self.kind, Hearing::No, by_conversation) != Hearing::No {
                return Ok(Next::Waits);
            }
        }
        Ok(match fate {
            Fate::Heard => Next::Done,
            // Of one to a linked session: a hook of this machine gives it there ([`deliveries`]).
            Fate::Waits | Fate::HandOn(_) => Next::Waits,
            // Its sender knows that already, or will be told.
            Fate::NotArrived(_) if self.state.given_up() => Next::Waits,
            Fate::PassOn(_)
                if self.kind == MessageKind::Notice && !lines.may_pass_on(tx, &through, now)? =>
            {
                Next::Waits
            }
            Fate::PassOn(_) | Fate::NotArrived(_) if !ask.is_empty() => Next::Ask(ask),
            Fate::PassOn(next) => Next::PassOn(next),
            Fate::NotArrived(why) => {
                // Who would be told is who would have heard it.
                let mut its_sender_went_on = false;
                for later in through.iter().skip(1) {
                    its_sender_went_on = its_sender_went_on || self.is_from(tx, later)?;
                }
                Next::GiveUp((!its_sender_went_on).then_some(why))
            }
        })
    }

    /// Whether the conversation of `session` sent it.
    fn is_from(&self, tx: &Transaction<'_>, session: &str) -> Result<bool> {
        let first = self.to.as_ref().map_or("", |to| &to.first);
        let key = message_key(&self.id, first);
        Ok(Own::of(tx, session)?.sent(self.from_session.as_deref(), &key))
    }

    /// The sessions on its way, by what is known here: from the one it was sent to, from the one
    /// this machine follows it from, and from the one it is with now.
    fn through(&self, tx: &Transaction<'_>, lines: &Lines<'_>) -> Result<Vec<String>> {
        let Some(to) = &self.to else {
            return Ok(Vec::new());
        };
        let mut through = lines.way(tx, &to.first)?.through;
        for from in [&to.since, &to.now] {
            for s in lines.way(tx, from)?.through {
                if !through.contains(&s) {
                    through.push(s);
                }
            }
        }
        Ok(through)
    }

    /// Session `by` heard it. Its sender is told when it was told before that nobody did, and the
    /// team server that it counts as shown to the sessions of this machine before that one.
    fn is_heard(
        &self,
        tx: &Transaction<'_>,
        lines: &Lines<'_>,
        by: &str,
        now: Millis,
    ) -> Result<()> {
        let Some(to) = &self.to else {
            return Ok(());
        };
        let after_all = heard_after_all_line(&handle(&to.named), &self.body);
        let says = match self.state {
            SentState::Told => Says::This(&after_all),
            SentState::NotArrived => Says::Nothing,
            _ => Says::Same,
        };
        if !self.moves(tx, SentMove::Heard, says)? {
            return Ok(());
        }
        let through = self.through(tx, lines)?;
        for session in through.into_iter().take_while(|s| s != by) {
            if lines.here(tx, &session)?
                && let Some(under) = under(&self.id, &to.first, &session)
            {
                deliveries::heard_later(tx, &session, &under, self.sent_at, false, now)?;
            }
        }
        Ok(())
    }

    /// Nothing more is to be done with it, and what its sender wasn't told yet isn't so any more.
    fn is_done(&self, tx: &Transaction<'_>) -> Result<()> {
        let says = match self.state {
            SentState::NotArrived => Says::Nothing,
            _ => Says::Same,
        };
        self.moves(tx, SentMove::Heard, says)?;
        Ok(())
    }

    /// Its sender goes on with the work itself, and isn't told what it wasn't told yet.
    fn is_with_its_sender(&self, tx: &Transaction<'_>, gives_up: bool) -> Result<()> {
        let mv = match self.state {
            SentState::NotArrived if self.asker().is_some() => SentMove::Told,
            SentState::UnderWay if gives_up => SentMove::GiveUp,
            _ => return Ok(()),
        };
        self.moves(tx, mv, Says::Nothing)?;
        Ok(())
    }

    /// Of a question: what is to be done when it is closed, or not known to be open. `None`: it is
    /// open.
    ///
    /// A question is read from the team server only once it is known to be closed: the way it is
    /// read would take an open one back.
    fn closed(
        &self,
        tx: &Transaction<'_>,
        lines: &Lines<'_>,
        copy_seq: i64,
        read: &ReadMessages,
    ) -> Result<Option<Next>> {
        // The server listed the answer for the one who asked.
        if let Some(asker) = self.asker()
            && deliveries::has_answer(tx, asker, &self.id)?
        {
            return Ok(Some(Next::Done));
        }
        let Some(board) = lines.board.filter(|_| copy_seq > self.taken_seq) else {
            return Ok(Some(Next::Waits));
        };
        if !is_closed(board, &self.id) {
            return Ok(None);
        }
        if self.asker().is_none() {
            return Ok(Some(Next::Done));
        }
        let read = read.iter().find(|(id, _)| id.as_str() == self.id);
        Ok(Some(match read {
            None => Next::Ask(vec![self.id.clone()]),
            Some((_, Some(m))) if m.answer.is_some() => Next::Answered(Box::new(m.clone())),
            Some(_) => Next::Done,
        }))
    }

    /// Moves it, guarded by the state and the message it was read with. Whether it moved. `says`:
    /// what becomes of the line its sender wasn't given yet. One that didn't arrive, with nothing to
    /// tell its sender, is one that the sender knows of.
    ///
    /// While it is followed, it keeps since when, by this machine's clock, which says when a day
    /// has passed, and the feed number by then: only a copy of the board read later knows it.
    fn moves(&self, tx: &Transaction<'_>, mv: SentMove, says: Says<'_>) -> Result<bool> {
        let Some(mut to) = sent_step(self.state, mv) else {
            return Ok(false);
        };
        let (new_line, line) = match says {
            _ if self.asker().is_none() => (true, None),
            Says::Same => (false, None),
            Says::Nothing => (true, None),
            Says::This(line) => (true, Some(line)),
        };
        if new_line && line.is_none() && self.asker().is_some() {
            to = sent_step(to, SentMove::Told).unwrap_or(to);
        }
        let n = tx.execute(
            "UPDATE sent_messages SET state = ?1,
                 sent_at = CASE WHEN ?7 THEN coalesce(sent_at, (SELECT now FROM temp.clock)) END,
                 taken_seq = CASE WHEN ?7 THEN coalesce(taken_seq,
                   (SELECT last_seq FROM team_copies c
                     WHERE c.repository_id = sent_messages.repository_id), 0) END,
                 done_at = CASE WHEN ?8 THEN (SELECT now FROM temp.clock) END,
                 body = CASE WHEN NOT ?9 THEN body END,
                 line = CASE WHEN ?5 THEN ?6 ELSE line END
              WHERE row = ?2 AND state = ?3 AND under_id = ?4",
            params![
                to.as_str(),
                self.row,
                self.state.as_str(),
                self.under_id,
                new_line,
                line,
                to.is_followed(),
                to.given_up() || to.is_done(),
                to.is_done(),
            ],
        )?;
        Ok(n == 1)
    }

    /// What its sender is told when nobody heard it.
    fn not_arrived(&self, why: NotArrived) -> Option<String> {
        let to = self.to.as_ref()?;
        Some(why.line(self.kind, &handle(&to.named), &handle(&to.now), &self.body))
    }

    /// What its sender is told once the team server has the notice that passes it on. `None` when
    /// that one goes on with the work of both sessions: it gets the message.
    fn went_on(&self, tx: &Transaction<'_>, lines: &Lines<'_>) -> Result<Option<String>> {
        let (Some(asker), Some(to)) = (self.asker(), &self.to) else {
            return Ok(None);
        };
        if lines.leads_to(tx, asker, &to.now)? {
            return Ok(None);
        }
        let over = lines.over_elsewhere(tx, &to.now)?;
        let (named, by) = (handle(&to.named), handle(&to.now));
        let line = passed_on_line(self.kind, &named, &by, over, &self.body);
        Ok(Some(line))
    }

    /// Sends it again, to the session that goes on with the work. From nobody: its text says from
    /// whom it is, and the team server takes nothing from a session that is over by then.
    fn pass_on(&self, tx: &Transaction<'_>, to: &str, now: Millis) -> Result<()> {
        let Some(Sessions { named, first, .. }) = &self.to else {
            return Ok(());
        };
        // Where it is once the team server has it is told then.
        if !self.moves(tx, SentMove::PassOn, Says::Nothing)? {
            return Ok(());
        }
        let id = passed_on_id(&self.id, first, to).unwrap_or_else(crate::new_id);
        tx.execute(
            "UPDATE sent_messages SET under_id = ?1, to_session = ?2 WHERE row = ?3",
            params![id, to, self.row],
        )?;
        let from = self.from_whom.as_deref();
        let body = passed_on(self.kind, &self.id, from, &handle(named), &self.body);
        queue_notice(tx, &self.repository, &id, to, body, now)
    }
}

/// Whether question `id` is known to be closed, by a board that lists the open ones.
pub(crate) fn is_closed(board: &Board, id: &str) -> bool {
    unlisted_is_closed(board.questions.len()) && board.questions.iter().all(|q| q.id.as_str() != id)
}

/// Queues a notice from nobody to session `to`, for the team server.
fn queue_notice(
    tx: &Transaction<'_>,
    repository: &str,
    id: &str,
    to: &str,
    body: String,
    now: Millis,
) -> Result<()> {
    let put = MessagePut {
        kind: Word(MessageKind::Notice),
        to_item: None,
        to_session: Some(SessionId::new(to)),
        from_session: None,
        about_item: None,
        body,
        due_at: None,
    };
    let put = serde_json::to_value(&put)?;
    let by = Surface::Agent;
    outbox::enqueue_request(tx, repository, "message", &[id], &put, id, by, now)?;
    Ok(())
}

/// What the team server answered to the outbox row that sent a message.
#[derive(Clone, Copy)]
pub(crate) enum Answered<'a> {
    Accepted,
    /// With the words of the refusal, for whoever asked for the message.
    Refused(&'a str),
}

/// Whether `under_id` is a notice that passes a message on, sent by this machine.
pub(crate) fn passes_on(tx: &Transaction<'_>, under_id: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sent_messages WHERE under_id = ?1 AND under_id <> id)",
        [under_id],
        |r| r.get(0),
    )?)
}

/// The team server answered the outbox row that sent the message `under_id`. Whether this machine
/// follows that message: its sender is then told of a refusal with everything else of it.
pub(crate) fn answered(tx: &Transaction<'_>, under_id: &str, answer: Answered<'_>) -> Result<bool> {
    let rows = on_their_way(tx, "under_id = ?1", under_id)?;
    for row in &rows {
        let passes_on = row.under_id != row.id;
        match answer {
            Answered::Accepted if passes_on => {
                let copy = copy(tx, &row.repository)?;
                let lines = Lines {
                    repository: &row.repository,
                    board: copy.as_ref().map(|(b, _)| b),
                };
                let line = row.went_on(tx, &lines)?;
                let says = line.as_deref().map_or(Says::Nothing, Says::This);
                row.moves(tx, SentMove::Accepted, says)?;
            }
            Answered::Accepted => {
                row.moves(tx, SentMove::Accepted, Says::Same)?;
            }
            Answered::Refused(_) if passes_on => {
                let line = row.not_arrived(NotArrived::Refused);
                let says = line.as_deref().map_or(Says::Nothing, Says::This);
                row.moves(tx, SentMove::NotPassedOn, says)?;
            }
            Answered::Refused(words) => {
                row.moves(tx, SentMove::Refused, Says::This(words))?;
            }
        }
    }
    Ok(!rows.is_empty())
}

/// Follows `m`, a message to session `to` which was found with session `since`, one that is over
/// ([`Followed::Found`]): `to` itself, or one it was passed on to. When this machine follows it
/// from there already, or from a session before that one, nothing changes. Otherwise it is followed
/// from there too: what became of it before is seen to by the machines that know that part of its
/// way. `copy_seq`: the feed number of the board's copy, which knows the message already.
pub(crate) fn take_up(
    tx: &Transaction<'_>,
    lines: &Lines<'_>,
    m: &MessageView,
    (to, since): (&str, &str),
    copy_seq: i64,
) -> Result<()> {
    let (id, kind, from_session, from_whom, body) = match &m.answer {
        // The answer to a question of session `to`.
        Some(answer) => {
            let Some(id) = answer_id(m.id.as_str()) else {
                return Ok(());
            };
            let body = answer_for_successor(m.id.as_str(), &m.body, answer);
            (id, MessageKind::Notice, None, None, body)
        }
        None => {
            let Some(kind) = m.kind.known() else {
                return Ok(());
            };
            let person = m.from_person.as_ref().map(|p| p.name.as_str());
            let session = m.from_session.as_ref().map(|s| s.as_str().to_owned());
            let from = rules::message::sender(person, session.as_deref().map(handle).as_deref());
            (
                m.id.as_str().to_owned(),
                kind,
                session,
                from,
                m.body.clone(),
            )
        }
    };
    let key = message_key(&id, to);
    for row in on_their_way(tx, "key = ?1", &key)? {
        if row.through(tx, lines)?.iter().any(|s| s == since) {
            return Ok(());
        }
    }
    let Some(under_id) = under(&id, to, since) else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO sent_messages
           (id, key, repository_id, why, kind, from_session, from_whom, named, first_to, state,
            body, sent_at, taken_seq, since, under_id, to_session)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10,
                 (SELECT now FROM temp.clock), ?11, ?12, ?13, ?12)
         ON CONFLICT DO NOTHING",
        params![
            id,
            key,
            lines.repository,
            Followed::Found.as_str(),
            kind.as_str(),
            from_session,
            from_whom,
            to,
            SentState::UnderWay.as_str(),
            body,
            copy_seq - 1,
            since,
            under_id,
        ],
    )?;
    Ok(())
}

/// A message this machine queues for the team server, to be followed.
struct Queued<'a> {
    id: &'a str,
    repository: &'a str,
    kind: MessageKind,
    from: Option<&'a str>,
    /// The session its sender named, and the one it is sent to. `None`: it is to an item or to
    /// everyone.
    to: Option<(&'a str, &'a str)>,
    /// Its own text.
    body: &'a str,
}

impl Queued<'_> {
    fn follow(&self, tx: &Transaction<'_>) -> Result<()> {
        let (named, to) = self.to.unzip();
        tx.execute(
            "INSERT INTO sent_messages
               (id, key, repository_id, why, kind, from_session, from_whom, named, first_to, state,
                under_id, to_session, body, since)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?1, ?9, ?11, ?9)
             ON CONFLICT DO NOTHING",
            params![
                self.id,
                message_key(self.id, to.unwrap_or_default()),
                self.repository,
                Followed::Sent.as_str(),
                self.kind.as_str(),
                self.from,
                self.from.map(handle),
                named,
                to,
                SentState::Queued.as_str(),
                self.body,
            ],
        )?;
        Ok(())
    }
}

/// What the sender of a message is still to be told of it.
struct Untold {
    row: i64,
    state: SentState,
    from: String,
    line: String,
}

/// The lines about messages of `repository` that no hook has given yet, the oldest first.
fn untold(tx: &Transaction<'_>, repository: &str) -> Result<Vec<Untold>> {
    let rows: Vec<(i64, String, String, String)> = tx
        .prepare_cached(
            "SELECT row, state, from_session, line FROM sent_messages
              WHERE repository_id = ?1 AND line IS NOT NULL ORDER BY row",
        )?
        .query_map([repository], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    rows.into_iter()
        .map(|(row, state, from, line)| {
            let state = word(&state)?;
            Ok(Untold {
                row,
                state,
                from,
                line,
            })
        })
        .collect()
}

impl Untold {
    /// It is told: guarded by the state and the line it was read with.
    fn told(&self, tx: &Transaction<'_>) -> Result<()> {
        let to = sent_step(self.state, SentMove::Told).unwrap_or(self.state);
        tx.execute(
            "UPDATE sent_messages SET state = ?1, line = NULL
              WHERE row = ?2 AND state = ?3 AND line = ?4",
            params![to.as_str(), self.row, self.state.as_str(), self.line],
        )?;
        Ok(())
    }
}

/// Takes what the agent of `session` is to be told of messages: those the session sent, and those
/// sent by a session whose work it goes on with. For the hook that gives it now.
pub(crate) fn take_lines(
    tx: &Transaction<'_>,
    repository: &str,
    session: &str,
) -> Result<Vec<String>> {
    // Which session goes on with the work of one of this machine is known without the board.
    let lines = Lines {
        repository,
        board: None,
    };
    let mut out: Vec<String> = Vec::new();
    let mut chars = 0;
    for u in untold(tx, repository)? {
        let line = match lines.way(tx, &u.from)?.reach {
            Reach::Itself if u.from == session => u.line.clone(),
            Reach::Successor(s) | Reach::Linked(s) if s == session => {
                for_successor(&handle(&u.from), &u.line)
            }
            _ => continue,
        };
        chars += line.chars().count();
        if chars > LINES_MAX_CHARS && !out.is_empty() {
            break;
        }
        u.told(tx)?;
        out.push(line);
    }
    Ok(out)
}

/// Sends what a sender is to be told to the session that goes on with its work on another machine,
/// as a notice that is followed like any other. Whether something waits to be sent.
fn tell_elsewhere(tx: &Transaction<'_>, lines: &Lines<'_>, now: Millis) -> Result<bool> {
    let mut queued = false;
    for u in untold(tx, lines.repository)? {
        let Reach::Successor(to) = lines.way(tx, &u.from)?.reach else {
            continue;
        };
        if lines.here(tx, &to)? {
            continue;
        }
        let id = crate::new_id();
        let body = for_successor(&handle(&u.from), &u.line);
        Queued {
            id: &id,
            repository: lines.repository,
            kind: MessageKind::Notice,
            from: None,
            to: Some((&to, &to)),
            body: &body,
        }
        .follow(tx)?;
        queue_notice(tx, lines.repository, &id, &to, body, now)?;
        u.told(tx)?;
        queued = true;
    }
    Ok(queued)
}

/// A message this machine queued for the team server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMessage {
    /// The outbox row's number.
    pub seq: i64,
    /// What its sender must know: the session it named is over, and which one gets it instead, if
    /// another goes on with the work.
    pub instead: Option<String>,
}

impl Store {
    /// Queues a message of an agent or a person here, in one write with the decision who gets it:
    /// one to a session that was replaced goes to the session that goes on with its work, and
    /// one that nobody would hear is refused. That is said only of a session of this machine: of
    /// another one it isn't known whether its conversation was opened again.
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
                match lines.way(tx, to)?.reach {
                    Reach::Itself => {}
                    Reach::OverElsewhere(_) => {
                        instead = Some(waits_line(put.kind.0, &name, &first_body));
                    }
                    Reach::Successor(s) | Reach::Linked(s)
                        if from.as_deref() == Some(s.as_str()) =>
                    {
                        return Err(Refusal::with_message(
                            Code::WrongState,
                            format!("Not sent: you go on with the work of {name} yourself."),
                        )
                        .into());
                    }
                    Reach::Successor(s) => {
                        put.body = for_successor(&name, &put.body);
                        send(put.kind.0, &put.body, put.due_at.map(Into::into))?;
                        let (by, over) = (handle(&s), lines.over_elsewhere(tx, &s)?);
                        let line = passed_on_line(put.kind.0, &name, &by, over, &first_body);
                        instead = Some(line);
                        put.to_session = Some(SessionId::new(s));
                    }
                    // The team gets it for the session it is to. Only its sender reads, here, where
                    // it goes.
                    Reach::Linked(s) => {
                        let by = handle(&s);
                        let line = passed_on_line(put.kind.0, &name, &by, false, &first_body);
                        instead = Some(line);
                    }
                    Reach::Unknown => return Err(NotArrived::Unknown.refusal(&name).into()),
                    Reach::Nobody(_) => return Err(NotArrived::Over.refusal(&name).into()),
                }
            }
            let body = serde_json::to_value(&put)?;
            let seq =
                outbox::enqueue_request(tx, repository, "message", &[id], &body, id, surface, now)?;
            let to = put.to_session.as_ref().map(SessionId::as_str);
            // One from nobody that is to nobody in particular: nothing to do for it, nobody to tell.
            if to.is_some() || from.is_some() {
                Queued {
                    id,
                    repository,
                    kind: put.kind.0,
                    from: from.as_deref(),
                    to: first_to.as_deref().zip(to),
                    body: &first_body,
                }
                .follow(tx)?;
            }
            Ok(QueuedMessage { seq, instead })
        })
    }

    /// The agent of `session` sent these notices to everyone through the connector, as its hook saw.
    /// The team server took them, so nothing more is to be done ([`SentState::Heard`]). It says that
    /// they are from the person alone, so only this row knows whose they are ([`Own`]).
    pub fn sent_through_connector(
        &mut self,
        session: &str,
        notices: &[MessageId],
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| {
            for m in notices {
                tx.execute(
                    "INSERT INTO sent_messages
                       (id, key, repository_id, why, kind, from_session, from_whom, state,
                        under_id, done_at)
                     SELECT ?2, ?3, repository_id, ?4, ?5, id, ?6, ?7, ?2, ?8
                       FROM sessions WHERE id = ?1
                     ON CONFLICT DO NOTHING",
                    params![
                        session,
                        m.as_str(),
                        message_key(m.as_str(), ""),
                        Followed::Sent.as_str(),
                        MessageKind::Notice.as_str(),
                        handle(session),
                        SentState::Heard.as_str(),
                        now.0,
                    ],
                )?;
                // Listed before the hook saw who sent it.
                deliveries::forget_waiting(tx, session, m.as_str())?;
            }
            Ok(())
        })
    }

    /// The messages the team server is asked about before [`Store::follow_sent`] decides: notices
    /// that may have been heard, and questions that are closed. Never one that may be an open
    /// question.
    pub fn sent_to_read(&mut self, repository: &str, now: Millis) -> Result<Vec<MessageId>> {
        self.read(now, |tx| {
            let rows = followed_ones(tx, repository)?;
            if rows.is_empty() {
                return Ok(Vec::new());
            }
            let copy = copy(tx, repository)?;
            let seq = copy.as_ref().map_or(0, |(_, seq)| *seq);
            let lines = Lines {
                repository,
                board: copy.as_ref().map(|(b, _)| b),
            };
            let mut out: Vec<MessageId> = Vec::new();
            for row in &rows {
                if let Next::Ask(ids) = row.next(tx, &lines, seq, &[], now)? {
                    out.extend(ids.into_iter().map(MessageId::new));
                }
            }
            Ok(out)
        })
    }

    /// The notices this machine follows of which only the team server knows whether a session
    /// heard them: those among `changed`, the messages that changed there, or all for `None`.
    pub fn sent_changed(
        &mut self,
        repository: &str,
        changed: Option<&[MessageId]>,
        now: Millis,
    ) -> Result<Vec<MessageId>> {
        if changed.is_some_and(<[MessageId]>::is_empty) {
            return Ok(Vec::new());
        }
        self.read(now, |tx| {
            let rows = followed_ones(tx, repository)?;
            if rows.is_empty() {
                return Ok(Vec::new());
            }
            let copy = copy(tx, repository)?;
            let lines = Lines {
                repository,
                board: copy.as_ref().map(|(b, _)| b),
            };
            let mut out: Vec<MessageId> = Vec::new();
            for row in rows.iter().filter(|r| r.kind == MessageKind::Notice) {
                let Some(to) = &row.to else { continue };
                let through = row.through(tx, &lines)?;
                if let Heard::Unknown { ask: ids, .. } =
                    heard(tx, &lines, (&row.id, &to.first), &through, &[], now)?
                {
                    out.extend(ids.into_iter().map(MessageId::new));
                }
            }
            out.retain(|id| changed.is_none_or(|c| c.contains(id)));
            Ok(out)
        })
    }

    /// Takes what the team server says of the messages of [`Store::sent_changed`]: a notice that
    /// was shown is heard, also when its sender was told before that nobody heard it.
    pub fn sent_heard(&mut self, repository: &str, read: &ReadMessages, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            let copy = copy(tx, repository)?;
            let lines = Lines {
                repository,
                board: copy.as_ref().map(|(b, _)| b),
            };
            for row in followed_ones(tx, repository)? {
                let Some(to) = row.to.as_ref().filter(|_| row.kind == MessageKind::Notice) else {
                    continue;
                };
                let through = row.through(tx, &lines)?;
                let heard = heard(tx, &lines, (&row.id, &to.first), &through, read, now)?;
                if let Heard::By(session) = heard {
                    row.is_heard(tx, &lines, &session, now)?;
                }
            }
            Ok(())
        })
    }

    /// Decides what becomes of the messages this machine follows in `repository`
    /// (`rules::message::fate`), and of those that a stopped hook left, and does it. `read`: the
    /// messages of [`Store::sent_to_read`] as the team server has them. What needs one that wasn't
    /// read waits for the next round. Repeating it changes nothing. Whether something waits to be
    /// sent now.
    pub fn follow_sent(
        &mut self,
        repository: &str,
        read: &ReadMessages,
        now: Millis,
    ) -> Result<bool> {
        self.write(now, |tx| {
            // Before this round decides: what a stopped hook took may go on with the work now.
            let wait_again = deliveries::times_ran_out(tx, repository, now)?;
            let rows = followed_ones(tx, repository)?;
            let copy = if !wait_again && rows.is_empty() && untold(tx, repository)?.is_empty() {
                None
            } else {
                copy(tx, repository)?
            };
            let seq = copy.as_ref().map_or(0, |(_, seq)| *seq);
            let lines = Lines {
                repository,
                board: copy.as_ref().map(|(b, _)| b),
            };
            let mut queued = false;
            let mut answers = false;
            for row in &rows {
                match row.next(tx, &lines, seq, read, now)? {
                    Next::Waits | Next::Ask(_) => {}
                    Next::Heard(by) => row.is_heard(tx, &lines, &by, now)?,
                    Next::Done => row.is_done(tx)?,
                    // It waits for the one who asked, also when that one is over: then for
                    // whoever goes on with its work.
                    Next::Answered(m) => {
                        if let Some(asker) = row.asker() {
                            deliveries::wait_for(tx, asker, &m)?;
                        }
                        row.is_done(tx)?;
                        answers = true;
                    }
                    Next::PassOn(to) => {
                        row.pass_on(tx, &to, now)?;
                        queued = true;
                    }
                    Next::WithItsSender { gives_up } => row.is_with_its_sender(tx, gives_up)?,
                    Next::GiveUp(why) => {
                        let line = why.and_then(|why| row.not_arrived(why));
                        let says = line.as_deref().map_or(Says::Nothing, Says::This);
                        row.moves(tx, SentMove::GiveUp, says)?;
                    }
                }
            }
            if let (true, Some((board, seq))) = (answers || wait_again, &copy) {
                deliveries::hand_on(tx, repository, board, *seq, false, now)?;
            }
            queued |= tell_elsewhere(tx, &lines, now)?;
            tx.prepare_cached("DELETE FROM sent_messages WHERE done_at < ?1")?
                .execute([now.0.saturating_sub(KEEP.0)])?;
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
                    "INSERT INTO successors (session_id, repository_id, to_session, known_at)
                     VALUES (?1, ?2, ?3, (SELECT now FROM temp.clock))
                     ON CONFLICT (session_id) DO NOTHING",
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
    use crate::LinkSaid;
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::repository::HomeMove;
    use rules::session::HookEvent;
    use rules::session_link::LinkState;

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

    fn rows(s: &Store) -> Vec<(String, String)> {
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

    /// A link counts between sessions of this machine, and while the one that goes on with the work
    /// is known.
    #[test]
    fn a_way_with_a_link_never_leaves_this_machine() {
        let mut s = store();
        let (r, old) = team(&mut s);
        let mut seq = 10;
        let mut does = |s: &mut Store, conversation: &str, what| {
            seq += 1;
            let mut e = event(what, seq);
            e.external_id = conversation.into();
            s.apply_event(&e, T0).unwrap().session.unwrap().id
        };
        let new = does(&mut s, "new", HookEvent::Prompt);
        let way = |s: &mut Store, to: &str| {
            let lines = Lines {
                repository: &r,
                board: None,
            };
            s.read(T0, |tx| Ok(lines.way(tx, to)?.reach)).unwrap()
        };
        let follows = |s: &mut Store, old: &str, new: &str| {
            let pair = [(SessionId::new(old), SessionId::new(new))];
            s.save_successors(&r, &pair, T0).unwrap();
        };
        let at = s.session(&old, T0).unwrap().worked_at;
        let said = LinkSaid {
            from: &old,
            to: &new,
            stopped_at: at,
            back_at: None,
            state: LinkState::Linked,
            plan: None,
            first_plan: None,
        };
        s.decide_link(&said, T0).unwrap();
        assert_eq!(way(&mut s, &old), Reach::Itself, "it isn't over");
        does(&mut s, "conv-1", HookEvent::End);
        assert_eq!(way(&mut s, &old), Reach::Linked(new.clone()));
        // The one before it was on another machine.
        follows(&mut s, ELSEWHERE, &old);
        assert_eq!(way(&mut s, ELSEWHERE), Reach::Nobody(T0));
        // The linked one is closed and opened again: another row of the same conversation.
        does(&mut s, "new", HookEvent::End);
        assert_eq!(way(&mut s, &old), Reach::Nobody(T0));
        let again = does(&mut s, "new", HookEvent::Start);
        assert_ne!(again, new);
        assert_eq!(way(&mut s, &old), Reach::Linked(again.clone()));
        // And its work goes on on another machine.
        follows(&mut s, &again, LATER);
        assert_eq!(way(&mut s, &again), Reach::Successor(LATER.into()));
        assert_eq!(way(&mut s, &old), Reach::Nobody(T0));
    }

    /// Whoever may write to one repository may not write to another: a link between sessions of two
    /// repositories hands no message on. One that comes with the team's board does, when both
    /// sessions are of this machine and this repository.
    #[test]
    fn a_link_leads_messages_only_within_its_repository() {
        let mut s = store();
        let (r, old) = team(&mut s);
        let mut other = event(HookEvent::Prompt, 20);
        other.external_id = "other".into();
        let mut new = other.clone();
        other.root_key = "path:/work/other".into();
        new.external_id = "new".into();
        let other = s.apply_event(&other, T0).unwrap().session.unwrap().id;
        let new = s.apply_event(&new, T0).unwrap().session.unwrap().id;
        s.apply_event(&event(HookEvent::End, 21), T0).unwrap();
        let way = |s: &mut Store| {
            let lines = Lines {
                repository: &r,
                board: None,
            };
            s.read(T0, |tx| lines.way(tx, &old)).unwrap()
        };
        let at = s.session(&old, T0).unwrap().worked_at;
        let mut said = LinkSaid {
            from: &old,
            to: &other,
            stopped_at: at,
            back_at: None,
            state: LinkState::Linked,
            plan: None,
            first_plan: None,
        };
        s.decide_link(&said, T0).unwrap();
        assert_eq!(way(&mut s).reach, Reach::Nobody(T0));
        assert_eq!(way(&mut s).through, std::slice::from_ref(&old));
        said.state = LinkState::Dismissed;
        s.decide_link(&said, T0).unwrap();
        s.conn()
            .execute(
                "INSERT INTO team_links (repository_id, from_session, to_session, from_at, to_at,
                     state, at, view)
                 VALUES (?1, ?2, ?3, ?4, ?4 + 1, 'linked', ?4, '{\"to\":{\"agent\":\"codex\"}}')",
                params![r, old, new, at.0],
            )
            .unwrap();
        assert_eq!(way(&mut s).reach, Reach::Linked(new));
        // Another machine took the work over: that counts before any link.
        let pair = [(SessionId::new(&*old), SessionId::new(LATER))];
        s.save_successors(&r, &pair, T0).unwrap();
        assert_eq!(way(&mut s).reach, Reach::Successor(LATER.into()));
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
        let gone = SentState::Refused.as_str().to_owned();
        assert_eq!(
            rows(&s),
            [("m-1".to_owned(), under_way), ("m-2".to_owned(), gone)]
        );
        // The same id again changes nothing.
        s.send_message(&r, "m-2", notice(&me, ELSEWHERE), Surface::Agent, T0)
            .unwrap();
        assert_eq!(rows(&s)[1].1, "refused");
        s.not_a_member(&r, T0).unwrap();
        assert!(rows(&s).is_empty());
    }

    fn board_with(questions: usize) -> Board {
        let example = api::examples::all().into_iter().find(|e| e.name == "board");
        let mut board: Board = serde_json::from_value(example.unwrap().json).unwrap();
        let q = board.questions[0].clone();
        board.sessions.clear();
        board.notices.clear();
        board.questions = (0..questions)
            .map(|n| MessageView {
                id: MessageId::new(format!("q-{n}")),
                to_session: None,
                ..q.clone()
            })
            .collect();
        board
    }

    /// The board lists so many open questions and no more. Reading a question asks to take it back,
    /// so one that may be open is never read.
    #[test]
    fn a_question_that_a_full_board_lacks_is_neither_read_nor_done() {
        use rules::message::QUESTIONS_LISTED;
        use rules::repository::UploadState::Accepted;
        let mut s = store();
        let (r, me) = team(&mut s);
        let put = MessagePut {
            kind: Word(MessageKind::Question),
            due_at: Some((T0 + Millis::HOUR).into()),
            ..notice(&me, ELSEWHERE)
        };
        let sent = s.send_message(&r, "m-1", put, Surface::Agent, T0).unwrap();
        s.settle(sent.seq, Accepted, None, T0).unwrap();
        let under_way = [("m-1".to_owned(), "under_way".to_owned())];
        // The copy from before the question knows nothing of it.
        assert!(s.sent_to_read(&r, T0).unwrap().is_empty());
        s.save_copy(&r, &board_with(QUESTIONS_LISTED), 3, T0, T0)
            .unwrap();
        assert!(s.sent_to_read(&r, T0).unwrap().is_empty());
        s.follow_sent(&r, &[], T0).unwrap();
        assert_eq!(rows(&s), under_way);
        // A whole list lacks it: it is closed. Until it was read, nothing is decided.
        s.save_copy(&r, &board_with(QUESTIONS_LISTED - 1), 4, T0, T0)
            .unwrap();
        let read = s.sent_to_read(&r, T0).unwrap();
        assert_eq!(read, [MessageId::new("m-1")]);
        s.follow_sent(&r, &[], T0).unwrap();
        assert_eq!(rows(&s), under_way);
        s.follow_sent(&r, &[(read[0].clone(), None)], T0).unwrap();
        assert_eq!(rows(&s)[0].1, "heard");
    }

    /// Each line is told once, to its own sender, and many of them in several goes.
    #[test]
    fn what_a_sender_is_told_comes_in_pieces_that_fit() {
        use rules::repository::UploadState::Refused;
        let mut s = store();
        let (r, me) = team(&mut s);
        let mut other = event(HookEvent::Start, 2);
        other.external_id = "other".into();
        s.apply_event(&other, T0).unwrap();
        for n in 0..60 {
            let put = notice(&me, ELSEWHERE);
            let id = format!("m-{n}");
            let sent = s.send_message(&r, &id, put, Surface::Agent, T0).unwrap();
            let why = format!(
                r#"{{"error":{{"code":"not_allowed","message":"No {n}. {}"}}}}"#,
                "x".repeat(100)
            );
            s.settle(sent.seq, Refused, Some(&why), T0).unwrap();
        }
        other.seq = 3;
        assert_eq!(s.apply_event(&other, T0).unwrap().context, None);
        let mut all = String::new();
        for seq in 4..12 {
            let told = s.apply_event(&event(HookEvent::Prompt, seq), T0).unwrap();
            let told = told.context.unwrap_or_default();
            assert!(told.chars().count() <= LINES_MAX_CHARS + 60, "{told}");
            all.push_str(&told);
            all.push('\n');
        }
        for n in 0..60 {
            assert_eq!(all.matches(&format!("No {n}.")).count(), 1, "{n}: {all}");
        }
        assert!(rows(&s).iter().all(|(_, state)| state == "refused"));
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
