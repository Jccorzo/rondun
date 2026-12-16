//! What the Sessions screen asks of the person who looks at it: the group a session sits in,
//! the kind of card that asks for an answer, and which cards may be put aside and when one comes
//! back. The desktop app draws these; it never decides a group, a card or an aside itself.

use crate::session::SessionWord;
use crate::{ClosedList, Millis, closed_list};

closed_list! {
    /// The groups of the Sessions screen, in the order they show.
    pub enum SessionGroup("session_group") {
        /// Stopped, or quiet while it holds work, and the person may answer it.
        NeedsYou = "needs_you", "Needs you",
        /// The agent ended its turn and waits for the next message.
        YourTurn = "your_turn", "Your turn",
        /// A turn runs.
        Working = "working", "Working",
        /// A teammate's session that waits for its own person, or that stopped and the person
        /// may not take over.
        TheirTurn = "their_turn", "Their turn",
        /// No news, and nothing for the person to do.
        Quiet = "quiet", "Quiet",
    }
}

closed_list! {
    /// A session's word as a reader who is not its person sees it, where the word for its own
    /// person would not be true for them.
    pub enum OthersWord("others_session_word") {
        /// A teammate's agent ended its turn and waits for that teammate, not for the reader.
        Waiting = "waiting", "Waiting for its person",
    }
}

/// The words a session shows to the person who looks: its own word, or for a teammate's
/// session the [`OthersWord`] where its own word would speak to the wrong person.
pub fn word_label(word: SessionWord, mine: bool) -> &'static str {
    match word {
        SessionWord::Waiting if !mine => OthersWord::Waiting.label(),
        w => w.label(),
    }
}

/// The group of a live session for the person who looks; `None` for a closed one (History).
///
/// `holds_work`: the session holds an item. `mine`: the session is the person's own (or runs
/// for nobody). `may_take_over`: the core allows them to take it over (`Action::TakeOver`).
/// A teammate's session that waits for its own person, or that stopped and the person may not
/// take over, is their turn, not the person's.
pub fn session_group(
    word: SessionWord,
    holds_work: bool,
    mine: bool,
    may_take_over: bool,
) -> Option<SessionGroup> {
    let answerable = mine || may_take_over;
    match word {
        SessionWord::Stopped if answerable => Some(SessionGroup::NeedsYou),
        SessionWord::Stopped => Some(SessionGroup::TheirTurn),
        SessionWord::Quiet if holds_work && answerable => Some(SessionGroup::NeedsYou),
        SessionWord::Quiet => Some(SessionGroup::Quiet),
        SessionWord::Working => Some(SessionGroup::Working),
        SessionWord::Waiting if mine => Some(SessionGroup::YourTurn),
        SessionWord::Waiting => Some(SessionGroup::TheirTurn),
        SessionWord::TakenOver | SessionWord::Ended => None,
    }
}

closed_list! {
    /// A card on the Sessions screen: something the person can answer from the list.
    pub enum Card("session_card") {
        /// The person's own session stopped, or went quiet holding work: continue it.
        Stopped = "stopped", "Stopped",
        /// A teammate's session stopped and the person may take it over.
        TakeOver = "take_over", "Can be taken over",
        /// The session's plan is not approved yet.
        PlanToApprove = "plan_to_approve", "Plan to approve",
        /// Two versions of a project file were kept.
        TwoVersions = "two_versions", "Two versions",
        /// The core offers to share a project with a team.
        ShareOffer = "share_offer", "Share with the team?",
        /// The agent ended its turn and waits for the person.
        YourTurn = "your_turn", "Your turn",
    }
}

closed_list! {
    /// The one dot a session or a card shows on the Sessions screen, in the menu bar and in the
    /// list of agents: one colour each.
    pub enum Dot("session_dot") {
        /// Stopped: a usage limit, billing, an error, or paused by the person.
        Stopped = "stopped", "Stopped",
        /// Something waits for the person's answer: a plan, two versions of a file, an offer.
        NeedsAnswer = "needs_answer", "Needs an answer",
        /// The agent ended its turn.
        YourTurn = "your_turn", "Your turn",
        /// A turn runs.
        Working = "working", "Working",
        /// No news.
        Quiet = "quiet", "Quiet",
    }
}

/// The dot of a session's word; `None` for a closed session.
pub fn word_dot(word: SessionWord) -> Option<Dot> {
    match word {
        SessionWord::Stopped => Some(Dot::Stopped),
        SessionWord::Waiting => Some(Dot::YourTurn),
        SessionWord::Working => Some(Dot::Working),
        SessionWord::Quiet => Some(Dot::Quiet),
        SessionWord::TakenOver | SessionWord::Ended => None,
    }
}

