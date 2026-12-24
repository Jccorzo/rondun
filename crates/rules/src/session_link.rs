//! Session links: the person says that work which stopped in one conversation went on in another
//! one that rondun didn't start.
//!
//! A link is history. It starts nothing, stops nothing, and moves no claim: that is a takeover
//! (`crate::takeover`). What the person said about a pair is kept in one word ([`LinkState`]);
//! whether the work is still there is worked out on read ([`is_current`]).
//!
//! A session's **mark** is its last event that shows work ([`moves_mark`]): a number that grows
//! with time and comes from one clock for every tool on the machine. A link and a dismissed
//! suggestion belong to one mark of the session that stopped. So opening an old conversation
//! just to read it changes neither, and working in it again ends both.
//!
//! The marks of two machines don't compare. Between them, and on the server, a mark is the time
//! of that work in milliseconds, by the clock of the machine it happened on.

use crate::session::{Agent, SessionMove, SessionState, SessionWord};
use crate::words::fill;
use crate::{ClosedList, Code, Millis, Refusal, closed_list};

/// Work counts for a suggestion when it happened at most this long after the other session
/// stopped. The person can link sessions by hand after that.
pub const SUGGEST_WITHIN: Millis = Millis(24 * 60 * 60 * 1000);

/// A session that stopped longer ago than this is not asked about any more.
pub const SUGGEST_UNTIL: Millis = Millis(7 * 24 * 60 * 60 * 1000);

/// Whether a session's move is work, so its mark goes to this event. The event that makes the
/// session sets it too, unless the conversation ran before: then it keeps its earlier mark, so
/// one opened again only to read it did no work.
///
/// Only a prompt and the use of tools are work. Opening or closing the conversation is not. Nor
/// is a failure: OpenCode tries again by itself during a limit, and Claude Code's missed limit is
/// noted when its window closes. Nor is a turn that ends: what it did came before.
pub fn moves_mark(mv: Option<SessionMove>) -> bool {
    mv == Some(SessionMove::Activity)
}

closed_list! {
    /// What the person said about a pair of sessions, for one mark of the one that stopped. Each
    /// may follow the other or be said again, so there is no move to refuse: taking a link back
    /// is `dismissed`, and rondun doesn't ask about that pair again.
    pub enum LinkState("link_state") {
        /// The work went on there.
        Linked = "linked", "Linked",
        /// It did not.
        Dismissed = "dismissed", "Dismissed",
    }
}

/// How long the team's board lists what the person said about a pair. A link whose source is
/// still open is listed as long as it is open. The machine it was said on keeps it with its
/// sessions.
pub const LISTED_FOR: Millis = Millis(30 * 24 * 60 * 60 * 1000);

/// Whether what a person says now about a pair counts: they said nothing before, or not later
/// than this. A decision may arrive late, from a machine that was offline.
pub fn said_wins(kept: Option<Millis>, said: Millis) -> bool {
    kept.is_none_or(|kept| !kept.is_after(said))
}

/// Whether a link still says where the work of its source is: no takeover continued the source
/// (`taken_over`), and it did no work after the other session's (`to_mark`: that session's mark
/// when the person linked them). An event of the source from before that, applied late, changes
/// nothing.
///
/// Links that are current never form a circle: along them the marks only grow.
pub fn is_current(taken_over: bool, source_mark: i64, to_mark: i64) -> bool {
    !taken_over && source_mark < to_mark
}

/// Whether a prompt ends a stop the person may link later: the conversation had stopped in the
/// middle of something, or was closed and is opened again (`reopened`). A turn that had ended is
/// none, or every message to a session would end one.
pub fn ends_a_stop(state: SessionState, word: SessionWord, reopened: bool) -> bool {
    reopened || stopped_in_the_middle(state, word)
}

/// A limit, an error, a pause, or silence during a turn.
fn stopped_in_the_middle(state: SessionState, word: SessionWord) -> bool {
    matches!(state, SessionState::Paused | SessionState::Working)
        && matches!(word, SessionWord::Stopped | SessionWord::Quiet)
}

/// One end of a link, as the write has it. The two may be in two repositories, and on two of the
/// person's machines.
#[derive(Clone, Copy, Debug)]
pub struct End<'a> {
    pub session: &'a str,
    pub machine: &'a str,
    pub agent: Agent,
    /// The tool's own id of the conversation.
    pub conversation: &'a str,
    /// A conversation another one started (a subagent): its work is its parent's.
    pub is_child: bool,
    pub mark: i64,
}

/// Whether these two sessions could be linked at all, whatever happened in them.
pub fn may_pair(from: &End<'_>, to: &End<'_>) -> Result<(), Refusal> {
    let refuse = |message| Err(Refusal::with_message(Code::BadInput, message));
    if from.session == to.session
        || (from.machine == to.machine
            && from.agent == to.agent
            && from.conversation == to.conversation)
    {
        return refuse("This is the same conversation.");
    }
    if from.is_child || to.is_child {
        return refuse("A subagent's work belongs to the session that started it.");
    }
    Ok(())
}

