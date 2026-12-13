//! The GitHub App's words that reach clients and screens (plan 01, 7): the merge gate's verdict,
//! how a commit names its session, an installation's state, and whether GitHub enforces the gate.
//! The App's own bookkeeping (deliveries, reads, sweeps) stays in the server.

use crate::closed_list;
use crate::repository::Overlap;
use crate::session::SessionState;

/// The name of the check run the merge gate writes. A ruleset requires this name, with the App
/// chosen as its source.
pub const CHECK_NAME: &str = "agent-sync";

/// The commit trailer that names the session that made a commit: `Agent-Sync-Session: <id>`, in
/// the message's last paragraph, as git writes trailers. The client's commit hook adds it; the
/// merge gate reads it from the pull request's head commit. It is not a secret and proves
/// nothing: a commit that names a session that was taken over or revoked is refused, and one that
/// names none is judged by its files alone, like a person's.
pub const SESSION_TRAILER: &str = "Agent-Sync-Session";

/// The longest trailer value read.
const TRAILER_VALUE_MAX: usize = 100;

/// The trailer line for a session, as the commit hook writes it.
pub fn session_trailer_line(session: &str) -> String {
    format!("{SESSION_TRAILER}: {session}")
}

/// The session a commit message names in its trailers: the last `Agent-Sync-Session:` line of
/// the last paragraph (the key's case doesn't matter, as in git). `None` when there is none.
pub fn session_trailer(message: &str) -> Option<&str> {
    let message = message.trim_end();
    let last = message
        .rsplit_once("\n\n")
        .map_or(message, |(_, last)| last)
        .trim_start_matches('\n');
    let mut found = None;
    for line in last.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim_end().eq_ignore_ascii_case(SESSION_TRAILER) {
            let value = value.trim();
            if !value.is_empty() && value.len() <= TRAILER_VALUE_MAX {
                found = Some(value);
            }
        }
    }
    found
}

closed_list! {
    /// The merge gate's verdict for one pull request at one commit (plan 01, 7, "Merge gate").
    pub enum GateVerdict("gate_verdict") {
        /// Nothing it changes is held by another live claim.
        Pass = "pass", "Passed",
        /// It changes a path another live claim holds exclusively, in a `warn` repository: a
        /// person decides. Reported as `action_required`, never `neutral`, which GitHub counts as
        /// passed.
        NeedsPerson = "needs_person", "A person decides",
        /// A person let it merge, at this commit and over these claims.
        Overridden = "overridden", "A person let it merge",
        /// It changes a held path in a `block` repository, or its head commit's session was taken
        /// over or revoked.
        Refuse = "refuse", "Refused",
    }
}

/// What the gate's verdict depends on, read in one transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GateFacts {
    pub overlap: Overlap,
    /// The stored state of the session the head commit names, when it names one of this
    /// repository's sessions.
    pub session: Option<SessionState>,
    /// Another live claim holds, exclusively, a path the pull request changes.
    pub held_by_others: bool,
    /// A person let it merge at this head commit, and every claim above was one they saw.
    pub overridden: bool,
}

/// The gate's table (plan 01, 7):
///
/// | The pull request changes… | `warn` | `block` |
/// |---|---|---|
/// | nothing another live claim holds | pass | pass |
/// | a path another live claim holds exclusively | a person decides | refuse |
/// | and its session was taken over or revoked | refuse | refuse |
///
/// A person's override turns "a person decides" into `overridden`; it never lifts a refusal.
pub fn gate_verdict(f: &GateFacts) -> GateVerdict {
    if matches!(
        f.session,
        Some(SessionState::TakenOver | SessionState::Revoked)
    ) {
        return GateVerdict::Refuse;
    }
    match (f.held_by_others, f.overlap) {
        (false, _) => GateVerdict::Pass,
        (true, Overlap::Block) => GateVerdict::Refuse,
        (true, Overlap::Warn) if f.overridden => GateVerdict::Overridden,
        (true, Overlap::Warn) => GateVerdict::NeedsPerson,
    }
}

/// The check run's conclusion on GitHub for a verdict. Never `neutral` or `skipped`: GitHub counts
/// those as passed.
pub fn gate_conclusion(v: GateVerdict) -> &'static str {
    match v {
        GateVerdict::Pass | GateVerdict::Overridden => "success",
        GateVerdict::NeedsPerson => "action_required",
        GateVerdict::Refuse => "failure",
    }
}

closed_list! {
    /// A GitHub App installation (plan 01, 7). `removed` is final: installing the App again makes
    /// a new installation with a new id. Items of a repository whose installation isn't `active`
    /// stay readable and are marked as old.
    pub enum InstallationState("github_installation_state") {
        Active = "active", "Active",
        Suspended = "suspended", "Suspended",
        Removed = "removed", "Removed",
    }
}

