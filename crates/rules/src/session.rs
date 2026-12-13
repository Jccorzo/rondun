//! An agent session: one agent conversation in one repository on one machine (plan 01, 3.4),
//! and the one word every screen shows for it (3.10).

use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// The coding agents agent-sync knows. The fixed list: ticket text never reaches it.
    pub enum Agent("agent") {
        ClaudeCode = "claude-code", "Claude Code",
        Antigravity = "antigravity", "Antigravity",
        Cursor = "cursor", "Grok Build",
        Codex = "codex", "Codex",
    }
}

closed_list! {
    /// A session's stored state.
    pub enum SessionState("session_state") {
        Working = "working", "Working",
        Idle = "idle", "Idle",
        /// The tool stopped and said why; `pause_reason` is set exactly in this state.
        Paused = "paused", "Paused",
        Ended = "ended", "Ended",
        TakenOver = "taken_over", "Taken over",
        Revoked = "revoked", "Revoked",
    }
}

impl SessionState {
    /// `working`, `idle` and `paused` are open; the rest are closed and never reopen.
    pub fn is_open(self) -> bool {
        matches!(
            self,
            SessionState::Working | SessionState::Idle | SessionState::Paused
        )
    }
}

closed_list! {
    /// Why a session is paused (`CHECK ((state = 'paused') = (pause_reason IS NOT NULL))`).
    pub enum PauseReason("pause_reason") {
        RateLimit = "rate_limit", "usage limit",
        Billing = "billing", "billing",
        Error = "error", "error",
    }
}

/// A move of a session, from its tool's hooks or from a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMove {
    /// The start hook. `none → working`. On an open session it returns the same session
    /// (`sessions_one_open`). On a closed one it is refused: the conversation gets a new row with
    /// `generation + 1` (see [`start_needs_new_generation`]).
    Start,
    /// A prompt, or any other event that shows a turn runs (after tools). `open → working`; this
    /// is also how a paused session works again.
    Activity,
    /// The turn ended normally. `open → idle`.
    TurnDone,
    /// The tool stopped for a limit, billing or an error. `open → paused`.
    Pause(PauseReason),
    /// The end hook, or its person. `open → ended`; its claim is released in the same write.
    End,
    /// A takeover was accepted. `open → taken_over`.
    TakenOver,
    /// Its person, or an admin. `open → revoked`.
    Revoke,
}

/// The one function that moves a session. Every move but `Start` on nothing is guarded in the
/// write by `WHERE state IN ('working','idle','paused')`; a closed session gets `session_over`.
pub fn session_step(from: Option<SessionState>, mv: SessionMove) -> Result<SessionState, Refusal> {
    let Some(from) = from else {
        return match mv {
            SessionMove::Start => Ok(SessionState::Working),
            _ => refuse(Code::NotFound),
        };
    };
    if !from.is_open() {
        return refuse(Code::SessionOver);
    }
    Ok(match mv {
        SessionMove::Start => from,
        SessionMove::Activity => SessionState::Working,
        SessionMove::TurnDone => SessionState::Idle,
        SessionMove::Pause(_) => SessionState::Paused,
        SessionMove::End => SessionState::Ended,
        SessionMove::TakenOver => SessionState::TakenOver,
        SessionMove::Revoke => SessionState::Revoked,
    })
}

closed_list! {
    /// The common event every tool's hook is turned into by `adapters` (plan 01, section 5).
    pub enum HookEvent("hook_event") {
        Start = "start", "Session start",
        Prompt = "prompt", "Prompt",
        BeforeEdit = "before_edit", "Before an edit",
        AfterTools = "after_tools", "After tools",
        TurnDone = "turn_done", "Turn done",
        TurnFailed = "turn_failed", "Turn failed",
        End = "end", "Session end",
    }
}

