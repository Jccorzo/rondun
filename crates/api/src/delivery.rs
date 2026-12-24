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

/// The text that gives `messages` to an agent, in at most `room` characters, and how many of
/// them are in it: whole messages from the first on. The others wait for the next time. `None`
/// when there is none, or the first one doesn't fit.
pub fn for_agent(messages: &[MessageView], room: usize) -> Option<(String, usize)> {
    told_in(messages.iter().map(|m| m.told(None)), room)
}

/// [`for_agent`], of messages as [`MessageView::told`] says them.
pub fn told_in(told: impl IntoIterator<Item = String>, room: usize) -> Option<(String, usize)> {
    let mut text = TOLD_FIRST.to_owned();
    let mut chars = text.chars().count();
    let mut n = 0;
    for one in told {
        let more = one.chars().count() + 2;
        if chars + more > room {
            break;
        }
        text.push_str("\n\n");
        text.push_str(&one);
        chars += more;
        n += 1;
    }
    (n > 0).then_some((text, n))
}

impl MessageView {
    /// This message in the text an agent gets, marked as the words of others. `for_session`: the
    /// session it was for, when the agent's goes on with that one's work.
    pub fn told(&self, for_session: Option<&SessionId>) -> String {
        let for_session = for_session.map(|s| rules::session::handle(s.as_str()));
        let session = self
            .from_session
            .as_ref()
            .map(|s| rules::session::handle(s.as_str()));
        rules::message::told(&Told {
            id: self.id.as_str(),
            kind: self.kind.as_str(),
            word: self.word.as_str(),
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
    fn whole_messages_go_in_as_far_as_they_fit() {
        let all = messages(3);
        assert_eq!(for_agent(&[], 10_000), None);
        let (text, n) = for_agent(&all, 10_000).unwrap();
        assert_eq!(n, 3);
        assert!(text.starts_with(TOLD_FIRST));
        assert!(text.contains("> Body 0") && text.contains("> Body 2"));
        // One character less than it needs: the last message waits, whole.
        let (cut, n) = for_agent(&all, text.chars().count() - 1).unwrap();
        assert_eq!(n, 2);
        assert!(cut.contains("> Body 1") && !cut.contains("Body 2"));
        assert_eq!(for_agent(&all, TOLD_FIRST.chars().count() + 5), None);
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
