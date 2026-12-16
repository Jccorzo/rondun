//! What the Sessions screen asks of the person who looks at it: the group a session sits in,
//! and the kind of card that asks for an answer. The desktop app draws these; it never decides
//! a group or a card itself.

use crate::closed_list;
use crate::session::SessionWord;

closed_list! {
    /// The groups of the Sessions screen, in the order they show.
    pub enum SessionGroup("session_group") {
        /// Stopped, or quiet while it holds work, and the person may answer it.
        NeedsYou = "needs_you", "Needs you",
        /// The agent ended its turn and waits for the next message.
        YourTurn = "your_turn", "Your turn",
        /// A turn runs.
        Working = "working", "Working",
        /// No news, and nothing for the person to do.
        Quiet = "quiet", "Quiet",
    }
}

/// The group of a live session for the person who looks; `None` for a closed one (History).
///
/// `holds_work`: the session holds an item. `answerable`: the session is the person's own, or
/// the core allows them to take it over (`Action::TakeOver`). A teammate's stopped session the
/// person may not take over is not theirs to answer: it sits under Quiet, with its own word.
pub fn session_group(
    word: SessionWord,
    holds_work: bool,
    answerable: bool,
) -> Option<SessionGroup> {
    match word {
        SessionWord::Stopped if answerable => Some(SessionGroup::NeedsYou),
        SessionWord::Quiet if holds_work && answerable => Some(SessionGroup::NeedsYou),
        SessionWord::Stopped | SessionWord::Quiet => Some(SessionGroup::Quiet),
        SessionWord::Working => Some(SessionGroup::Working),
        SessionWord::Waiting => Some(SessionGroup::YourTurn),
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
    use crate::ClosedList;

    #[test]
    fn groups_follow_the_word_and_who_may_answer() {
        use SessionGroup::*;
        use SessionWord as W;
        assert_eq!(session_group(W::Stopped, true, true), Some(NeedsYou));
        assert_eq!(session_group(W::Stopped, false, true), Some(NeedsYou));
        assert_eq!(session_group(W::Quiet, true, true), Some(NeedsYou));
        assert_eq!(session_group(W::Quiet, false, true), Some(Quiet));
        // A teammate's stop the person may not take over is not theirs to answer.
        assert_eq!(session_group(W::Stopped, true, false), Some(Quiet));
        assert_eq!(session_group(W::Quiet, true, false), Some(Quiet));
        assert_eq!(session_group(W::Working, true, false), Some(Working));
        assert_eq!(session_group(W::Waiting, true, true), Some(YourTurn));
        assert_eq!(session_group(W::Ended, true, true), None);
        assert_eq!(session_group(W::TakenOver, true, true), None);
        assert_eq!(Card::PlanToApprove.dot(W::Working), Some(Dot::NeedsAnswer));
        assert_eq!(Card::Stopped.dot(W::Quiet), Some(Dot::Quiet));
        assert_eq!(
            SessionGroup::ALL
                .iter()
                .map(|g| g.label())
                .collect::<Vec<_>>(),
            ["Needs you", "Your turn", "Working", "Quiet"]
        );
    }
}
