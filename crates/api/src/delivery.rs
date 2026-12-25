//! Messages on their way to the agents they are for (`rules::message::DeliveryState`): what a
//! machine tells and asks the team server, and the text a hook gives an agent.
//!
//! The machine asks for what its sessions haven't been shown, a hook gives it to the agent, and
//! the machine reports what was given. Only the report makes a message shown
//! ([`crate::views::MessageView::shown_at`]). A cloud session does both with its events
//! ([`crate::connector::CloudEventsRequest`]); every other machine with the route here.

use crate::OpenWord;
use crate::common::*;
use crate::views::MessageView;
use rules::message::{
    MessageKind, MessageState, MessageWord, Passing, Reach, TOLD_FIRST, Told, fate, message_word,
    older_wait_line, sent_ago,
};
use rules::{ClosedList, Millis};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `POST /deliveries`: the messages the hooks of this machine gave to its sessions in this
/// repository; the answer lists what those sessions haven't been shown. Sent again, it changes
/// nothing. An answer says that every report in the request is dealt with: one the server doesn't
/// take (the message isn't for that session) is left out, not refused.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeliveriesRequest {
    /// At most [`SHOWN_MAX`] messages in all.
    #[serde(default)]
    pub shown: Vec<SessionShown>,
}

/// The most messages one request reports.
pub const SHOWN_MAX: usize = 500;

/// The most messages the team server lists for one session at once: the oldest of those it hasn't
/// been shown. With so many there may be newer ones, which it lists once enough of these are
/// reported.
pub const LISTED_MAX: usize = 50;

/// The messages one session's hook gave to its agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionShown {
    pub session: SessionId,
    pub messages: Vec<MessageId>,
}

/// One entry for every open session of this machine in the repository, also when nothing waits
/// for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeliveriesAnswer {
    pub server_time: Time,
    pub sessions: Vec<SessionMessages>,
}

/// What one session hasn't been shown, oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionMessages {
    pub session: SessionId,
    pub messages: Vec<MessageView>,
}

/// The text that gives messages to an agent, in at most `room` characters, and how many of them
/// are in it. `told`: each message as [`MessageView::told`] says it, the newest first. As many as
/// fit whole go in, from the newest on, so a new message never waits behind old ones; the text has
/// them in the order they were sent. The others wait for the next time, and a last line says how
/// many, when it fits. `None` when there is none, or the newest one doesn't fit.
pub fn told_in(told: &[String], room: usize) -> Option<(String, usize)> {
    /// The empty line before each part.
    const BETWEEN: usize = 2;
    let mut chars = TOLD_FIRST.chars().count();
    let mut n = 0;
    for one in told {
        let more = BETWEEN + one.chars().count();
        if chars + more > room {
            break;
        }
        chars += more;
        n += 1;
    }
    if n == 0 {
        return None;
    }
    let mut parts = vec![TOLD_FIRST];
    parts.extend(told[..n].iter().rev().map(String::as_str));
    let waits = older_wait_line(told.len() - n);
    if n < told.len() && chars + BETWEEN + waits.chars().count() <= room {
        parts.push(&waits);
    }
    Some((parts.join("\n\n"), n))
}

impl MessageView {
    /// This message in the text an agent gets at `now`, marked as the words of others.
    /// `for_session`: the session it was for, when the agent's goes on with that one's work.
    pub fn told(&self, for_session: Option<&SessionId>, now: Millis) -> String {
        let for_session = for_session.map(|s| rules::session::handle(s.as_str()));
        let session = self
            .from_session
            .as_ref()
            .map(|s| rules::session::handle(s.as_str()));
        rules::message::told(&Told {
            id: self.id.as_str(),
            kind: self.kind.as_str(),
            word: self.word.as_str(),
            ago: &sent_ago(self.created_at.into(), now),
            from_person: self.from_person.as_ref().map(|p| p.name.as_str()),
            from_session: session.as_deref(),
            body: &self.body,
            answer: self.answer.as_deref(),
            for_session: for_session.as_deref(),
        })
    }