/// Which team an installation is tied to, from the asking team's side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tied {
    No,
    Here,
    Elsewhere,
}

closed_list! {
    /// Whether GitHub enforces the merge gate on a repository's default branch, as the App can
    /// read it (plan 01, 7, "Admins can skip it"). Who may bypass a ruleset is shown only to people
    /// who can edit it, so `doctor` asks GitHub for that with the person's own login.
    pub enum GateSetup("gate_setup") {
        /// An active rule on the default branch requires the check from this App only.
        Required = "required", "Required",
        /// A rule requires a check with this name, from any source: anyone could report it.
        AnySource = "any_source", "Required, but from any source",
        /// No active rule on the default branch requires the check.
        NotRequired = "not_required", "Not required",
        /// No active installation of the App, tied to this team, may read the repository.
        NotMirrored = "not_mirrored", "The GitHub App can't read this repository",
        /// GitHub didn't answer just now.
        Unknown = "unknown", "GitHub didn't answer",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(overlap: Overlap, held: bool) -> GateFacts {
        GateFacts {
            overlap,
            session: None,
            held_by_others: held,
            overridden: false,
        }
    }

    #[test]
    fn the_gate_s_table() {
        assert_eq!(
            gate_verdict(&facts(Overlap::Warn, false)),
            GateVerdict::Pass
        );
        assert_eq!(
            gate_verdict(&facts(Overlap::Block, false)),
            GateVerdict::Pass
        );
        assert_eq!(
            gate_verdict(&facts(Overlap::Warn, true)),
            GateVerdict::NeedsPerson
        );
        assert_eq!(
            gate_verdict(&facts(Overlap::Block, true)),
            GateVerdict::Refuse
        );
        for state in [SessionState::TakenOver, SessionState::Revoked] {
            for overlap in [Overlap::Warn, Overlap::Block] {
                for held in [false, true] {
                    let f = GateFacts {
                        session: Some(state),
                        overridden: true,
                        ..facts(overlap, held)
                    };
                    assert_eq!(gate_verdict(&f), GateVerdict::Refuse, "{f:?}");
                }
            }
        }
        let live = GateFacts {
            session: Some(SessionState::Working),
            ..facts(Overlap::Warn, false)
        };
        assert_eq!(gate_verdict(&live), GateVerdict::Pass);
    }

    #[test]
    fn an_override_lets_a_warn_repository_merge_but_never_lifts_a_refusal() {
        let warn = GateFacts {
            overridden: true,
            ..facts(Overlap::Warn, true)
        };
        assert_eq!(gate_verdict(&warn), GateVerdict::Overridden);
        let block = GateFacts {
            overridden: true,
            ..facts(Overlap::Block, true)
        };
        assert_eq!(gate_verdict(&block), GateVerdict::Refuse);
    }

    #[test]
    fn conclusions_are_never_ones_github_counts_as_passed() {
        assert_eq!(gate_conclusion(GateVerdict::NeedsPerson), "action_required");
        assert_eq!(gate_conclusion(GateVerdict::Refuse), "failure");
        assert_eq!(gate_conclusion(GateVerdict::Pass), "success");
        assert_eq!(gate_conclusion(GateVerdict::Overridden), "success");
    }

    #[test]
    fn the_session_trailer_is_read_from_the_last_paragraph() {
        let id = "5e55a1c0-0000-4000-8000-000000000001";
        let msg = format!(
            "Fix the parser\n\nLonger text.\n\n{}\n",
            session_trailer_line(id)
        );
        assert_eq!(session_trailer(&msg), Some(id));
        let with_others =
            format!("Fix\n\nSigned-off-by: A <a@b>\nagent-sync-session:  {id} \nCo-authored-by: B");
        assert_eq!(session_trailer(&with_others), Some(id));
        // Only the last paragraph holds trailers.
        let early = format!("Fix\n\n{}\n\nMore text here.", session_trailer_line(id));
        assert_eq!(session_trailer(&early), None);
        assert_eq!(session_trailer("Fix it"), None);
        assert_eq!(session_trailer("Fix\n\nAgent-Sync-Session:"), None);
        // The last one wins.
        let two = "x\n\nAgent-Sync-Session: a\nAgent-Sync-Session: b";
        assert_eq!(session_trailer(two), Some("b"));
        // A one-line message that is itself a trailer counts, as in git.
        assert_eq!(session_trailer("Agent-Sync-Session: c"), Some("c"));
    }
}
