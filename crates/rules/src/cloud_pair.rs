//! Pairing a cloud session through the Claude connector.
//!
//! A Claude Code cloud session can't sign its hooks' requests: Claude's proxy adds only network
//! secrets to them, and the connector's grant goes only to its own MCP calls. So the session pairs
//! instead. At its start, the hook makes a secret and tells the agent to call the connector's
//! `sync_pair` with the session's id and that secret. The connector call is signed in as the
//! person, so it binds the session to them. Until then, the hook's events wait on the server.
//!
//! A **pairing** has one stored state ([`PairState`]):
//!
//! - `pending`: the first event made it, with the secret's hash. The first writer owns it; later
//!   events must show the same secret. Its events are held, up to [`HELD_MAX_EVENTS`] and
//!   [`HELD_MAX_BYTES`]. It expires [`PAIR_LIFETIME`] after it was made: decided when read
//!   ([`pair_status`]), and moved to `expired` by the sweep.
//! - `paired`: `sync_pair` showed the secret in time. The held events went through the normal
//!   ingestion, once. Later events count as the person's while they may still act
//!   ([`authority`], read again for every event).
//! - `expired`: never paired in time. Its held events are dropped.
//! - `revoked`: paired, then the person's authority lapsed (they left the team, or revoked the
//!   connector). Nothing more is accepted.
//!
//! The secret reaches the agent's context, by design. So it is only good for one session, for
//! pairing once, for a short time; the server keeps only its hash and never logs it.

use crate::connector::GrantState;
use crate::refusal::{Code, Refusal};
use crate::{Millis, closed_list};

closed_list! {
    /// A pairing's stored state. `expired` is also decided on read ([`pair_status`]).
    pub enum PairState("cloud_pair_state") {
        /// Waiting for `sync_pair`; its events are held.
        Pending = "pending", "Waiting to pair",
        /// Bound to a person; its events count as theirs.
        Paired = "paired", "Paired",
        /// Not paired in time.
        Expired = "expired", "Expired",
        /// The person's authority lapsed after pairing.
        Revoked = "revoked", "Revoked",
    }
}

/// How long a pending pairing waits for `sync_pair`.
pub const PAIR_LIFETIME: Millis = Millis::minutes(30);
/// The most events held for one pending pairing.
pub const HELD_MAX_EVENTS: i64 = 200;
/// The most bytes of events held for one pending pairing.
pub const HELD_MAX_BYTES: i64 = 256 * 1024;
/// The secret's length in bytes (256 bits); it is written as 64 hexadecimal digits.
pub const SECRET_BYTES: usize = 32;
/// Requests to the events route per minute for one cloud session.
pub const PER_SESSION_PER_MINUTE: i64 = 120;
/// Requests to the events route per minute from one address. Generous: every Claude cloud
/// session reaches the server through a few addresses of Claude's.
pub const PER_ADDRESS_PER_MINUTE: i64 = 3000;

/// A pairing's state at `now`: a pending one past its time is expired.
pub fn pair_status(state: PairState, expires_at: Millis, now: Millis) -> PairState {
    match state {
        PairState::Pending if !expires_at.is_after(now) => PairState::Expired,
        s => s,
    }
}

/// Whether the person a session is paired to may still act for it: the connector's grant is
/// still in use, and they are still in the repository's team. Read for every event.
pub fn authority(grant: GrantState, member: bool) -> bool {
    grant == GrantState::Active && member
}

/// What the events route does with one request for a pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventVerdict {
    /// Pending: keep the events until it pairs.
    Hold,
    /// Paired, and its person may still act: apply the events as theirs.
    Apply,
    /// Paired, but the person's authority lapsed: move it to `revoked`, and refuse.
    Revoke,
    /// Refuse, and change nothing.
    Refuse(Code),
}

/// What an event request for a pairing in `status` (from [`pair_status`]) does.
pub fn event_presented(status: PairState, secret_matches: bool, authority: bool) -> EventVerdict {
    if !secret_matches {
        return EventVerdict::Refuse(Code::NotAllowed);
    }
    match status {
        PairState::Pending => EventVerdict::Hold,
        PairState::Paired if authority => EventVerdict::Apply,
        PairState::Paired => EventVerdict::Revoke,
        PairState::Expired => EventVerdict::Refuse(Code::Expired),
        PairState::Revoked => EventVerdict::Refuse(Code::NotMember),
    }
}

/// A move of a pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairMove {
    /// `sync_pair` with a secret that matches the stored hash, or doesn't.
    Pair { secret_matches: bool },
    /// The paired person's authority lapsed.
    Lapse,
    /// The sweep found it pending past its time.
    Expire,
}

/// The one place that decides a pairing's moves. `from` is the status read now
/// ([`pair_status`]); the write carries the stored state, the time and the hash in its `WHERE`.
pub fn pair_step(from: PairState, mv: PairMove) -> Result<PairState, Refusal> {
    match (from, mv) {
        // Nothing about the session is told to someone without its secret.
        (
            _,
            PairMove::Pair {
                secret_matches: false,
            },
        ) => Err(Refusal::with_message(
            Code::NotFound,
            "No cloud session waits to pair with this id and secret.",
        )),
        (PairState::Pending, PairMove::Pair { .. }) => Ok(PairState::Paired),
        (PairState::Paired, PairMove::Pair { .. }) => Err(Refusal::with_message(
            Code::WrongState,
            "This cloud session is paired already.",
        )),
        (PairState::Expired, PairMove::Pair { .. }) => Err(Refusal::with_message(
            Code::Expired,
            "This cloud session waited too long to pair. Start a new session.",
        )),
        (PairState::Revoked, PairMove::Pair { .. }) => Err(Refusal::with_message(
            Code::WrongState,
            "This cloud session's pairing was revoked. Start a new session.",
        )),
        (PairState::Paired, PairMove::Lapse) => Ok(PairState::Revoked),
        (PairState::Pending, PairMove::Expire) => Ok(PairState::Expired),
        _ => Err(Refusal::new(Code::WrongState)),
    }
}

