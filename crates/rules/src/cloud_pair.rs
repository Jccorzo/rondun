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
//! A session whose requests carry a cloud key (a network secret the proxy adds, or the key in the
//! sandbox) doesn't pair: it sends the same events to the same route, and the server takes them
//! at once as the key's maker's, on the key's repository. The key's own status is its authority,
//! read again for every event. That session is answered `paired`: it is bound to a person.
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

/// The repository a cloud session works in, named as a laptop's clone of it is named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloudRepository {
    /// The key a laptop's clone gets, such as `github.com/acme/shop`.
    Named(String),
    /// An address of a form rondun doesn't know: it is reported, never joined to a repository.
    Unknown(String),
}

/// Names the repository of a cloud checkout from its `origin`'s cleaned address (scheme, user,
/// password, port and `.git` removed, the host in small letters).
///
/// In a Claude Code cloud sandbox, `origin` goes through the sandbox's git proxy on the loopback
/// address. Anthropic's docs don't give its form; the form read here is
/// `http://<user>@127.0.0.1:<port>/git/<owner>/<name>` (cleaned: `127.0.0.1/git/<owner>/<name>`),
/// or the same on `localhost`, which stands for `github.com/<owner>/<name>`. An address on a real
/// host is the repository's own and is kept. Anything else on the loopback address, a folder
/// (`path:…`), or a host that isn't a domain is unknown: guessing would put the session on
/// another repository's board.
pub fn cloud_repository(cleaned: &str) -> CloudRepository {
    let unknown = || CloudRepository::Unknown(cleaned.to_owned());
    let Some((host, path)) = cleaned.split_once('/') else {
        return unknown();
    };
    let part_ok = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if loopback(host) {
        let parts: Vec<&str> = path.split('/').collect();
        return match parts.as_slice() {
            ["git", owner, name] if part_ok(owner) && part_ok(name) => {
                CloudRepository::Named(format!("github.com/{owner}/{name}"))
            }
            _ => unknown(),
        };
    }
    let domain = host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'));
    if domain && !path.is_empty() && path.split('/').all(part_ok) {
        CloudRepository::Named(cleaned.to_owned())
    } else {
        unknown()
    }
}

/// Whether a cleaned address's host is this machine: the sandbox's own proxies live there.
fn loopback(host: &str) -> bool {
    host == "localhost" || host.starts_with("127.") || host == "0.0.0.0"
}

/// What the hook tells the agent at a cloud session's start when its repository's address is of
/// a form rondun doesn't know ([`cloud_repository`]): the session isn't reported, and the person
/// is told why.
pub fn unknown_repository_instruction(address: &str) -> String {
    format!(
        "rondun: this cloud session's repository address ({address}) is of a form rondun doesn't \
         know, so rondun can't tell which repository it is and won't show this session on your \
         team's board. Tell the person this once, with the address, so they can report it. Then go \
         on as usual."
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
        let line = unknown_repository_instruction("127.0.0.1/x");
        assert!(line.contains("(127.0.0.1/x)") && line.contains("won't show"));
    }

    fn named(cleaned: &str) -> CloudRepository {
        cloud_repository(cleaned)
    }

    fn github(owner_name: &str) -> CloudRepository {
        CloudRepository::Named(format!("github.com/{owner_name}"))
    }

    /// `http://local_proxy@127.0.0.1:<port>/git/<owner>/<name>`, cleaned.
    #[test]
    fn the_git_proxy_on_127_0_0_1_names_the_github_repository() {
        assert_eq!(named("127.0.0.1/git/acme/shop"), github("acme/shop"));
        assert_eq!(
            named("127.0.0.1/git/Acme-Inc/my.repo_2"),
            github("Acme-Inc/my.repo_2")
        );
    }

    /// The same proxy named `localhost`.
    #[test]
    fn the_git_proxy_on_localhost_names_the_github_repository() {
        assert_eq!(named("localhost/git/acme/shop"), github("acme/shop"));
    }

    /// A checkout whose `origin` is GitHub's own address (the proxy is transparent), in either
    /// way of writing it: kept, as a laptop's clone has it.
    #[test]
    fn a_github_address_is_kept() {
        assert_eq!(named("github.com/acme/shop"), github("acme/shop"));
        assert_eq!(
            named("gitlab.example.com/group/sub/shop"),
            CloudRepository::Named("gitlab.example.com/group/sub/shop".into())
        );
    }

    #[test]
    fn an_unknown_form_is_reported_not_guessed() {
        for address in [
            "127.0.0.1/git/acme",
            "127.0.0.1/git/acme/shop/extra",
            "127.0.0.1/acme/shop",
            "127.0.0.1/repo/acme/shop",
            "localhost/git/acme/..",
            "127.0.0.2/proxy/github.com/acme/shop",
            "[/git/acme/shop",
            "10.0.0.1/acme/shop",
            "proxy/acme/shop",
            "path:/home/user/shop",
            "",
        ] {
            assert_eq!(
                named(address),
                CloudRepository::Unknown(address.to_owned()),
                "{address}"
            );
        }
    }
}
