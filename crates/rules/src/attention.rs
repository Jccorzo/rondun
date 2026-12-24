//! What the Sessions screen asks of the person who looks at it: the group a session sits in,
//! the kind of card that asks for an answer, and which cards may be put aside and when one comes
//! back. The desktop app draws these; it never decides a group, a card or an aside itself.

use crate::session::{Agent, PauseReason, SessionWord};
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
        /// A teammate's session that its own person paused (`PauseReason::Person`, whose
        /// label "paused by you" is true only for that person).
        PausedByPerson = "paused_by_person", "Stopped: paused by its person",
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

/// A session's word with why it stopped, for the person who looks: "Working", "Waiting for its
/// person", "Stopped: usage limit", "Stopped: paused by you" for the person's own session, and
/// "Stopped: paused by its person" ([`OthersWord::PausedByPerson`]) for a teammate's. `pause`:
/// the session's pause reason, shown only with the word `stopped`. The desktop and the web both
/// show this, so neither builds the sentence itself.
pub fn status_label(word: SessionWord, pause: Option<PauseReason>, mine: bool) -> String {
    match (word, pause) {
        (SessionWord::Stopped, Some(PauseReason::Person)) if !mine => {
            OthersWord::PausedByPerson.label().to_owned()
        }
        (SessionWord::Stopped, Some(reason)) => format!("{}: {}", word.label(), reason.label()),
        _ => word_label(word, mine).to_owned(),
    }
}

/// The group of a live session for the person who looks; `None` for a closed one (History).
///
/// `holds_work`: the session holds an item. `mine`: the session is the person's own (or runs
/// for nobody). `may_take_over`: the core allows them to take it over (`Action::TakeOver`).
/// A teammate's session that waits for its own person, or that stopped and the person may not
/// take over, is their turn, not the person's.
///
/// `continued`: the person linked it to the session its work went on in, and the link is current
/// (`session_link::is_current`). It asks for nothing any more, whatever its word.
pub fn session_group(
    word: SessionWord,
    holds_work: bool,
    mine: bool,
    may_take_over: bool,
    continued: bool,
) -> Option<SessionGroup> {
    if continued {
        return None;
    }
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
        /// A repository new on this machine is one that a team of the person has already
        /// (`moves::NewRepositoryStep::AskTeam`): work on it in that team, or keep it on this
        /// machine. Asked once per repository; its answers are [`TeamCopyAnswer`].
        TeamHasIt = "team_has_it", "One of your teams has this repository",
    }
}

closed_list! {
    /// The answers of [`Card::TeamHasIt`]. The person's answer is kept on the machine with the
    /// repository; once answered, the card is not asked again.
    pub enum TeamCopyAnswer("team_copy_answer") {
        /// Join the team's copy ([`work_in_team_label`] names the team on the button). The
        /// repository joins that team; its past on this machine stays here.
        Team = "team", "Work on it in the team",
        /// The repository stays on this machine only; it does not go to the workspace either.
        Machine = "machine", "Keep on this machine",
    }
}

/// The question of [`Card::TeamHasIt`]: "Work on it in Acme?". When more than one team of the
/// person has the repository, the card names the first of them by name; the person can join
/// another from the repository's menu.
pub fn team_copy_question(team: &str) -> String {
    crate::words::fill(TEAM_COPY_QUESTION, &[("team", team)])
}

/// The text of [`team_copy_question`].
pub const TEAM_COPY_QUESTION: &str = "Work on it in {team}?";

/// The button of [`TeamCopyAnswer::Team`]: "Work on it in Acme".
pub fn work_in_team_label(team: &str) -> String {
    crate::words::fill(WORK_IN_TEAM, &[("team", team)])
}

/// The text of [`work_in_team_label`].
pub const WORK_IN_TEAM: &str = "Work on it in {team}";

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
            Card::PlanToApprove | Card::TwoVersions | Card::ShareOffer | Card::TeamHasIt => {
                Some(Dot::NeedsAnswer)
            }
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
            Card::ShareOffer | Card::PlanToApprove | Card::TeamHasIt => Some(AsideWord::NotNow),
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
    /// A repository of [`Card::TeamHasIt`]: the team it names. The aside's subject is the
    /// repository's id; the card comes back when another team is named.
    Repository { team: &'a str },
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
            AsideSubject::Repository { team } => format!("repository:{team}"),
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

// ---- Asking another provider to review a session's work ----

/// Where "Ask <provider> to review" may show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewSpot {
    /// On a session's card in the list.
    Card,
    /// In the pane of the session selected in the list.
    Pane,
}