/// The session move a hook event makes, if any. `before_edit` changes nothing; it only asks
/// for a verdict. `turn_failed` needs the reason the adapter read (unknown reasons are `error`).
pub fn hook_move(event: HookEvent, reason: Option<PauseReason>) -> Option<SessionMove> {
    match event {
        HookEvent::Start => Some(SessionMove::Start),
        HookEvent::Prompt | HookEvent::AfterTools => Some(SessionMove::Activity),
        HookEvent::BeforeEdit => None,
        HookEvent::TurnDone => Some(SessionMove::TurnDone),
        HookEvent::TurnFailed => Some(SessionMove::Pause(reason.unwrap_or(PauseReason::Error))),
        HookEvent::End => Some(SessionMove::End),
    }
}

/// When a start hook arrives for a conversation whose latest row is closed, it gets a new row
/// with `generation + 1` and an empty hand.
pub fn start_needs_new_generation(latest: Option<SessionState>) -> bool {
    latest.is_some_and(|s| !s.is_open())
}

/// How many characters of the id a session's handle keeps.
pub const HANDLE_CHARS: usize = 6;

/// A session's short handle, which people and agents type (`s_f1319e`): `s_` and the first
/// [`HANDLE_CHARS`] letters and digits of its id, lowercased. For a UUID that is its first six
/// hex digits. Derived from the id wherever it is shown, never stored, so the store, the server
/// and every screen show the same one.
pub fn handle(id: &str) -> String {
    let mut out = String::with_capacity(2 + HANDLE_CHARS);
    out.push_str("s_");
    out.extend(
        id.chars()
            .filter(char::is_ascii_alphanumeric)
            .take(HANDLE_CHARS)
            .map(|c| c.to_ascii_lowercase()),
    );
    out
}

/// The reverse of [`handle`]: whether `text`, as typed, names the session `id`. A lookup by
/// handle must find exactly one session among those it searches; two matches are ambiguous and
/// are refused, with the full ids to choose from.
pub fn is_handle_of(text: &str, id: &str) -> bool {
    let text = text.trim();
    text.len() == 2 + HANDLE_CHARS && text.to_ascii_lowercase() == handle(id)
}

/// What the old conversation hears after another session took its work over.
pub const TAKEN_OVER_MESSAGE: &str = "Another session continues this work now. Stop: don't edit files, and don't start new work by yourself.";

/// An event of a conversation whose latest row is closed. After a takeover or a revoke, its
/// writes are refused (plan 01, 3.7: "every write by the old session is refused"): an agent that
/// was stopped and wakes up must not go on editing. Only a start, which comes when its person
/// resumes the conversation on purpose, opens a new row with `generation + 1` and an empty hand.
/// After a normal end, any event starts a new row.
pub fn closed_conversation_event(
    latest: Option<SessionState>,
    event: HookEvent,
) -> Result<(), Refusal> {
    match latest {
        Some(SessionState::TakenOver | SessionState::Revoked) if event != HookEvent::Start => {
            Err(Refusal::with_message(Code::SessionOver, TAKEN_OVER_MESSAGE))
        }
        _ => Ok(()),
    }
}

/// "One order for events": late events from an outbox must not undo newer ones. An event applies
/// only if its machine number is higher than the last one applied to the session.
pub fn event_applies(last_applied: Option<i64>, incoming: i64) -> bool {
    last_applied.is_none_or(|last| incoming > last)
}

closed_list! {
    /// A session's state with its facts applied: the output of `session_status`.
    pub enum SessionStatus("session_status") {
        Working = "working", "Working",
        Idle = "idle", "Idle",
        Paused = "paused", "Paused",
        Ended = "ended", "Ended",
        TakenOver = "taken_over", "Taken over",
        Revoked = "revoked", "Revoked",
        /// Still open in the table, but its person left the team or its machine was removed.
        Lapsed = "lapsed", "Lapsed",
    }
}

impl SessionStatus {
    /// Whether the session may still write (claim, renew, declare paths).
    pub fn may_write(self) -> bool {
        matches!(self, SessionStatus::Working | SessionStatus::Idle)
    }
}