/// Whether the person may link `from` to `to`, whatever the word of either: nothing tells rondun
/// that a person interrupted a tool, so the source may still read as working.
///
/// `seen`: the source has the mark the person saw.
/// `taken_over`: rondun continued it already. `linked_to`: the tool its current link names.
pub fn may_link(
    from: &End<'_>,
    to: &End<'_>,
    seen: bool,
    taken_over: bool,
    linked_to: Option<Agent>,
) -> Result<(), Refusal> {
    may_pair(from, to)?;
    if taken_over {
        return Err(Refusal::with_message(
            Code::WrongState,
            "Another session already continues this one.",
        ));
    }
    if !seen {
        return Err(Refusal::with_message(
            Code::Stale,
            "This session worked again since you looked. Nothing was linked.",
        ));
    }
    not_linked_yet(linked_to)?;
    if to.mark <= from.mark {
        return Err(Refusal::with_message(
            Code::WrongState,
            "That session did no work after this one stopped.",
        ));
    }
    Ok(())
}

/// Whether the person may link a stop that `from` has worked past since. Such a link is history
/// from the start. `linked_to`: the tool that stop is linked to already.
pub fn may_link_earlier(
    from: &End<'_>,
    to: &End<'_>,
    linked_to: Option<Agent>,
) -> Result<(), Refusal> {
    may_pair(from, to)?;
    not_linked_yet(linked_to)
}

fn not_linked_yet(linked_to: Option<Agent>) -> Result<(), Refusal> {
    let Some(agent) = linked_to else {
        return Ok(());
    };
    Err(Refusal::with_message(
        Code::WrongState,
        format!(
            "This session is already linked to one in {}. Remove that link first.",
            agent.label()
        ),
    ))
}

closed_list! {
    /// Why rondun asks whether work went on in another session, the strongest reason first. It is
    /// worked out when it is read and never kept.
    pub enum LinkReason("link_reason") {
        /// The work came from that session before, and it worked again.
        Returned = "returned", "Worked again",
        /// It wrote the plan, or was given the plan and then edited files.
        SamePlan = "same_plan", "Worked on the same plan",
        /// It claimed the same work item.
        SameItem = "same_item", "Took the same work item",
    }
}

impl LinkReason {
    /// The line under the question: what `agent` did that makes rondun ask.
    pub fn line(self, agent: Agent) -> String {
        let did = match self {
            LinkReason::Returned => "worked again",
            LinkReason::SamePlan => "worked on the same plan",
            LinkReason::SameItem => "took the same work item",
        };
        format!("{} {did} after this session stopped.", agent.label())
    }
}

/// Whether rondun may ask where a session's work went: it stopped in the middle of something
/// (a limit, an error, a pause, or silence during a turn), and not too long ago. A session whose
/// turn ended is the person's to answer; they can still link it by hand. So is one that was
/// closed and opened again only to read it: its last work is from before it started.
pub fn may_ask(
    state: SessionState,
    word: SessionWord,
    started_at: Millis,
    worked_at: Millis,
    now: Millis,
) -> bool {
    stopped_in_the_middle(state, word)
        && !started_at.is_after(worked_at)
        && (worked_at + SUGGEST_UNTIL).is_after(now)
}

/// What another session did after the source's last work. Only things a hook saw; never a guess
/// from a title, a branch or the files both edited.
#[derive(Clone, Copy, Debug, Default)]
pub struct After {
    /// A person watches it.
    pub attended: bool,
    /// Whether both work in the same checkout folder; `None` when one of them isn't known, and
    /// for two repositories of one project.
    pub same_folder: Option<bool>,
    /// A link says the source's work came from this session's conversation.
    pub came_from: bool,
    /// Its first work.
    pub worked_at: Option<Millis>,
    /// When it wrote the source's plan file.
    pub wrote_plan_at: Option<Millis>,
    /// When it was given the source's plan: a prompt names the file, or it read the file. What
    /// rondun's own briefing names doesn't count.
    pub given_plan_at: Option<Millis>,
    /// The last time it edited a file of the repository. Project files don't count: a review of
    /// the plan is written there.
    pub edited_at: Option<Millis>,
    /// When it claimed the item the source held last.
    pub claimed_item_at: Option<Millis>,
}

