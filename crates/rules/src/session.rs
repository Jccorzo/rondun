//! An agent session: one agent conversation in one repository on one machine (plan 01, 3.4),
//! and the one word every screen shows for it (3.10).

use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// The coding agents rondun knows. The fixed list: ticket text never reaches it.
    pub enum Agent("agent") {
        ClaudeCode = "claude-code", "Claude Code",
        Antigravity = "antigravity", "Antigravity",
        Cursor = "cursor", "Grok Build",
        Codex = "codex", "Codex",
        OpenCode = "opencode", "OpenCode",
    }
}

impl Agent {
    /// Tools that can start a new conversation from a handover.
    pub const LAUNCHABLE: &'static [Self] = &[
        Self::ClaudeCode,
        Self::Antigravity,
        Self::Cursor,
        Self::Codex,
        Self::OpenCode,
    ];

    /// Hosted agents with a pairing and setup flow.
    pub const CLOUD: &'static [Self] = &[
        Self::ClaudeCode,
        Self::Antigravity,
        Self::Cursor,
        Self::Codex,
    ];

    /// Tools whose own conversation rondun can reopen after a usage limit.
    pub const RESUMABLE: &'static [Self] = &[
        Self::ClaudeCode,
        Self::Antigravity,
        Self::Cursor,
        Self::Codex,
        Self::OpenCode,
    ];

    /// Tools rondun can start inside a fence.
    pub const FENCEABLE: &'static [Self] = &[
        Self::ClaudeCode,
        Self::Antigravity,
        Self::Cursor,
        Self::Codex,
    ];

    pub fn can_launch(self) -> bool {
        Self::LAUNCHABLE.contains(&self)
    }

    pub fn can_resume(self) -> bool {
        Self::RESUMABLE.contains(&self)
    }

    pub fn can_fence(self) -> bool {
        Self::FENCEABLE.contains(&self)
    }
}