/// The rule `session_status(state, allowed)` of plan 01, section 2; the same text is
/// `sql/session_status.sql`. `allowed` is "still a member, and the machine isn't removed" on the
/// server, and always `true` on a local repository.
pub fn session_status(state: SessionState, allowed: bool) -> SessionStatus {
    match state {
        SessionState::Ended => SessionStatus::Ended,
        SessionState::TakenOver => SessionStatus::TakenOver,
        SessionState::Revoked => SessionStatus::Revoked,
        _ if !allowed => SessionStatus::Lapsed,
        SessionState::Working => SessionStatus::Working,
        SessionState::Idle => SessionStatus::Idle,
        SessionState::Paused => SessionStatus::Paused,
    }
}

closed_list! {
    /// The one word every screen shows for a session (plan 01, 3.10; plan 02, 2.1).
    pub enum SessionWord("session_word") {
        /// A turn runs, and the last event is recent.
        Working = "working", "Working",
        /// The turn ended normally; the person's turn now.
        Waiting = "waiting", "Waiting for you",
        /// The tool said why it stopped: limit, billing or error.
        Stopped = "stopped", "Stopped",
        /// Still open, but no event for longer than its lease.
        Quiet = "quiet", "No news",
        /// Closed: another session continues the work.
        TakenOver = "taken_over", "Continued elsewhere",
        /// Closed.
        Ended = "ended", "Ended",
    }
}

/// The rule `session_word(session, fresh)` of plan 01, section 2; the same text is
/// `sql/session_word.sql`. `fresh`: the last event is within the session's current lease
/// ([`is_fresh`]).
pub fn session_word(session: SessionStatus, fresh: bool) -> SessionWord {
    match session {
        SessionStatus::TakenOver => SessionWord::TakenOver,
        SessionStatus::Ended | SessionStatus::Revoked | SessionStatus::Lapsed => SessionWord::Ended,
        _ if !fresh => SessionWord::Quiet,
        SessionStatus::Working => SessionWord::Working,
        SessionStatus::Idle => SessionWord::Waiting,
        SessionStatus::Paused => SessionWord::Stopped,
    }
}

/// Whether a session's last event is recent: within `lease` of `now`. Decided on read.
pub fn is_fresh(last_event_at: Millis, lease: Millis, now: Millis) -> bool {
    (last_event_at + lease).is_after(now)
}

#[cfg(test)]
mod handle_tests {
    use super::*;