impl Card {
    /// The card's dot: a card about a session's state takes the session's ([`word_dot`]);
    /// the others ask for an answer.
    pub fn dot(self, word: SessionWord) -> Option<Dot> {
        match self {
            Card::Stopped | Card::TakeOver | Card::YourTurn => word_dot(word),
            Card::PlanToApprove | Card::TwoVersions | Card::ShareOffer => Some(Dot::NeedsAnswer),
        }
    }
}

closed_list! {
    /// The words of putting a card aside: the quiet button on a card, and the line at the end
    /// of the list that shows the cards put aside again.
    pub enum AsideWord("aside_word") {
        /// On an offer, and on a plan to approve: the person answers later.
        NotNow = "not_now", "Not now",
        /// On a teammate's session the person may take over: they leave it to the teammate.
        LeaveIt = "leave_it", "Leave it",
        /// On a session that waits for the person's next message.
        Clear = "clear", "Clear",
        /// On a stopped session whose usage limit resets at a known time: aside until then
        /// ("Wait until 18:00", `stop::wait_until_label`).
        WaitUntil = "wait_until", "Wait until",
        /// Shows the cards put aside, at the end of the list.
        Show = "show", "Show",
        /// Hides them again.
        Hide = "hide", "Hide",
        /// On a card put aside: it goes back into the list.
        BringBack = "bring_back", "Bring back",
        /// Takes back the last answer given from a card, while it can be.
        Undo = "undo", "Undo",
    }
}

impl Card {
    /// The quiet button that puts this card aside; `None` for a card that stays until it is
    /// answered (a stopped session of the person's own, two versions of a file).
    pub fn aside_word(self) -> Option<AsideWord> {
        match self {
            Card::ShareOffer | Card::PlanToApprove => Some(AsideWord::NotNow),
            Card::TakeOver => Some(AsideWord::LeaveIt),
            Card::YourTurn => Some(AsideWord::Clear),
            Card::Stopped | Card::TwoVersions => None,
        }
    }

    /// Whether this card may be put aside: a card with its quiet word ([`Card::aside_word`]),
    /// or a stopped session of the person's own until a time (its usage limit's reset), never
    /// without one.
    pub fn may_put_aside(self, until: Option<Millis>) -> bool {
        self.aside_word().is_some() || (self == Card::Stopped && until.is_some())
    }
}

/// What a card is about, as the reader sees it now. A card put aside keeps the [`mark`] of
/// this; it comes back when the mark changes ([`still_aside`]).
///
/// [`mark`]: AsideSubject::mark
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsideSubject<'a> {
    /// A session: its word and the time of its last event.
    Session {
        word: SessionWord,
        last_event_at: Millis,
    },
    /// A project file: its head version, or for a plan the time it last changed.
    File { file: &'a str, version: i64 },
    /// A project: the team it is offered to.
    Project { team: Option<&'a str> },
}

impl AsideSubject<'_> {
    /// The mark kept with a card put aside: the same subject in the same state gives the same
    /// text.
    pub fn mark(&self) -> String {
        match self {
            AsideSubject::Session {
                word,
                last_event_at,
            } => format!("session:{}:{}", word.as_str(), last_event_at.0),
            AsideSubject::File { file, version } => format!("file:{file}:{version}"),
            AsideSubject::Project { team } => format!("project:{}", team.unwrap_or("")),
        }
    }
}

/// Whether a card put aside with `mark`, until `until` (`None`: until its subject changes), is
/// still aside: its subject's mark is still `mark_now` and `until` has not passed. The one place
/// that decides it; nothing is swept, a card that came back is simply no longer aside.
pub fn still_aside(mark: &str, until: Option<Millis>, mark_now: &str, now: Millis) -> bool {
    mark == mark_now && until.is_none_or(|u| u.is_after(now))
}

/// The line at the end of the list: "2 put aside".
pub fn aside_count(n: usize) -> String {
    format!("{n} put aside")
}

/// The line after a card was put aside: "Put aside: Fix the login page".
pub fn put_aside_line(title: &str) -> String {
    format!("Put aside: {title}")
}