/// Whether `id` has the shape of `agent`'s own conversation IDs, the only shape rondun passes on
/// a tool's command line as one: OpenCode's `ses_` and 26 letters or digits, a UUID for the rest.
pub fn conversation_id_ok(agent: Agent, id: &str) -> bool {
    match agent {
        Agent::OpenCode => id.strip_prefix("ses_").is_some_and(|rest| {
            rest.len() == 26 && rest.bytes().all(|b| b.is_ascii_alphanumeric())
        }),
        Agent::ClaudeCode | Agent::Antigravity | Agent::Cursor | Agent::Codex => {
            let b = id.as_bytes();
            b.len() == 36
                && b.iter().enumerate().all(|(i, c)| match i {
                    8 | 13 | 18 | 23 => *c == b'-',
                    _ => c.is_ascii_hexdigit(),
                })
        }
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
        Person = "person", "paused by you",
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

/// Which agent of its session a hook runs in, as far as the hook's input proves it. A subagent's
/// events can come under the session's own id, so an event alone doesn't say whose it is.
/// `adapters` reads it from the input, in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thread {
    /// The session's own agent, on its main thread.
    Main,
    /// A subagent that works for the session's agent, under the session's own id.
    Subagent,
    /// A subagent that has a session of its own: what is sent to that session is for it.
    SubagentSession,
    /// The input doesn't prove either: the tool doesn't say, or a version of it may not.
    Unknown,
}

/// Some tools send an end hook immediately after a usage or billing failure.
/// The process ended, but the person can still continue this session.
pub fn ends_process_only(event: HookEvent, paused: Option<PauseReason>) -> bool {
    event == HookEvent::End
        && matches!(
            paused,
            Some(PauseReason::RateLimit | PauseReason::Billing | PauseReason::Person)
        )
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

/// When a session's usage limit resets, as kept with the session after a move: the event that
/// pauses it at a usage limit sets it (`sent`: the time the hook read from the tool's words, if
/// any), another pause clears it, an event that leaves it paused keeps it (`kept`: the value
/// before), and every other state clears it.
///
/// `to`: the state after the move; `mv`: the move the event made (`hook_move`), `None` for an
/// event that moves nothing. The machine's store and the server both call this one function for
/// every session event they apply, with the value they keep now, and write its answer in the
/// same `UPDATE` that moves the state.
pub fn limit_resets_at(
    to: SessionState,
    mv: Option<SessionMove>,
    sent: Option<Millis>,
    kept: Option<Millis>,
) -> Option<Millis> {
    match (to, mv) {
        (SessionState::Paused, Some(SessionMove::Pause(PauseReason::RateLimit))) => sent,
        (SessionState::Paused, Some(SessionMove::Pause(_))) => None,
        (SessionState::Paused, _) => kept,
        _ => None,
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

/// What a typed session name finds among a set of sessions ([`resolve_handle`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandleMatch<'a> {
    /// Exactly one session: its id.
    One(&'a str),
    /// No session has this handle or id.
    None,
    /// Several sessions share it: their ids. Never pick one of them.
    Ambiguous(Vec<&'a str>),
}

/// The letters and digits of an id, lowercased: what a handle is a prefix of.
fn id_chars(id: &str) -> String {
    id.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Finds the session that `text` names among `ids`: its full id, or `s_` and a prefix of the
/// id's letters and digits at least [`HANDLE_CHARS`] long (`s_f1319e`, or `s_f1319e55` when two
/// sessions share the six). Six hex digits can repeat, so the lookup never picks one of several:
/// it answers [`HandleMatch::Ambiguous`], and [`HandleMatch::refusal`] says how to choose.
pub fn resolve_handle<'a>(text: &str, ids: impl IntoIterator<Item = &'a str>) -> HandleMatch<'a> {
    let text = text.trim();
    let prefix = text
        .strip_prefix("s_")
        .or_else(|| text.strip_prefix("S_"))
        .filter(|p| p.len() >= HANDLE_CHARS && p.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(str::to_ascii_lowercase);
    let mut found: Vec<&'a str> = Vec::new();
    for id in ids {
        let hit = id == text
            || prefix
                .as_deref()
                .is_some_and(|p| id_chars(id).starts_with(p));
        if hit && !found.contains(&id) {
            found.push(id);
        }
    }
    match found.len() {
        0 => HandleMatch::None,
        1 => HandleMatch::One(found[0]),
        _ => HandleMatch::Ambiguous(found),
    }
}

impl<'a> HandleMatch<'a> {
    /// The id, or the refusal to answer with: `not_found`, or `bad_input` naming longer handles
    /// that tell the sessions apart.
    pub fn refusal(self, text: &str) -> Result<&'a str, Refusal> {
        match self {
            HandleMatch::One(id) => Ok(id),
            HandleMatch::None => Err(Refusal::with_message(
                Code::NotFound,
                format!("No session is called {}.", text.trim()),
            )),
            HandleMatch::Ambiguous(ids) => {
                let longer = distinct_handles(&ids);
                Err(Refusal::with_message(
                    Code::BadInput,
                    format!(
                        "{} names more than one session. Use one of {}.",
                        text.trim(),
                        longer.join(", ")
                    ),
                ))
            }
        }
    }
}

/// For sessions whose handles clash, the shortest longer handles that tell each apart.
pub fn distinct_handles(ids: &[&str]) -> Vec<String> {
    let chars: Vec<String> = ids.iter().map(|id| id_chars(id)).collect();
    let longest = chars.iter().map(String::len).max().unwrap_or(0);
    let mut n = HANDLE_CHARS;
    while n < longest {
        let mut cut: Vec<&str> = chars.iter().map(|c| &c[..n.min(c.len())]).collect();
        cut.sort_unstable();
        cut.dedup();
        if cut.len() == chars.len() {
            break;
        }
        n += 1;
    }
    chars
        .iter()
        .map(|c| format!("s_{}", &c[..n.min(c.len())]))
        .collect()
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
        Waiting = "waiting", "Your turn",
        /// The tool said why it stopped: limit, billing or error.
        Stopped = "stopped", "Stopped",
        /// Still open, but no event for longer than its lease.
        Quiet = "quiet", "Quiet",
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

/// The move a team repository's session makes on this machine when the team server's board
/// shows it closed. The server is the truth for a team's sessions: a session taken over on
/// another machine, ended or revoked there is closed here too, so its next event and edit are
/// refused. `None`: nothing to do (still open there, or already closed here).
pub fn move_from_server(here: SessionState, on_server: SessionWord) -> Option<SessionMove> {
    if !here.is_open() {
        return None;
    }
    match on_server {
        SessionWord::TakenOver => Some(SessionMove::TakenOver),
        SessionWord::Ended => Some(SessionMove::End),
        SessionWord::Working | SessionWord::Waiting | SessionWord::Stopped | SessionWord::Quiet => {
            None
        }
    }
}

/// Whether the team server must be told that a session of this machine is over: it is closed
/// here and the server's board still shows it open. The other half of [`move_from_server`],
/// for a close only this machine decided (a takeover made here).
pub fn server_missed_close(here: SessionState, on_server: SessionWord) -> bool {
    !here.is_open()
        && match on_server {
            SessionWord::Working
            | SessionWord::Waiting
            | SessionWord::Stopped
            | SessionWord::Quiet => true,
            SessionWord::TakenOver | SessionWord::Ended => false,
        }
}

#[cfg(test)]
mod handle_tests {
    use super::*;

    #[test]
    fn a_handle_is_derived_from_the_id_the_same_everywhere() {
        let id = "f1319e55-0b2c-4f2e-9b7a-1c2d3e4f5a60";
        assert_eq!(handle(id), "s_f1319e");
        assert_eq!(handle("F1-319E55"), "s_f1319e");
    }

    #[test]
    fn a_handle_two_sessions_share_is_never_resolved_to_one() {
        let a = "f1319e55-0b2c-4f2e-9b7a-1c2d3e4f5a60";
        let b = "f1319e77-9d00-4000-8000-000000000001";
        let c = "0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a60";
        let ids = [a, b, c];
        assert_eq!(handle(a), handle(b));
        assert_eq!(
            resolve_handle("s_f1319e", ids),
            HandleMatch::Ambiguous(vec![a, b])
        );
        let refused = resolve_handle("s_f1319e", ids)
            .refusal("s_f1319e")
            .unwrap_err();
        assert_eq!(refused.code, Code::BadInput);
        assert_eq!(
            refused.message,
            "s_f1319e names more than one session. Use one of s_f1319e5, s_f1319e7."
        );
        // A longer prefix, or the full id, finds one.
        assert_eq!(resolve_handle("s_f1319e5", ids), HandleMatch::One(a));
        assert_eq!(resolve_handle(" S_F1319E77 ", ids), HandleMatch::One(b));
        assert_eq!(resolve_handle(b, ids), HandleMatch::One(b));
        assert_eq!(resolve_handle("s_0b8e3c", ids), HandleMatch::One(c));
        // Too short, unknown, or not a handle at all.
        assert_eq!(resolve_handle("s_f131", ids), HandleMatch::None);
        assert_eq!(resolve_handle("s_dad10d", ids), HandleMatch::None);
        assert_eq!(resolve_handle("f1319e", ids), HandleMatch::None);
        assert_eq!(
            resolve_handle("s_dad10d", ids)
                .refusal("s_dad10d")
                .unwrap_err()
                .code,
            Code::NotFound
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn conversation_ids_have_each_tools_shape() {
        use super::{Agent, conversation_id_ok};
        let uuid = "12345678-1234-4321-8000-123456789012";
        let opencode = "ses_d6b680406ffeQyGu22PsZNDYNz";
        assert!(conversation_id_ok(Agent::Codex, uuid));
        assert!(!conversation_id_ok(Agent::Codex, opencode));
        assert!(conversation_id_ok(Agent::OpenCode, opencode));
        for bad in [
            uuid,
            "ses_",
            "ses_d6b680406ffeQyGu22PsZND--",
            "--session",
            "ses_d6b680406ffeQyGu22PsZNDYNzX",
        ] {
            assert!(!conversation_id_ok(Agent::OpenCode, bad), "{bad}");
        }
    }

    #[test]
    fn a_limit_reset_is_set_by_its_pause_kept_while_paused_and_cleared_otherwise() {
        use super::*;
        let (sent, kept) = (Some(Millis(5)), Some(Millis(3)));
        let limit = Some(SessionMove::Pause(PauseReason::RateLimit));
        let p = SessionState::Paused;
        assert_eq!(limit_resets_at(p, limit, sent, kept), sent);
        assert_eq!(limit_resets_at(p, limit, None, kept), None);
        let billing = Some(SessionMove::Pause(PauseReason::Billing));
        assert_eq!(limit_resets_at(p, billing, sent, kept), None);
        // An event that leaves it paused (a start, an ask before an edit) keeps it.
        assert_eq!(limit_resets_at(p, None, None, kept), kept);
        assert_eq!(
            limit_resets_at(p, Some(SessionMove::Start), None, kept),
            kept
        );
        for to in [
            SessionState::Working,
            SessionState::Idle,
            SessionState::Ended,
        ] {
            assert_eq!(
                limit_resets_at(to, Some(SessionMove::Activity), sent, kept),
                None
            );
        }
    }

    #[test]
    fn limits_billing_and_personal_pauses_outlive_the_tool() {
        for reason in [
            PauseReason::RateLimit,
            PauseReason::Billing,
            PauseReason::Person,
        ] {
            assert!(ends_process_only(HookEvent::End, Some(reason)));
            assert!(!ends_process_only(HookEvent::Prompt, Some(reason)));
        }
        assert!(!ends_process_only(HookEvent::End, Some(PauseReason::Error)));
        assert!(!ends_process_only(HookEvent::End, None));
    }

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

    #[test]
    fn a_session_the_server_closed_closes_here() {
        for here in SessionState::ALL.iter().copied() {
            for word in SessionWord::ALL.iter().copied() {
                let mv = move_from_server(here, word);
                if !here.is_open() {
                    assert_eq!(mv, None);
                    continue;
                }
                match word {
                    SessionWord::TakenOver => assert_eq!(mv, Some(SessionMove::TakenOver)),
                    SessionWord::Ended => assert_eq!(mv, Some(SessionMove::End)),
                    _ => assert_eq!(mv, None),
                }
                if let Some(mv) = mv {
                    assert!(!session_step(Some(here), mv).unwrap().is_open());
                }
            }
        }
    }

    #[test]
    fn the_server_is_told_only_of_a_close_it_missed() {
        for here in SessionState::ALL.iter().copied() {
            for word in SessionWord::ALL.iter().copied() {
                let over_there = matches!(word, SessionWord::TakenOver | SessionWord::Ended);
                let missed = server_missed_close(here, word);
                assert_eq!(missed, !here.is_open() && !over_there);
                // Never both ways at once.
                assert!(!(missed && move_from_server(here, word).is_some()));
            }
        }
    }
}