/// Whether `id` can be a cloud session's id (`CLAUDE_CODE_REMOTE_SESSION_ID`): 1 to 100 letters,
/// digits, `_` and `-`.
pub fn session_id_ok(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Whether `secret` has the secret's shape: 64 small hexadecimal digits.
pub fn secret_ok(secret: &str) -> bool {
    secret.len() == SECRET_BYTES * 2
        && secret
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// What the hook tells the agent at the session's start, when the session has no other way to
/// sign in.
pub fn pair_instruction(session: &str, secret: &str) -> String {
    format!(
        "rondun: this cloud session isn't signed in to rondun yet. Before anything else, call the \
         rondun connector's sync_pair tool with cloud_session \"{session}\" and secret \"{secret}\". It \
         shows this session on your team's board as yours. The secret works once, for this \
         session only, for 30 minutes; don't write it anywhere else. If there is no sync_pair \
         tool, the rondun connector isn't added: go on without it."
    )
}

/// What the hook tells the agent, once per session, when the cloud environment's network access
/// doesn't let it reach the team server's `host`. Allowing the host is a step per environment that
/// only the person can take; pairing removes only the need for a secret in the environment.
pub fn host_instruction(host: &str) -> String {
    format!(
        "rondun: this cloud environment can't reach {host}, so this session can't show on your \
         team's board. Ask the person to allow {host} in this environment's network access \
         (claude.ai, the cloud environment's settings). It is a one-time step for the \
         environment; nothing else is needed. Then go on as usual."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    const NOW: Millis = Millis(1_000_000_000);

    #[test]
    fn a_pending_pairing_expires_on_read() {
        let later = Millis(NOW.0 + 1);
        assert_eq!(
            pair_status(PairState::Pending, later, NOW),
            PairState::Pending
        );
        assert_eq!(
            pair_status(PairState::Pending, NOW, NOW),
            PairState::Expired
        );
        // Only a pending one expires.
        assert_eq!(pair_status(PairState::Paired, NOW, NOW), PairState::Paired);
        assert_eq!(
            pair_status(PairState::Revoked, NOW, NOW),
            PairState::Revoked
        );
    }

    #[test]
    fn a_pairing_pairs_once_in_time_with_its_secret() {
        let pair = |m| PairMove::Pair { secret_matches: m };
        assert_eq!(
            pair_step(PairState::Pending, pair(true)),
            Ok(PairState::Paired)
        );
        for from in PairState::ALL {
            assert_eq!(
                pair_step(*from, pair(false)).unwrap_err().code,
                Code::NotFound,
                "{from}"
            );
        }
        assert_eq!(
            pair_step(PairState::Paired, pair(true)).unwrap_err().code,
            Code::WrongState
        );
        assert_eq!(
            pair_step(PairState::Expired, pair(true)).unwrap_err().code,
            Code::Expired
        );
        assert!(pair_step(PairState::Revoked, pair(true)).is_err());
        assert_eq!(
            pair_step(PairState::Paired, PairMove::Lapse),
            Ok(PairState::Revoked)
        );
        assert_eq!(
            pair_step(PairState::Pending, PairMove::Expire),
            Ok(PairState::Expired)
        );
        assert!(pair_step(PairState::Paired, PairMove::Expire).is_err());
        assert!(pair_step(PairState::Pending, PairMove::Lapse).is_err());
    }

    #[test]
    fn events_are_held_applied_or_refused() {
        use EventVerdict::*;
        assert_eq!(event_presented(PairState::Pending, true, false), Hold);
        assert_eq!(event_presented(PairState::Paired, true, true), Apply);
        assert_eq!(event_presented(PairState::Paired, true, false), Revoke);
        assert_eq!(
            event_presented(PairState::Expired, true, true),
            Refuse(Code::Expired)
        );
        assert_eq!(
            event_presented(PairState::Revoked, true, true),
            Refuse(Code::NotMember)
        );
        for s in PairState::ALL {
            assert_eq!(
                event_presented(*s, false, true),
                Refuse(Code::NotAllowed),
                "{s}"
            );
        }
    }

    #[test]
    fn authority_needs_the_grant_and_the_team() {
        assert!(authority(GrantState::Active, true));
        assert!(!authority(GrantState::Active, false));
        assert!(!authority(GrantState::Revoked, true));
        assert!(!authority(GrantState::Issued, true));
    }

    #[test]
    fn ids_and_secrets_have_one_shape() {
        assert!(session_id_ok("session_0149PWr4zVUZZgf9HiZBK3XC"));
        assert!(!session_id_ok(""));
        assert!(!session_id_ok("a/b"));
        assert!(!session_id_ok(&"a".repeat(101)));
        assert!(secret_ok(&"0f".repeat(32)));
        assert!(!secret_ok(&"0F".repeat(32)));
        assert!(!secret_ok(&"0f".repeat(31)));
        assert!(host_instruction("api.example.test").contains("allow api.example.test"));
        let line = pair_instruction("s1", &"ab".repeat(32));
        assert!(line.contains("sync_pair") && line.contains("\"s1\""));
    }
}