/// The line while a share waits to be sent: "Sharing shop with Acme". Nothing is sent until
/// the time to undo it is over.
pub fn sharing_line(project: &str, team: &str) -> String {
    format!("Sharing {project} with {team}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_follow_the_word_and_who_may_answer() {
        use SessionGroup::*;
        use SessionWord as W;
        // (word, holds work, mine, may take over)
        assert_eq!(session_group(W::Stopped, true, true, false), Some(NeedsYou));
        assert_eq!(
            session_group(W::Stopped, false, true, false),
            Some(NeedsYou)
        );
        assert_eq!(session_group(W::Quiet, true, true, false), Some(NeedsYou));
        assert_eq!(session_group(W::Quiet, false, true, false), Some(Quiet));
        assert_eq!(session_group(W::Stopped, true, false, true), Some(NeedsYou));
        assert_eq!(session_group(W::Quiet, true, false, true), Some(NeedsYou));
        // A teammate's stop the person may not take over is theirs, not the person's.
        assert_eq!(
            session_group(W::Stopped, true, false, false),
            Some(TheirTurn)
        );
        assert_eq!(session_group(W::Quiet, true, false, false), Some(Quiet));
        assert_eq!(session_group(W::Working, true, false, false), Some(Working));
        assert_eq!(session_group(W::Waiting, true, true, false), Some(YourTurn));
        // A teammate's waiting session waits for its own person.
        assert_eq!(
            session_group(W::Waiting, true, false, true),
            Some(TheirTurn)
        );
        assert_eq!(word_label(W::Waiting, false), "Waiting for its person");
        assert_eq!(word_label(W::Waiting, true), "Your turn");
        assert_eq!(word_label(W::Stopped, false), W::Stopped.label());
        assert_eq!(session_group(W::Ended, true, true, false), None);
        assert_eq!(session_group(W::TakenOver, true, true, false), None);
        assert_eq!(Card::PlanToApprove.dot(W::Working), Some(Dot::NeedsAnswer));
        assert_eq!(Card::Stopped.dot(W::Quiet), Some(Dot::Quiet));
        assert_eq!(
            SessionGroup::ALL
                .iter()
                .map(|g| g.label())
                .collect::<Vec<_>>(),
            ["Needs you", "Your turn", "Working", "Their turn", "Quiet"]
        );
    }

    #[test]
    fn some_cards_may_be_put_aside_each_with_its_word() {
        assert_eq!(
            Card::ShareOffer.aside_word().map(|w| w.label()),
            Some("Not now")
        );
        assert_eq!(
            Card::TakeOver.aside_word().map(|w| w.label()),
            Some("Leave it")
        );
        assert_eq!(
            Card::YourTurn.aside_word().map(|w| w.label()),
            Some("Clear")
        );
        assert_eq!(
            Card::PlanToApprove.aside_word().map(|w| w.label()),
            Some("Not now")
        );
        assert_eq!(Card::Stopped.aside_word(), None);
        assert!(!Card::Stopped.may_put_aside(None));
        assert!(Card::Stopped.may_put_aside(Some(Millis(1))));
        assert!(Card::YourTurn.may_put_aside(None));
        assert!(!Card::TwoVersions.may_put_aside(Some(Millis(1))));
        assert_eq!(Card::TwoVersions.aside_word(), None);
        assert_eq!(aside_count(2), "2 put aside");
    }

    #[test]
    fn a_card_comes_back_when_its_subject_changes_or_its_time_passes() {
        let at = Millis(1_000);
        let waiting = AsideSubject::Session {
            word: SessionWord::Waiting,
            last_event_at: at,
        }
        .mark();
        assert_eq!(waiting, "session:waiting:1000");
        // The same state: still aside, for as long as nothing changes.
        assert!(still_aside(&waiting, None, &waiting, Millis(9_999_999)));
        // A new event, or another word: back.
        let later = AsideSubject::Session {
            word: SessionWord::Waiting,
            last_event_at: Millis(2_000),
        }
        .mark();
        assert!(!still_aside(&waiting, None, &later, at));
        let working = AsideSubject::Session {
            word: SessionWord::Working,
            last_event_at: at,
        }
        .mark();
        assert!(!still_aside(&waiting, None, &working, at));
        // A time: aside before it, back from it on.
        assert!(still_aside(
            &waiting,
            Some(Millis(5_000)),
            &waiting,
            Millis(4_999)
        ));
        assert!(!still_aside(
            &waiting,
            Some(Millis(5_000)),
            &waiting,
            Millis(5_000)
        ));
        // A file's new version, a project offered to another team.
        let v1 = AsideSubject::File {
            file: "f",
            version: 1,
        }
        .mark();
        let v2 = AsideSubject::File {
            file: "f",
            version: 2,
        }
        .mark();
        assert!(!still_aside(&v1, None, &v2, at));
        let acme = AsideSubject::Project { team: Some("acme") }.mark();
        let other = AsideSubject::Project {
            team: Some("other"),
        }
        .mark();
        assert!(still_aside(&acme, None, &acme, at));
        assert!(!still_aside(&acme, None, &other, at));
    }
}