/// Whether to ask about this other session, and why, with the time of what it did. `None`: not
/// enough to ask.
pub fn suggest(stopped_at: Millis, after: &After) -> Option<(LinkReason, Millis)> {
    if !after.attended || after.same_folder == Some(false) {
        return None;
    }
    let in_time =
        |at: &Millis| at.is_after(stopped_at) && !at.is_after(stopped_at + SUGGEST_WITHIN);
    if after.came_from
        && let Some(at) = after.worked_at.filter(in_time)
    {
        return Some((LinkReason::Returned, at));
    }
    if let Some(at) = after.wrote_plan_at.filter(in_time) {
        return Some((LinkReason::SamePlan, at));
    }
    if after.same_folder == Some(true)
        && let Some(given) = after.given_plan_at.filter(in_time)
        && after.edited_at.is_some_and(|at| !given.is_after(at))
    {
        return Some((LinkReason::SamePlan, given));
    }
    let item = after.claimed_item_at.filter(in_time)?;
    Some((LinkReason::SameItem, item))
}

/// What ties a session to a plan, for [`plan_worked_on`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Traced {
    /// It wrote the plan's file.
    Wrote,
    /// A message of its person named this many plans.
    Named(usize),
    /// It read the plan's file.
    Read,
    /// rondun named the plan to it when it started.
    Briefed,
}

/// One thing that ties a session to a plan, and when.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trace {
    pub what: Traced,
    pub at: Millis,
}

/// Which of these traces says the plan that a session works on: the newest of a plan it wrote and
/// a message that named exactly one. Only without any of these the plan it read last: who works on
/// a plan reads others, the ones it waits for too. Of two at one moment, the first given.
pub fn plan_worked_on(traces: &[Trace]) -> Option<usize> {
    let newest = |counts: fn(Traced) -> bool| {
        traces
            .iter()
            .enumerate()
            .filter(|(_, t)| counts(t.what))
            .min_by_key(|(_, t)| std::cmp::Reverse(t.at))
            .map(|(i, _)| i)
    };
    newest(|what| matches!(what, Traced::Wrote | Traced::Named(1)))
        .or_else(|| newest(|what| what == Traced::Read))
}

/// A session of a plan, for [`plan_session`] and [`plan_turns`].
#[derive(Clone, Copy, Debug)]
pub struct PlanSession<'a> {
    pub session: &'a str,
    pub open: bool,
    pub word: SessionWord,
    /// It did more than read the plan: the plan was saved from it, or it wrote the plan's file
    /// or edited files.
    pub worked: bool,
    /// Its work is somewhere else now: a current link leaves it, or a takeover continued it.
    pub moved_on: bool,
    pub started_at: Millis,
    pub last_event_at: Millis,
}

/// Work that moved from one session of a plan to another: a link, at the time of its source's
/// last work, or an accepted takeover.
#[derive(Clone, Copy, Debug)]
pub struct Moved<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub at: Millis,
}

/// The session that works on a plan now, or did last: an open one before an ended one, then the
/// newest event. Once the work moved, one that only read the plan doesn't stand in for the
/// sessions it moved between, unless all of those ended or went quiet; of two at work, the one
/// it moved to last.
pub fn plan_session<'a>(sessions: &[PlanSession<'a>], moves: &[Moved<'a>]) -> Option<&'a str> {
    let has_it = sessions
        .iter()
        .any(|s| s.open && !s.moved_on && s.word != SessionWord::Quiet && is_in(moves, s.session));
    let key = |s: &PlanSession<'a>| {
        let moved = is_in(moves, s.session);
        let live = moved && matches!(s.word, SessionWord::Working | SessionWord::Waiting);
        let arrived = moves
            .iter()
            .filter(|m| live && m.to == s.session)
            .map(|m| m.at)
            .max();
        (
            moves.is_empty() || moved || s.worked || (s.open && !has_it),
            !s.moved_on,
            s.open,
            live,
            arrived,
            s.last_event_at,
            s.session,
        )
    };
    sessions.iter().max_by_key(|s| key(s)).map(|s| s.session)
}

