//! Messages between sessions and people: notices and questions (plan 01, 3.8).
//!
//! Messages are addressed to the item, not the agent, so after a takeover the new holder gets the
//! open questions.

use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// A message's kind.
    pub enum MessageKind("message_kind") {
        Notice = "notice", "Notice",
        Question = "question", "Question",
    }
}

closed_list! {
    /// A message's stored state. A notice is always `sent`; a question is `open`, `answered` or
    /// `withdrawn`.
    pub enum MessageState("message_state") {
        Sent = "sent", "Sent",
        Open = "open", "Open",
        Answered = "answered", "Answered",
        Withdrawn = "withdrawn", "Withdrawn",
    }
}

closed_list! {
    /// The one word screens show for a message (plan 02, 2.1, plus `overdue` of plan 01, 3.8).
    pub enum MessageWord("message_word") {
        /// A notice: nothing to answer.
        Sent = "sent", "Sent",
        Waiting = "waiting", "Waiting for an answer",
        /// Open past its due time: its person sees it.
        Overdue = "overdue", "Overdue",
        Answered = "answered", "Answered",
        /// The receiving session ended before it answered.
        Undeliverable = "undeliverable", "Undeliverable",
        Withdrawn = "withdrawn", "Withdrawn",
    }
}

/// A message's word, computed on read. `recipient_closed`: the message was addressed to a
/// session (or to an item whose holder) is closed and nobody else can answer.
pub fn message_word(
    kind: MessageKind,
    state: MessageState,
    due_at: Option<Millis>,
    recipient_closed: bool,
    now: Millis,
) -> MessageWord {
    match (kind, state) {
        (MessageKind::Notice, _) => MessageWord::Sent,
        (_, MessageState::Answered) => MessageWord::Answered,
        (_, MessageState::Withdrawn) => MessageWord::Withdrawn,
        _ if recipient_closed => MessageWord::Undeliverable,
        _ if due_at.is_some_and(|due| !due.is_after(now)) => MessageWord::Overdue,
        _ => MessageWord::Waiting,
    }
}

/// The largest body or answer, in bytes.
pub const BODY_MAX_BYTES: usize = 4096;

/// Where a message goes: whoever holds an item now, one session, or (neither) everyone in the
/// repository. `CHECK (num_nonnulls(to_item, to_session) <= 1)` is this type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Address {
    Item,
    Session,
    Everyone,
}

/// The guard for sending: body size, and a question needs a due time
/// (`CHECK ((kind = 'question') = (due_at IS NOT NULL))`). Returns the first state.
pub fn send(
    kind: MessageKind,
    body: &str,
    due_at: Option<Millis>,
) -> Result<MessageState, Refusal> {
    if body.is_empty() || body.len() > BODY_MAX_BYTES {
        return Err(Refusal::with_message(
            Code::BadInput,
            "A message has 1 to 4096 bytes.",
        ));
    }
    match (kind, due_at) {
        (MessageKind::Notice, None) => Ok(MessageState::Sent),
        (MessageKind::Question, Some(_)) => Ok(MessageState::Open),
        (MessageKind::Notice, Some(_)) => Err(Refusal::with_message(
            Code::BadInput,
            "A notice has no due time.",
        )),
        (MessageKind::Question, None) => Err(Refusal::with_message(
            Code::BadInput,
            "A question needs a due time.",
        )),
    }
}

/// A move of a question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageMove {
    /// The holder of `to_item`, the named session, or a member answers. `open → answered`.
    Answer {
        by_recipient_or_member: bool,
        answer_bytes: usize,
    },
    /// Its sender takes it back. `open → withdrawn`.
    Withdraw { by_sender: bool },
}

/// The one function that moves a message. Both moves are `WHERE state = 'open'`; the second
/// answer gets 409 `already_answered`, and the caller sends the first answer with it.
pub fn message_step(from: MessageState, mv: MessageMove) -> Result<MessageState, Refusal> {
    match (from, mv) {
        (
            MessageState::Open,
            MessageMove::Answer {
                by_recipient_or_member,
                answer_bytes,
            },
        ) => {
            if !by_recipient_or_member {
                return refuse(Code::NotAllowed);
            }
            if answer_bytes == 0 || answer_bytes > BODY_MAX_BYTES {
                return Err(Refusal::with_message(
                    Code::BadInput,
                    "An answer has 1 to 4096 bytes.",
                ));
            }
            Ok(MessageState::Answered)
        }
        (MessageState::Answered, MessageMove::Answer { .. }) => refuse(Code::AlreadyAnswered),
        (MessageState::Open, MessageMove::Withdraw { by_sender: true }) => {
            Ok(MessageState::Withdrawn)
        }
        (MessageState::Open, MessageMove::Withdraw { by_sender: false }) => {
            refuse(Code::NotAllowed)
        }
        _ => refuse(Code::WrongState),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_computed_on_read() {
        let now = Millis(100);
        assert_eq!(
            message_word(MessageKind::Notice, MessageState::Sent, None, true, now),
            MessageWord::Sent
        );
        assert_eq!(
            message_word(
                MessageKind::Question,
                MessageState::Open,
                Some(Millis(200)),
                false,
                now
            ),
            MessageWord::Waiting
        );
        assert_eq!(
            message_word(
                MessageKind::Question,
                MessageState::Open,
                Some(Millis(100)),
                false,
                now
            ),
            MessageWord::Overdue
        );
        assert_eq!(
            message_word(
                MessageKind::Question,
                MessageState::Open,
                Some(Millis(100)),
                true,
                now
            ),
            MessageWord::Undeliverable
        );
        assert_eq!(
            message_word(
                MessageKind::Question,
                MessageState::Answered,
                Some(Millis(1)),
                true,
                now
            ),
            MessageWord::Answered
        );
    }

    #[test]
    fn a_question_is_answered_once() {
        assert_eq!(
            send(MessageKind::Question, "Which port?", Some(Millis(1))),
            Ok(MessageState::Open)
        );
        assert!(send(MessageKind::Question, "Which port?", None).is_err());
        assert!(send(MessageKind::Notice, "", None).is_err());
        let answer = MessageMove::Answer {
            by_recipient_or_member: true,
            answer_bytes: 4,
        };
        assert_eq!(
            message_step(MessageState::Open, answer),
            Ok(MessageState::Answered)
        );
        assert_eq!(
            message_step(MessageState::Answered, answer)
                .unwrap_err()
                .code,
            Code::AlreadyAnswered
        );
        let stranger = MessageMove::Answer {
            by_recipient_or_member: false,
            answer_bytes: 4,
        };
        assert_eq!(
            message_step(MessageState::Open, stranger).unwrap_err().code,
            Code::NotAllowed
        );
        assert_eq!(
            message_step(
                MessageState::Open,
                MessageMove::Withdraw { by_sender: true }
            ),
            Ok(MessageState::Withdrawn)
        );
        assert_eq!(
            message_step(MessageState::Withdrawn, answer)
                .unwrap_err()
                .code,
            Code::WrongState
        );
        assert_eq!(
            message_step(
                MessageState::Sent,
                MessageMove::Withdraw { by_sender: true }
            )
            .unwrap_err()
            .code,
            Code::WrongState
        );
    }
}