/// Whether a session whose card is `card` (`None`: it shows no card) offers a review at `spot`:
/// the card of a session that waits for the person's next message, and the pane of a session
/// of the person's own that waits for them or stopped. A teammate's session never does.
pub fn offers_review(card: Option<Card>, spot: ReviewSpot) -> bool {
    match spot {
        ReviewSpot::Card => card == Some(Card::YourTurn),
        ReviewSpot::Pane => matches!(card, Some(Card::YourTurn | Card::Stopped)),
    }
}

/// The providers that may review a session of `own`: the ones ready on this machine, in the
/// order given, without `own` and without repeats.
pub fn reviewers(own: Option<Agent>, ready: impl IntoIterator<Item = Agent>) -> Vec<Agent> {
    let mut out: Vec<Agent> = Vec::new();
    for a in ready {
        if a.can_launch() && Some(a) != own && !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// The button: "Ask Codex to review".
pub fn review_label(reviewer: Agent) -> String {
    format!("Ask {} to review", reviewer.label())
}

/// The first line of the brief, which also names the review session: "Review: Fix the login
/// page".
pub fn review_title(title: &str) -> String {
    match title.trim() {
        "" => "Review of a session's work".to_owned(),
        t => format!("Review: {t}"),
    }
}

/// Where the brief points the reviewer for the plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewPlan<'a> {
    /// The plan the session keeps as a file, at this path.
    Live(&'a str),
    /// A copy of the plan saved with the checkpoint, at this path.
    Copy(&'a str),
    /// The session has no plan.
    None,
}

/// What the brief of a review is made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewBrief<'a> {
    /// The session's title.
    pub title: &'a str,
    /// The provider that did the work, as people read it ("Claude Code").
    pub own: &'a str,
    /// The path of the summary of the work, from the folder.
    pub summary: &'a str,
    pub plan: ReviewPlan<'a>,
    /// The project file the findings go in (`reviews/<date>-<name>.md`).
    pub file: &'a str,
    /// Whether the reviewer was started in a mode that cannot edit files. When not, the brief
    /// says so and asks it to keep to reading.
    pub read_only: bool,
    /// The words every agent gets about saving documents (`api::mcp::instructions::SAVE`).
    pub save: &'a str,
}

/// The brief a reviewer starts with. Its first line is [`review_title`].
pub fn review_brief(b: &ReviewBrief<'_>) -> String {
    let plan = match b.plan {
        ReviewPlan::Live(p) => format!(" Then read the plan at `{p}`."),
        ReviewPlan::Copy(p) => format!(" Then read the plan in `{p}`."),
        ReviewPlan::None => " The session had no plan.".to_owned(),
    };
    let read_only = if b.read_only {
        ""
    } else {
        " rondun could not start you in a mode that cannot edit, so keep to reading yourself."
    };
    format!(
        "{title}\n\n\
You are asked to review the work {own} did in this folder. Read `{summary}` first.{plan} Then read the files it changed, as they are now in this folder.\n\n\
Do not edit, create or delete any file in this repository, and do not commit.{read_only}\n\n\
Write what you find as the project file `{file}` with sync_file_write: the most serious first, each with its file and line, what is wrong and why. If you find nothing wrong, say so in that file.\n\n\
{save}",
        title = review_title(b.title),
        own = b.own,
        summary = b.summary,
        file = b.file,
        save = b.save,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_follow_the_word_and_who_may_answer() {
        use SessionGroup::*;
        use SessionWord as W;
        // (word, holds work, mine, may take over)
        assert_eq!(
            session_group(W::Stopped, true, true, false, false),
            Some(NeedsYou)
        );
        assert_eq!(
            session_group(W::Stopped, false, true, false, false),
            Some(NeedsYou)
        );
        assert_eq!(
            session_group(W::Quiet, true, true, false, false),
            Some(NeedsYou)
        );
        assert_eq!(
            session_group(W::Quiet, false, true, false, false),
            Some(Quiet)
        );
        assert_eq!(
            session_group(W::Stopped, true, false, true, false),
            Some(NeedsYou)
        );
        assert_eq!(
            session_group(W::Quiet, true, false, true, false),
            Some(NeedsYou)
        );
        // A teammate's stop the person may not take over is theirs, not the person's.
        assert_eq!(
            session_group(W::Stopped, true, false, false, false),
            Some(TheirTurn)
        );
        assert_eq!(
            session_group(W::Quiet, true, false, false, false),
            Some(Quiet)
        );
        assert_eq!(
            session_group(W::Working, true, false, false, false),
            Some(Working)
        );
        assert_eq!(
            session_group(W::Waiting, true, true, false, false),
            Some(YourTurn)
        );
        // A teammate's waiting session waits for its own person.
        assert_eq!(
            session_group(W::Waiting, true, false, true, false),
            Some(TheirTurn)
        );
        // Linked to the session its work went on in: nothing to ask, whatever the word.
        for &word in SessionWord::ALL {
            assert_eq!(session_group(word, true, true, true, true), None);
        }
        assert_eq!(word_label(W::Waiting, false), "Waiting for its person");
        assert_eq!(word_label(W::Waiting, true), "Your turn");
        assert_eq!(word_label(W::Stopped, false), W::Stopped.label());
        let person = Some(PauseReason::Person);
        assert_eq!(
            status_label(W::Stopped, person, true),
            "Stopped: paused by you"
        );
        assert_eq!(
            status_label(W::Stopped, person, false),
            "Stopped: paused by its person"
        );
        assert_eq!(
            status_label(W::Stopped, Some(PauseReason::RateLimit), false),
            "Stopped: usage limit"
        );
        assert_eq!(status_label(W::Stopped, None, false), "Stopped");
        assert_eq!(
            status_label(W::Waiting, None, false),
            "Waiting for its person"
        );
        assert_eq!(status_label(W::Working, person, false), "Working");
        assert_eq!(session_group(W::Ended, true, true, false, false), None);
        assert_eq!(session_group(W::TakenOver, true, true, false, false), None);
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
        assert_eq!(
            Card::TeamHasIt.aside_word().map(|w| w.label()),
            Some("Not now")
        );
        assert_eq!(
            Card::TeamHasIt.dot(SessionWord::Quiet),
            Some(Dot::NeedsAnswer)
        );
        assert_eq!(team_copy_question("Acme"), "Work on it in Acme?");
        assert_eq!(work_in_team_label("Acme"), "Work on it in Acme");
        assert_eq!(TeamCopyAnswer::Machine.label(), "Keep on this machine");
        let acme = AsideSubject::Repository { team: "acme" }.mark();
        assert_eq!(acme, "repository:acme");
        let other = AsideSubject::Repository { team: "other" }.mark();
        assert!(!still_aside(&acme, None, &other, Millis(0)));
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
    #[test]
    fn a_review_is_offered_on_your_turn_and_in_the_pane_of_a_stopped_session() {
        let (on_card, in_pane) = (ReviewSpot::Card, ReviewSpot::Pane);
        assert!(offers_review(Some(Card::YourTurn), on_card));
        assert!(offers_review(Some(Card::YourTurn), in_pane));
        assert!(offers_review(Some(Card::Stopped), in_pane));
        assert!(!offers_review(Some(Card::Stopped), on_card));
        for card in [
            Some(Card::TakeOver),
            Some(Card::PlanToApprove),
            Some(Card::TwoVersions),
            Some(Card::ShareOffer),
            Some(Card::TeamHasIt),
            None,
        ] {
            assert!(!offers_review(card, on_card), "{card:?}");
            assert!(!offers_review(card, in_pane), "{card:?}");
        }
    }

    #[test]
    fn a_session_is_reviewed_by_another_ready_provider_in_plain_words() {
        let ready = [Agent::Codex, Agent::ClaudeCode, Agent::Codex, Agent::Cursor];
        assert_eq!(
            reviewers(Some(Agent::ClaudeCode), ready),
            vec![Agent::Codex, Agent::Cursor]
        );
        assert_eq!(
            reviewers(Some(Agent::ClaudeCode), [Agent::ClaudeCode]),
            vec![]
        );
        assert_eq!(review_label(Agent::Codex), "Ask Codex to review");
        assert_eq!(review_label(Agent::Cursor), "Ask Grok Build to review");
        assert_eq!(
            review_title(" Fix the login page "),
            "Review: Fix the login page"
        );
        assert_eq!(review_title(""), "Review of a session's work");
    }

    #[test]
    fn the_brief_says_what_to_read_what_not_to_touch_and_where_to_write() {
        let mut b = ReviewBrief {
            title: "Fix the login page",
            own: "Claude Code",
            summary: ".rondun/review/summary.md",
            plan: ReviewPlan::Copy(".rondun/review/plan.md"),
            file: "reviews/2026-12-16-fix-the-login-page.md",
            read_only: true,
            save: "Save anything you write.",
        };
        let text = review_brief(&b);
        assert!(text.starts_with("Review: Fix the login page\n\n"), "{text}");
        assert!(text.contains("the work Claude Code did in this folder"));
        assert!(text.contains("Read `.rondun/review/summary.md` first."));
        assert!(text.contains("read the plan in `.rondun/review/plan.md`"));
        assert!(text.contains("Do not edit, create or delete any file in this repository"));
        assert!(text.contains("`reviews/2026-12-16-fix-the-login-page.md` with sync_file_write"));
        assert!(text.contains("the most serious first, each with its file and line"));
        assert!(text.ends_with("Save anything you write."));
        assert!(!text.contains("could not start you"));
        b.plan = ReviewPlan::None;
        b.read_only = false;
        let text = review_brief(&b);
        assert!(text.contains("The session had no plan."));
        assert!(text.contains("rondun could not start you in a mode that cannot edit"));
    }
}