    /// Where it was sent.
    pub fn address(&self) -> rules::message::Address {
        use rules::message::Address;
        match (&self.to_item, &self.to_session) {
            (Some(_), _) => Address::Item,
            (None, Some(_)) => Address::Session,
            (None, None) => Address::Everyone,
        }
    }

    /// Its word at `now`, for a reader who knows that `reach` gets it (`None`: it isn't to a
    /// session) and what passes it on (`passing`): the one definition ([`rules::message::fate`],
    /// [`rules::message::Fate::known`]) on what the team server said.
    pub fn word_now<S>(
        &self,
        reach: Option<Reach<S>>,
        passing: Passing,
        now: Millis,
    ) -> OpenWord<MessageWord> {
        let (Some(kind), Some(said)) = (self.kind.known(), self.word.known()) else {
            return self.word.clone();
        };
        let state = match (kind, said) {
            (MessageKind::Notice, _) => MessageState::Sent,
            (_, MessageWord::Answered) => MessageState::Answered,
            (_, MessageWord::Withdrawn) => MessageState::Withdrawn,
            // The server knows of an end that isn't known here.
            (_, MessageWord::Undeliverable) if matches!(reach, None | Some(Reach::Itself)) => {
                return self.word.clone();
            }
            (MessageKind::Question, _) => MessageState::Open,
        };
        let settled = match kind {
            MessageKind::Notice => self.shown_at.is_some(),
            MessageKind::Question => state != MessageState::Open,
        };
        let fate = fate(kind, settled, reach, self.created_at.into(), now).known(kind, passing);
        message_word(kind, state, self.due_at.map(Into::into), &fate, now).into()
    }