    #[test]
    fn a_handle_is_derived_from_the_id_the_same_everywhere() {
        let id = "f1319e55-0b2c-4f2e-9b7a-1c2d3e4f5a60";
        assert_eq!(handle(id), "s_f1319e");
        assert_eq!(handle("F1-319E55"), "s_f1319e");
        assert!(is_handle_of("s_f1319e", id));
        assert!(is_handle_of(" S_F1319E ", id));
        assert!(!is_handle_of("s_f131", id));
        assert!(!is_handle_of("s_dad10d", id));
        assert!(!is_handle_of(id, id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    #[test]
    fn closed_sessions_never_reopen() {
        for closed in [
            SessionState::Ended,
            SessionState::TakenOver,
            SessionState::Revoked,
        ] {
            for mv in [
                SessionMove::Start,
                SessionMove::Activity,
                SessionMove::TurnDone,
                SessionMove::Pause(PauseReason::Error),
                SessionMove::End,
                SessionMove::TakenOver,
                SessionMove::Revoke,
            ] {
                assert_eq!(
                    session_step(Some(closed), mv).unwrap_err().code,
                    Code::SessionOver
                );
            }
            assert!(start_needs_new_generation(Some(closed)));
        }
        assert!(!start_needs_new_generation(Some(SessionState::Idle)));
        assert!(!start_needs_new_generation(None));
    }

    #[test]
    fn open_sessions_move_between_working_idle_and_paused() {
        let s = session_step(None, SessionMove::Start).unwrap();
        assert_eq!(s, SessionState::Working);
        assert_eq!(
            session_step(Some(s), SessionMove::Start),
            Ok(SessionState::Working)
        );
        let s = session_step(Some(s), SessionMove::TurnDone).unwrap();
        assert_eq!(s, SessionState::Idle);
        let s = session_step(Some(s), SessionMove::Pause(PauseReason::RateLimit)).unwrap();
        assert_eq!(s, SessionState::Paused);
        let s = session_step(Some(s), SessionMove::Activity).unwrap();
        assert_eq!(s, SessionState::Working);
        assert_eq!(
            session_step(Some(s), SessionMove::End),
            Ok(SessionState::Ended)
        );
        assert_eq!(
            session_step(None, SessionMove::End).unwrap_err().code,
            Code::NotFound
        );
    }

    #[test]
    fn hook_events_move_the_session() {
        assert_eq!(hook_move(HookEvent::BeforeEdit, None), None);
        assert_eq!(
            hook_move(HookEvent::TurnFailed, None),
            Some(SessionMove::Pause(PauseReason::Error))
        );
        assert_eq!(
            hook_move(HookEvent::TurnFailed, Some(PauseReason::RateLimit)),
            Some(SessionMove::Pause(PauseReason::RateLimit))
        );
        assert_eq!(
            hook_move(HookEvent::AfterTools, None),
            Some(SessionMove::Activity)
        );
    }

    #[test]
    fn a_taken_over_conversation_is_refused_until_its_person_resumes_it() {
        for latest in [SessionState::TakenOver, SessionState::Revoked] {
            for event in HookEvent::ALL {
                let got = closed_conversation_event(Some(latest), *event);
                if *event == HookEvent::Start {
                    assert!(got.is_ok());
                } else {
                    assert_eq!(got.unwrap_err().code, Code::SessionOver, "{event}");
                }
            }
        }
        assert!(
            closed_conversation_event(Some(SessionState::Ended), HookEvent::BeforeEdit).is_ok()
        );
        assert!(closed_conversation_event(None, HookEvent::Prompt).is_ok());
    }

    #[test]
    fn late_events_do_not_undo_newer_ones() {
        assert!(event_applies(None, 1));
        assert!(event_applies(Some(4), 5));
        assert!(!event_applies(Some(5), 5));
        assert!(!event_applies(Some(5), 3));
    }

    #[test]
    fn a_lapsed_member_reads_as_ended() {
        for state in SessionState::ALL {
            let status = session_status(*state, false);
            if state.is_open() {
                assert_eq!(status, SessionStatus::Lapsed);
                assert!(!status.may_write());
            }
            let word = session_word(status, true);
            if *state == SessionState::TakenOver {
                assert_eq!(word, SessionWord::TakenOver);
            } else {
                assert_eq!(word, SessionWord::Ended, "{state}");
            }
        }
    }

    #[test]
    fn words_follow_the_table_of_plan_01() {
        assert_eq!(
            session_word(SessionStatus::Working, true),
            SessionWord::Working
        );
        assert_eq!(
            session_word(SessionStatus::Idle, true),
            SessionWord::Waiting
        );
        assert_eq!(
            session_word(SessionStatus::Paused, true),
            SessionWord::Stopped
        );
        assert_eq!(
            session_word(SessionStatus::Working, false),
            SessionWord::Quiet
        );
        assert_eq!(
            session_word(SessionStatus::TakenOver, false),
            SessionWord::TakenOver
        );
        assert_eq!(
            session_word(SessionStatus::Revoked, true),
            SessionWord::Ended
        );
        let now = Millis(10 * 60_000);
        assert!(is_fresh(Millis(0), Millis::minutes(15), now));
        assert!(!is_fresh(Millis(0), Millis::minutes(10), now));
    }
}
