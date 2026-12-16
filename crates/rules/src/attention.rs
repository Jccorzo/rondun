//! What the Sessions screen asks of the person who looks at it: the group a session sits in,
//! and the kind of card that asks for an answer. The desktop app draws these; it never decides
//! a group or a card itself.

use crate::session::SessionWord;
use crate::{ClosedList, closed_list};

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
}