/// Whether work moved to or from this session.
fn is_in(moves: &[Moved<'_>], session: &str) -> bool {
    moves.iter().any(|m| m.from == session || m.to == session)
}

/// The turns of a plan, in order: which session had the work, and since when. Empty when the
/// work never moved. A session that worked on it with no link or takeover has a turn from its
/// start. The last turn is [`plan_session`]'s, so a person who went back to the first
/// conversation sees it twice; one that only read the plan has none.
pub fn plan_turns<'a>(sessions: &[PlanSession<'a>], moves: &[Moved<'a>]) -> Vec<(&'a str, Millis)> {
    let find = |id: &str| sessions.iter().find(|s| s.session == id);
    let mut moves: Vec<Moved<'a>> = moves
        .iter()
        .filter(|m| find(m.from).is_some() && find(m.to).is_some())
        .copied()
        .collect();
    if moves.is_empty() {
        return Vec::new();
    }
    moves.sort_by_key(|m| (m.at, m.to));
    let arrived = |id: &str| moves.iter().find(|m| m.to == id).map(|m| m.at);
    let mut turns: Vec<(&'a str, Millis)> = Vec::new();
    for s in sessions {
        // Where the work began: a session it left before it ever arrived there. Two may have
        // gone on in one session, so each stands before that session's first turn.
        let Some(left) = moves.iter().find(|m| m.from == s.session) else {
            continue;
        };
        if arrived(s.session).is_none_or(|at| !left.at.is_after(at)) {
            let next = arrived(left.to).unwrap_or(left.at);
            turns.push((s.session, s.started_at.min(left.at).min(next)));
        }
    }
    for (i, m) in moves.iter().enumerate() {
        // It had handed the work on before, and nothing says how it came back: the person just
        // went on there again.
        let before = &moves[..i];
        let left = before.iter().rposition(|x| x.from == m.from);
        if left.is_some_and(|at| before[at..].iter().all(|x| x.to != m.from)) {
            turns.push((m.from, m.at));
        }
        turns.push((m.to, m.at));
    }
    turns.sort_by_key(|(_, at)| *at);
    let last = turns.last().map_or(Millis::ZERO, |(_, at)| *at);
    let now = plan_session(sessions, &moves).and_then(find);
    if let Some(s) = now
        && turns.last().is_some_and(|(id, _)| *id != s.session)
    {
        if is_in(&moves, s.session) {
            turns.push((s.session, s.last_event_at.max(last)));
        } else if s.worked {
            turns.push((s.session, s.started_at.max(last)));
        }
    }
    let last = turns.last().map_or(Millis::ZERO, |(_, at)| *at);
    let before = sessions
        .iter()
        .filter(|s| s.worked && !is_in(&moves, s.session) && last.is_after(s.started_at));
    let before: Vec<_> = before.map(|s| (s.session, s.started_at)).collect();
    if let Some(now) = turns.pop() {
        let seen = |s: &(&str, Millis)| s.0 != now.0;
        turns.extend(before.into_iter().filter(seen));
        turns.sort_by_key(|(_, at)| *at);
        turns.push(now);
    }
    turns.dedup_by(|b, a| a.0 == b.0);
    turns
}

/// The heading of the picker and the button that opens it.
pub const LINK_EXISTING: &str = "Link existing session";
/// The button that makes a link.
pub const LINK_SESSIONS: &str = "Link sessions";
/// The button that opens the picker from a suggestion with one session, and with several.
pub const CHOOSE_ANOTHER: &str = "Choose another session";
pub const CHOOSE_ONE: &str = "Choose session";
/// The button that puts a suggestion away: rondun doesn't ask about that pair again until the
/// session works and stops once more.
pub const DISMISS: &str = "Dismiss";
/// The question when several sessions fit; none is chosen for the person.
pub const ASK_WHICH: &str = "Where did you continue?";
/// What a link does, said where the person makes one.
pub const WHAT_A_LINK_DOES: &str = "This links the history only. Nothing is started or stopped, and work ownership stays the same.";
/// Said beside it for a team's repository.
pub const TEAM_SEES_IT: &str = "Your team sees the link too, where it sees both sessions.";
/// Said for a pair the team server doesn't get: one of the two sessions is only on this machine.
pub const ONLY_HERE: &str =
    "Only this computer shows this link: one of the two sessions is not in a team.";
/// The headings of the picker's lists. The second one is for the stops the session has worked
/// past since.
pub const WENT_ON_IN: &str = "Continued in";
pub const WENT_ON_BEFORE: &str = "Continued in, before you came back";
pub const CAME_FROM: &str = "Continued from";
/// Before the choice of the plan that goes with the link, when the session worked on several.
pub const WHICH_PLAN: &str = "Plan";
/// Under a source whose link is current, before the button that opens the other session.
pub const OPEN_IT: &str = "Open that session";
/// The picker with nothing to show.
pub const NOTHING_TO_LINK: &str = "There is no other session here to link yet.";
/// The undo line after a link was made.
pub const LINKED: &str = "Sessions linked.";

/// The sentences of [`continued_in`] and [`continued_from`]; the second of each is for another
/// conversation of the same tool.
pub const CONTINUED_IN: &str = "Continued in {tool}";
pub const CONTINUED_IN_ANOTHER: &str = "Continued in another {tool} conversation";
pub const CONTINUED_FROM: &str = "Continued from {tool}";
pub const CONTINUED_FROM_ANOTHER: &str = "Continued from another {tool} conversation";

/// `Continued in Codex`: the source's word while its link is current, and its line in history.
pub fn continued_in(agent: Agent, this: Agent) -> String {
    let text = if agent == this {
        CONTINUED_IN_ANOTHER
    } else {
        CONTINUED_IN
    };
    fill(text, &[("tool", agent.label())])
}

/// `Continued from Claude Code`: the line on the session the work went to.
pub fn continued_from(agent: Agent, this: Agent) -> String {
    let text = if agent == this {
        CONTINUED_FROM_ANOTHER
    } else {
        CONTINUED_FROM
    };
    fill(text, &[("tool", agent.label())])
}

/// The question on a session that stopped, when one other session fits.
pub fn ask(agent: Agent, this: Agent, reason: Option<LinkReason>) -> String {
    match reason {
        Some(LinkReason::Returned) => format!("Did you go back to {}?", agent.label()),
        _ if agent == this => format!(
            "Did you continue in another {} conversation?",
            agent.label()
        ),
        _ => format!("Did you continue in {}?", agent.label()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{HookEvent, PauseReason, hook_move};

    const HOUR: i64 = 60 * 60 * 1000;

    fn end<'a>(session: &'a str, agent: Agent, mark: i64) -> End<'a> {
        End {
            session,
            machine: "m",
            agent,
            conversation: session,
            is_child: false,
            mark,
        }
    }

    #[test]
    fn only_a_prompt_and_the_use_of_tools_move_the_mark() {
        for &event in HookEvent::ALL {
            for reason in [None, Some(PauseReason::RateLimit)] {
                assert_eq!(
                    moves_mark(hook_move(event, reason)),
                    matches!(event, HookEvent::Prompt | HookEvent::AfterTools),
                    "{event}"
                );
            }
        }
    }

    #[test]
    fn a_link_is_current_until_its_source_works_again_or_is_taken_over() {
        assert!(is_current(false, 5, 9));
        // Applied late: it happened before the other session's work.
        assert!(is_current(false, 7, 9));
        assert!(!is_current(false, 10, 9));
        assert!(!is_current(true, 5, 9));
    }

    #[test]
    fn every_pair_of_tools_may_be_linked() {
        for &a in Agent::ALL {
            for &b in Agent::ALL {
                let (from, to) = (end("one", a, 5), end("two", b, 9));
                assert!(may_link(&from, &to, true, false, None).is_ok(), "{a} {b}");
            }
        }
    }

    #[test]
    fn a_link_is_refused_with_the_reason() {
        let from = end("one", Agent::ClaudeCode, 5);
        let to = end("two", Agent::Codex, 9);
        let code = |r: Result<(), Refusal>| r.unwrap_err().code;
        assert_eq!(code(may_link(&from, &to, false, false, None)), Code::Stale);
        assert_eq!(
            code(may_link(&from, &to, true, true, None)),
            Code::WrongState
        );
        let refused = may_link(&from, &to, true, false, Some(Agent::OpenCode)).unwrap_err();
        assert_eq!(refused.code, Code::WrongState);
        assert!(refused.message.contains("OpenCode"));
        // No work after the stop: the other session can't have continued it. This also keeps two
        // links from covering each other while nobody works.
        for mark in [4, 5] {
            assert_eq!(
                code(may_link(&from, &End { mark, ..to }, true, false, None)),
                Code::WrongState
            );
        }
        for other in [
            End {
                is_child: true,
                ..to
            },
            // The same session, whatever machine names it.
            End {
                session: from.session,
                machine: "m2",
                ..to
            },
            // The same conversation, opened again after it ended.
            End {
                agent: from.agent,
                conversation: from.conversation,
                ..to
            },
        ] {
            assert_eq!(
                code(may_link(&from, &other, true, false, None)),
                Code::BadInput
            );
            assert_eq!(code(may_link_earlier(&from, &other, None)), Code::BadInput);
        }
        // On another machine it is another conversation, whatever the tool calls it.
        let elsewhere = End {
            agent: from.agent,
            conversation: from.conversation,
            machine: "m2",
            ..to
        };
        assert!(may_link(&from, &elsewhere, true, false, None).is_ok());
    }

    /// A stop the session worked past since is no news about where the work is now, so nothing
    /// but the pair itself and another link of that stop refuses it.
    #[test]
    fn an_earlier_stop_may_be_linked_after_its_session_worked_again() {
        let from = end("one", Agent::ClaudeCode, 50);
        let to = end("two", Agent::Codex, 9);
        assert!(may_link_earlier(&from, &to, None).is_ok());
        let refused = may_link_earlier(&from, &to, Some(Agent::Codex)).unwrap_err();
        assert_eq!(refused.code, Code::WrongState);
        assert!(!is_current(false, from.mark, to.mark));
    }

    #[test]
    fn a_prompt_after_a_finished_turn_ends_no_stop() {
        use SessionState as S;
        use SessionWord as W;
        assert!(ends_a_stop(S::Paused, W::Stopped, false));
        assert!(ends_a_stop(S::Working, W::Quiet, false));
        assert!(!ends_a_stop(S::Idle, W::Quiet, false));
        assert!(!ends_a_stop(S::Idle, W::Waiting, false));
        assert!(!ends_a_stop(S::Working, W::Working, false));
        assert!(ends_a_stop(S::Ended, W::Ended, true));
    }

    #[test]
    fn what_was_said_last_wins_and_a_repeat_changes_nothing() {
        assert!(said_wins(None, Millis(5)));
        assert!(said_wins(Some(Millis(5)), Millis(6)));
        assert!(said_wins(Some(Millis(5)), Millis(5)));
        assert!(!said_wins(Some(Millis(6)), Millis(5)));
    }

    #[test]
    fn rondun_asks_only_about_work_that_stopped_in_the_middle() {
        use SessionState as S;
        use SessionWord as W;
        let at = Millis(HOUR);
        let now = Millis(2 * HOUR);
        assert!(may_ask(S::Paused, W::Stopped, Millis(1), at, now));
        assert!(may_ask(S::Paused, W::Quiet, Millis(1), at, now));
        assert!(may_ask(S::Working, W::Quiet, Millis(1), at, now));
        // A turn that ended, a live session, and a closed one.
        assert!(!may_ask(S::Idle, W::Quiet, Millis(1), at, now));
        assert!(!may_ask(S::Idle, W::Waiting, Millis(1), at, now));
        assert!(!may_ask(S::Working, W::Working, Millis(1), at, now));
        assert!(!may_ask(S::Ended, W::Ended, Millis(1), at, now));
        assert!(!may_ask(
            S::Paused,
            W::Quiet,
            Millis(1),
            at,
            at + SUGGEST_UNTIL
        ));
        // Its first event may be its first work; one opened again only to read it did none.
        assert!(may_ask(S::Working, W::Quiet, at, at, now));
        assert!(!may_ask(S::Working, W::Quiet, Millis(HOUR + 1), at, now));
    }

    /// Another session that worked a little after the stop at one hour, in the same folder.
    fn after() -> After {
        After {
            attended: true,
            same_folder: Some(true),
            worked_at: Some(Millis(HOUR + 1)),
            ..After::default()
        }
    }

    #[test]
    fn the_plan_the_item_and_a_way_back_are_reasons_to_ask() {
        let why = |a: &After| suggest(Millis(HOUR), a).map(|(r, _)| r);
        let at = |n: i64| Some(Millis(HOUR + n));

        let mut edits = after();
        edits.edited_at = at(9);
        assert_eq!(why(&edits), None, "work alone says nothing");
        let wrote = After {
            wrote_plan_at: at(5),
            ..after()
        };
        assert_eq!(why(&wrote), Some(LinkReason::SamePlan));
        // Given the plan: a reader until it edits the repository after that.
        let given = |edited_at| After {
            given_plan_at: at(5),
            edited_at,
            ..after()
        };
        assert_eq!(why(&given(None)), None);
        assert_eq!(why(&given(at(3))), None, "edited before it had the plan");
        assert_eq!(why(&given(at(9))), Some(LinkReason::SamePlan));
        let item = After {
            claimed_item_at: at(5),
            ..after()
        };
        assert_eq!(why(&item), Some(LinkReason::SameItem));
        let back = After {
            came_from: true,
            ..after()
        };
        assert_eq!(why(&back), Some(LinkReason::Returned));
    }

    #[test]
    fn work_before_the_stop_too_late_unwatched_or_in_another_folder_is_no_reason() {
        let stop = Millis(HOUR);
        let wrote = |at: i64| After {
            wrote_plan_at: Some(Millis(at)),
            ..after()
        };
        assert!(suggest(stop, &wrote(HOUR + 1)).is_some());
        assert!(suggest(stop, &wrote(HOUR)).is_none());
        assert!(suggest(stop, &wrote(HOUR + SUGGEST_WITHIN.0)).is_some());
        assert!(suggest(stop, &wrote(HOUR + SUGGEST_WITHIN.0 + 1)).is_none());
        let unwatched = After {
            attended: false,
            ..wrote(HOUR + 1)
        };
        assert!(suggest(stop, &unwatched).is_none());
        let elsewhere = |same_folder| After {
            same_folder,
            ..wrote(HOUR + 1)
        };
        assert!(suggest(stop, &elsewhere(Some(false))).is_none());
        // The plan file itself was written: enough without knowing the folders.
        assert!(suggest(stop, &elsewhere(None)).is_some());
        let given = After {
            same_folder: None,
            given_plan_at: Some(Millis(HOUR + 1)),
            edited_at: Some(Millis(HOUR + 2)),
            ..after()
        };
        assert!(suggest(stop, &given).is_none());
    }

    /// The plan of the trace that [`plan_worked_on`] picks, among traces given as (plan, trace,
    /// minute).
    fn worked_on<'a>(traces: &[(&'a str, Traced, i64)]) -> Option<&'a str> {
        let given: Vec<Trace> = traces
            .iter()
            .map(|(_, what, at)| Trace {
                what: *what,
                at: Millis::minutes(*at),
            })
            .collect();
        plan_worked_on(&given).map(|i| traces[i].0)
    }

    #[test]
    fn a_session_works_on_the_plan_it_wrote_not_on_one_it_read_later() {
        use Traced::{Read, Wrote};
        assert_eq!(
            worked_on(&[("stock", Wrote, 1), ("prices", Read, 9)]),
            Some("stock")
        );
        assert_eq!(
            worked_on(&[("stock", Wrote, 1), ("prices", Wrote, 2)]),
            Some("prices")
        );
        // The order of the list says nothing.
        assert_eq!(
            worked_on(&[("prices", Wrote, 2), ("stock", Wrote, 1)]),
            Some("prices")
        );
    }

    #[test]
    fn a_session_started_on_a_plan_keeps_it_while_it_reads_others() {
        use Traced::{Named, Read, Wrote};
        let started = ("stock", Named(1), 1);
        let reads = [
            ("prices", Read, 2),
            ("a part", Read, 3),
            ("b part", Read, 4),
        ];
        let mut all = vec![started];
        all.extend(reads);
        assert_eq!(worked_on(&all), Some("stock"));
        // Asked for another one later: that one, at once.
        all.push(("prices", Named(1), 5));
        assert_eq!(worked_on(&all), Some("prices"));
        all.push(("stock", Wrote, 6));
        assert_eq!(worked_on(&all), Some("stock"));
    }

    #[test]
    fn a_message_that_names_several_plans_ties_to_none() {
        use Traced::{Named, Read};
        assert_eq!(worked_on(&[("stock", Named(3), 5)]), None);
        assert_eq!(
            worked_on(&[("stock", Named(1), 1), ("prices", Named(2), 5)]),
            Some("stock")
        );
        assert_eq!(
            worked_on(&[("stock", Named(2), 1), ("prices", Read, 2)]),
            Some("prices")
        );
        assert_eq!(worked_on(&[("", Named(0), 5)]), None);
    }

    #[test]
    fn with_nothing_written_or_named_it_is_the_plan_read_last() {
        use Traced::{Briefed, Read};
        assert_eq!(
            worked_on(&[("stock", Read, 1), ("prices", Read, 2)]),
            Some("prices")
        );
        // What rondun named says nothing of what the session does.
        assert_eq!(
            worked_on(&[("stock", Read, 1), ("prices", Briefed, 2)]),
            Some("stock")
        );
        assert_eq!(worked_on(&[("prices", Briefed, 2)]), None);
        assert_eq!(worked_on(&[]), None);
        // Of two at one moment, the first in the list.
        assert_eq!(
            worked_on(&[("stock", Read, 2), ("prices", Read, 2)]),
            Some("stock")
        );
    }

    fn plan<'a>(session: &'a str, word: SessionWord, at: (i64, i64)) -> PlanSession<'a> {
        PlanSession {
            session,
            open: !matches!(word, SessionWord::Ended | SessionWord::TakenOver),
            word,
            worked: false,
            moved_on: false,
            started_at: Millis(at.0),
            last_event_at: Millis(at.1),
        }
    }

    fn worked<'a>(s: PlanSession<'a>) -> PlanSession<'a> {
        PlanSession { worked: true, ..s }
    }

    fn gone<'a>(s: PlanSession<'a>) -> PlanSession<'a> {
        PlanSession {
            moved_on: true,
            ..s
        }
    }

    fn moved<'a>(from: &'a str, to: &'a str, at: i64) -> Moved<'a> {
        Moved {
            from,
            to,
            at: Millis(at),
        }
    }

    fn names<'a>(turns: &[(&'a str, Millis)]) -> Vec<&'a str> {
        turns.iter().map(|(s, _)| *s).collect()
    }

    #[test]
    fn a_plan_that_never_moved_keeps_the_newest_open_session_and_has_no_turns() {
        let sessions = [
            plan("a", SessionWord::Ended, (1, 90)),
            plan("b", SessionWord::Waiting, (2, 20)),
            plan("c", SessionWord::Quiet, (3, 30)),
        ];
        assert_eq!(plan_session(&sessions, &[]), Some("c"));
        assert!(plan_turns(&sessions, &[]).is_empty());
        assert_eq!(plan_session(&[], &[]), None);
    }

    #[test]
    fn the_work_of_a_plan_goes_there_and_back() {
        // Claude Code stopped at 10 and Codex, open since 5, went on.
        let a = gone(plan("a", SessionWord::Stopped, (1, 10)));
        let b = plan("b", SessionWord::Working, (5, 15));
        // One that only reads the plan is not the one at work.
        let reader = plan("r", SessionWord::Working, (12, 18));
        let there = [moved("a", "b", 10)];
        assert_eq!(plan_session(&[a, b, reader], &there), Some("b"));
        assert_eq!(names(&plan_turns(&[a, b, reader], &there)), ["a", "b"]);

        // Back in the first conversation, before anyone links it.
        let a = plan("a", SessionWord::Working, (1, 30));
        let b = plan("b", SessionWord::Stopped, (5, 20));
        assert_eq!(names(&plan_turns(&[a, b], &there)), ["a", "b", "a"]);
        // Linked: the same turns.
        let b = gone(b);
        let back = [moved("b", "a", 20), moved("a", "b", 10)];
        assert_eq!(names(&plan_turns(&[a, b], &back)), ["a", "b", "a"]);
        assert_eq!(plan_session(&[a, b], &back), Some("a"));
    }

    #[test]
    fn a_later_session_has_the_plan_once_the_ones_it_moved_between_ended() {
        let a = gone(plan("a", SessionWord::Ended, (1, 10)));
        let b = plan("b", SessionWord::Ended, (5, 20));
        let there = [moved("a", "b", 10)];
        // Started on the plan the next day: at work before its first edit, a turn after it.
        let c = plan("c", SessionWord::Working, (50, 55));
        assert_eq!(plan_session(&[a, b, c], &there), Some("c"));
        assert_eq!(names(&plan_turns(&[a, b, c], &there)), ["a", "b"]);
        let c = worked(c);
        assert_eq!(names(&plan_turns(&[a, b, c], &there)), ["a", "b", "c"]);
        // Ended too: it still had the plan last. A later one that only read it didn't.
        let c = PlanSession {
            open: false,
            word: SessionWord::Ended,
            ..c
        };
        let reader = plan("r", SessionWord::Ended, (60, 70));
        assert_eq!(plan_session(&[a, b, c, reader], &there), Some("c"));
        assert_eq!(
            names(&plan_turns(&[a, b, c, reader], &there)),
            ["a", "b", "c"]
        );
        // While the one it moved to is at work, that one has it.
        let b = plan("b", SessionWord::Working, (5, 60));
        assert_eq!(plan_session(&[a, b, c], &there), Some("b"));
        assert_eq!(names(&plan_turns(&[a, b, c], &there)), ["a", "b"]);
    }

    #[test]
    fn who_made_the_plan_comes_first_when_the_work_moved_later() {
        let author = worked(plan("x", SessionWord::Ended, (1, 5)));
        let a = gone(plan("a", SessionWord::Stopped, (10, 20)));
        let b = plan("b", SessionWord::Working, (30, 40));
        let there = [moved("a", "b", 20)];
        assert_eq!(names(&plan_turns(&[author, a, b], &there)), ["x", "a", "b"]);
    }

    #[test]
    fn going_back_with_no_link_and_moving_on_again_keeps_the_turn_in_between() {
        let a = gone(plan("a", SessionWord::Stopped, (1, 30)));
        let b = plan("b", SessionWord::Quiet, (5, 20));
        // a's work went on in b. The person went back to a, stopped there again, and then went
        // on in c, or in b once more.
        let c = plan("c", SessionWord::Working, (25, 40));
        let to = |id: &'static str| [moved("a", "b", 10), moved("a", id, 30)];
        assert_eq!(
            names(&plan_turns(&[a, b, c], &to("c"))),
            ["a", "b", "a", "c"]
        );
        assert_eq!(names(&plan_turns(&[a, b], &to("b"))), ["a", "b", "a", "b"]);
        // With a link back there is nothing to add.
        let all = [
            moved("a", "b", 10),
            moved("b", "a", 20),
            moved("a", "c", 30),
        ];
        assert_eq!(names(&plan_turns(&[a, b, c], &all)), ["a", "b", "a", "c"]);
    }

    #[test]
    fn both_at_work_keeps_the_one_the_work_moved_to_and_two_may_become_one() {
        let a = plan("a", SessionWord::Working, (1, 40));
        let b = plan("b", SessionWord::Working, (5, 30));
        assert_eq!(plan_session(&[a, b], &[moved("a", "b", 10)]), Some("b"));

        // Two sessions stopped at one limit, and one conversation went on with both. The second
        // began after the first had moved.
        let a = gone(plan("a", SessionWord::Stopped, (1, 10)));
        let c = gone(plan("c", SessionWord::Stopped, (11, 12)));
        let both = [moved("a", "b", 10), moved("c", "b", 12)];
        assert_eq!(names(&plan_turns(&[a, b, c], &both)), ["a", "c", "b"]);
        // A move to a session the plan doesn't know is left out.
        assert!(plan_turns(&[a, c], &both).is_empty());
    }

    #[test]
    fn the_words_name_the_tool_or_another_conversation_of_it() {
        let (claude, codex) = (Agent::ClaudeCode, Agent::Codex);
        assert_eq!(continued_in(codex, claude), "Continued in Codex");
        assert_eq!(
            continued_in(claude, claude),
            "Continued in another Claude Code conversation"
        );
        assert_eq!(continued_from(claude, codex), "Continued from Claude Code");
        assert_eq!(ask(codex, claude, None), "Did you continue in Codex?");
        assert_eq!(
            ask(claude, codex, Some(LinkReason::Returned)),
            "Did you go back to Claude Code?"
        );
        assert_eq!(
            LinkReason::SamePlan.line(codex),
            "Codex worked on the same plan after this session stopped."
        );
    }
}