    /// Whether it is a notice.
    pub fn is_notice(&self) -> bool {
        self.kind.as_str() == rules::message::MessageKind::Notice.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(n: usize) -> Vec<MessageView> {
        let one: crate::requests::One<MessageView> = serde_json::from_value(
            crate::examples::all()
                .into_iter()
                .find(|e| e.name == "message.sent")
                .expect("an example")
                .json,
        )
        .unwrap();
        (0..n)
            .map(|i| MessageView {
                id: MessageId::new(format!("m-{i}")),
                body: format!("Body {i}"),
                ..one.view.clone()
            })
            .collect()
    }

    #[test]
    fn a_word_is_what_became_of_the_message_by_now() {
        let example = |name: &str| -> MessageView {
            let one = crate::examples::all().into_iter().find(|e| e.name == name);
            let one: crate::requests::One<MessageView> =
                serde_json::from_value(one.expect("an example").json).unwrap();
            one.view
        };
        let sent = example("message.sent");
        let at = Millis::from(sent.created_at);
        let on = |m: &MessageView, reach: Option<Reach<u8>>, passing: Passing, now: Millis| {
            m.word_now(reach, passing, now).as_str().to_owned()
        };
        let word =
            |m: &MessageView, reach: Option<Reach<u8>>, now: Millis| on(m, reach, Passing::On, now);
        let day = at + rules::message::NEWS_FOR;
        assert_eq!(word(&sent, Some(Reach::Itself), at), "sent");
        assert_eq!(word(&sent, Some(Reach::Itself), day), "undeliverable");
        assert_eq!(word(&sent, None, day), "sent", "not to a session");
        assert_eq!(word(&sent, Some(Reach::Successor(2)), at), "passed_on");
        // Another session goes on with the work, or its conversation may be open again on its own
        // machine: what became of the message isn't known here, and nothing is claimed.
        for reach in [Reach::Successor(2), Reach::OverElsewhere(Millis::ZERO)] {
            assert_eq!(on(&sent, Some(reach), Passing::Nobody, day), "sent");
        }
        let gave_up = Some(Reach::OverElsewhere(Millis::ZERO));
        assert_eq!(on(&sent, gave_up, Passing::GivenUp, day), "undeliverable");
        assert_eq!(
            word(&sent, Some(Reach::Nobody(Millis::ZERO)), at),
            "undeliverable"
        );
        // As a server that knows less says it.
        let shown = MessageView {
            word: MessageWord::Sent.into(),
            ..example("message.shown")
        };
        assert_eq!(
            word(&shown, Some(Reach::Nobody(Millis::ZERO)), day),
            "shown"
        );
        let question = example("message.undeliverable");
        assert_eq!(word(&question, Some(Reach::Successor(2)), at), "passed_on");
        assert_eq!(word(&question, Some(Reach::Itself), at), "undeliverable");
        for reach in [Reach::Successor(2), Reach::OverElsewhere(Millis::ZERO)] {
            assert_eq!(on(&question, Some(reach), Passing::Nobody, at), "waiting");
        }
        let answered = example("message.answered");
        assert_eq!(
            word(&answered, Some(Reach::Nobody(Millis::ZERO)), at),
            "answered"
        );
    }

    #[test]
    fn the_newest_messages_go_in_first_and_are_told_in_the_order_they_were_sent() {
        let now = Millis::from(messages(1)[0].created_at);
        let newest_first: Vec<String> = messages(3)
            .iter()
            .rev()
            .map(|m| m.told(None, now))
            .collect();
        assert_eq!(told_in(&[], 10_000), None);
        let (text, n) = told_in(&newest_first, 10_000).unwrap();
        assert_eq!(n, 3);
        assert!(text.starts_with(TOLD_FIRST));
        let at = |body: &str| text.find(body).unwrap_or_else(|| panic!("{body}: {text}"));
        assert!(at("> Body 0") < at("> Body 1") && at("> Body 1") < at("> Body 2"));
        assert!(!text.contains("wait"), "nothing waits: {text}");
        // One character less than it needs: the oldest message waits, whole.
        let (cut, n) = told_in(&newest_first, text.chars().count() - 1).unwrap();
        assert_eq!(n, 2);
        assert!(cut.contains("> Body 1") && cut.contains("> Body 2") && !cut.contains("Body 0"));
        assert!(cut.ends_with(&older_wait_line(1)), "{cut}");
        // Room for the newest alone, and none to say that others wait.
        let alone = TOLD_FIRST.chars().count() + 2 + newest_first[0].chars().count();
        let (one, n) = told_in(&newest_first, alone).unwrap();
        assert_eq!((n, one.chars().count()), (1, alone));
        assert!(one.ends_with("> Body 2"), "{one}");
        assert_eq!(told_in(&newest_first, alone - 1), None);
    }

    #[test]
    fn an_answer_or_a_request_without_the_new_fields_still_reads() {
        use crate::connector::{CloudEventsAnswer, CloudEventsRequest};
        use serde_json::json;
        // An old client's request, and an old server's answer.
        let old: CloudEventsRequest = serde_json::from_value(
            json!({"repository": "github.com/acme/shop", "repository_name": "shop", "changes": []}),
        )
        .unwrap();
        assert_eq!((old.session.as_ref(), old.shown.len()), (None, 0));
        let answer: CloudEventsAnswer =
            serde_json::from_value(json!({"server_time": 1, "state": "paired", "results": []}))
                .unwrap();
        assert_eq!(answer.messages, None, "an old server didn't say");
        // With nothing to say, both are what an old client and an old server write.
        assert_eq!(
            serde_json::to_value(&old).unwrap(),
            json!({"repository": "github.com/acme/shop", "repository_name": "shop", "changes": []})
        );
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            json!({"server_time": 1, "state": "paired", "results": []})
        );
        // A board from before notices were on it.
        let mut board = crate::examples::all()
            .into_iter()
            .find(|e| e.name == "board")
            .expect("an example")
            .json;
        board.as_object_mut().unwrap().remove("notices");
        let board: crate::requests::Board = serde_json::from_value(board).unwrap();
        assert!(board.notices.is_empty());
    }
}
