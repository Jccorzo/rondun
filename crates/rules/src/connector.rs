//! The Claude connector: a person lets an OAuth client (Claude, through claude.ai's Connectors)
//! call the team server's MCP endpoint for them.
//!
//! A **grant** is one person's yes to one client. It has one stored state ([`GrantState`]), and
//! its tokens belong to a *generation*: the code makes generation 1, each refresh makes the next.
//! Only the grant's current generation works. What a presented code or refresh token does is
//! decided here ([`code_presented`], [`refresh_presented`], [`access_allowed`]); the server
//! carries the old state and generation in the `WHERE` of the write that moves the grant.
//!
//! - A code is used once. A code that comes back after it was used revokes the grant: someone
//!   else may have it.
//! - A refresh token is used once. One of an older generation coming back revokes the grant.
//! - The person's teams and role are never in the grant: the server reads them on every call,
//!   so a person removed from a team loses it at once.
//! - Expiry is decided when read, with the database's clock.

use crate::actions::{Action, Allowed, Surface, no, yes};
use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// A grant's stored state.
    pub enum GrantState("connector_grant_state") {
        /// The person said yes; the authorization code went to the client and wasn't used yet.
        Issued = "issued", "Waiting for Claude",
        /// The code was used: tokens of the grant's current generation work.
        Active = "active", "Connected",
        /// Revoked by the person, or because a used code or an old refresh token came back.
        Revoked = "revoked", "Revoked",
    }
}

closed_list! {
    /// Why a grant was revoked.
    pub enum RevokedWhy("connector_revoked_why") {
        Person = "person", "Revoked by its person",
        CodeReused = "code_reused", "Its authorization code was used twice",
        RefreshReused = "refresh_reused", "An old refresh token was used again",
    }
}

closed_list! {
    /// A grant as every reader sees it. `expired` is decided on read, never stored.
    pub enum GrantStatus("connector_grant_status") {
        Issued = "issued", "Waiting for Claude",
        Active = "active", "Connected",
        Expired = "expired", "Expired",
        Revoked = "revoked", "Revoked",
    }
}

closed_list! {
    /// How the server knows a client.
    pub enum ClientKind("connector_client_kind") {
        /// Registered through the registration endpoint (RFC 7591); its id is made by the server.
        Registered = "registered", "Registered",
        /// Its id is an HTTPS URL of a metadata document the server reads (Claude's own client).
        MetadataDocument = "metadata_document", "Metadata document",
    }
}

closed_list! {
    /// A token of a grant.
    pub enum TokenKind("connector_token_kind") {
        Access = "access", "Access token",
        Refresh = "refresh", "Refresh token",
    }
}

/// How long an authorization code may wait for the client.
pub const CODE_LIFETIME: Millis = Millis::minutes(5);
/// How long an access token works.
pub const ACCESS_LIFETIME: Millis = Millis::hours(1);
/// How long a refresh token works; each refresh gives a new one for this long.
pub const REFRESH_LIFETIME: Millis = Millis::days(30);

/// The only scope: the person's teams through the connector's tools.
pub const SCOPE: &str = "rondun";
/// The scope that asks for a refresh token; listed in the authorization server's metadata only.
pub const OFFLINE_SCOPE: &str = "offline_access";

/// A grant's status at `now`. Server and web read this; only `active` serves calls.
/// `refresh_expires_at`: the current generation's refresh token's end, `None` before the code is
/// used.
pub fn grant_status(
    state: GrantState,
    code_expires_at: Millis,
    refresh_expires_at: Option<Millis>,
    now: Millis,
) -> GrantStatus {
    match state {
        GrantState::Revoked => GrantStatus::Revoked,
        GrantState::Issued if code_expires_at.is_after(now) => GrantStatus::Issued,
        GrantState::Issued => GrantStatus::Expired,
        GrantState::Active if refresh_expires_at.is_some_and(|t| t.is_after(now)) => {
            GrantStatus::Active
        }
        GrantState::Active => GrantStatus::Expired,
    }
}

/// What presenting a code or a refresh token does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presented {
    /// Move the grant on: `issued → active` for a code, the next generation for a refresh.
    Move,
    /// Refuse (`invalid_grant`), and change nothing.
    Refuse,
    /// Refuse, and revoke the grant: a used code or an old refresh token came back.
    Revoke(RevokedWhy),
}

/// An authorization code was presented. `code_live`: its time hasn't run out.
pub fn code_presented(state: GrantState, code_live: bool) -> Presented {
    match state {
        GrantState::Issued if code_live => Presented::Move,
        GrantState::Issued => Presented::Refuse,
        GrantState::Active => Presented::Revoke(RevokedWhy::CodeReused),
        GrantState::Revoked => Presented::Refuse,
    }
}

/// A refresh token of `generation` was presented to a grant at `current`. `token_live`: its time
/// hasn't run out.
pub fn refresh_presented(
    state: GrantState,
    generation: i32,
    current: i32,
    token_live: bool,
) -> Presented {
    match state {
        GrantState::Active if generation < current => Presented::Revoke(RevokedWhy::RefreshReused),
        GrantState::Active if generation == current && token_live => Presented::Move,
        GrantState::Active | GrantState::Issued | GrantState::Revoked => Presented::Refuse,
    }
}

/// Whether an access token of `generation` works for a grant at `current`.
pub fn access_allowed(state: GrantState, generation: i32, current: i32, token_live: bool) -> bool {
    state == GrantState::Active && generation == current && token_live
}

/// The guard for a person revoking a grant: only the grant's own person. Revoking a revoked
/// grant answers the same again.
pub fn grant_revoke(_from: GrantState, actor_is_person: bool) -> Result<GrantState, Refusal> {
    if !actor_is_person {
        return refuse(Code::NotFound);
    }
    Ok(GrantState::Revoked)
}

/// The actions on a grant, for its person on `surface`.
pub fn grant_actions(status: GrantStatus, surface: Surface) -> Vec<Allowed> {
    let a = Action::RevokeConnectorGrant;
    vec![match status {
        GrantStatus::Revoked => no(a, "It is revoked already."),
        GrantStatus::Expired => no(a, "It has expired already."),
        _ if surface != Surface::Browser => no(a, "Only you, in the browser, can disconnect it."),
        _ => yes(a),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Millis = Millis(1_000_000_000);

    #[test]
    fn status_is_decided_on_read() {
        let later = Millis(NOW.0 + 1);
        assert_eq!(
            grant_status(GrantState::Issued, later, None, NOW),
            GrantStatus::Issued
        );
        assert_eq!(
            grant_status(GrantState::Issued, NOW, None, NOW),
            GrantStatus::Expired
        );
        assert_eq!(
            grant_status(GrantState::Active, NOW, Some(later), NOW),
            GrantStatus::Active
        );
        assert_eq!(
            grant_status(GrantState::Active, NOW, Some(NOW), NOW),
            GrantStatus::Expired
        );
        assert_eq!(
            grant_status(GrantState::Revoked, later, Some(later), NOW),
            GrantStatus::Revoked
        );
    }

    #[test]
    fn a_code_is_used_once_and_its_reuse_revokes_the_grant() {
        assert_eq!(code_presented(GrantState::Issued, true), Presented::Move);
        assert_eq!(code_presented(GrantState::Issued, false), Presented::Refuse);
        assert_eq!(
            code_presented(GrantState::Active, true),
            Presented::Revoke(RevokedWhy::CodeReused)
        );
        assert_eq!(code_presented(GrantState::Revoked, true), Presented::Refuse);
    }

    #[test]
    fn a_refresh_token_rotates_and_an_old_one_revokes_the_grant() {
        assert_eq!(
            refresh_presented(GrantState::Active, 2, 2, true),
            Presented::Move
        );
        assert_eq!(
            refresh_presented(GrantState::Active, 2, 2, false),
            Presented::Refuse
        );
        for live in [true, false] {
            assert_eq!(
                refresh_presented(GrantState::Active, 1, 2, live),
                Presented::Revoke(RevokedWhy::RefreshReused)
            );
        }
        assert_eq!(
            refresh_presented(GrantState::Revoked, 2, 2, true),
            Presented::Refuse
        );
        assert_eq!(
            refresh_presented(GrantState::Issued, 0, 0, true),
            Presented::Refuse
        );
    }

    #[test]
    fn only_the_current_generation_of_an_active_grant_calls() {
        assert!(access_allowed(GrantState::Active, 3, 3, true));
        assert!(!access_allowed(GrantState::Active, 3, 3, false));
        assert!(!access_allowed(GrantState::Active, 2, 3, true));
        assert!(!access_allowed(GrantState::Revoked, 3, 3, true));
        assert!(!access_allowed(GrantState::Issued, 0, 0, true));
    }

    #[test]
    fn only_its_person_revokes_a_grant_in_the_browser() {
        assert_eq!(
            grant_revoke(GrantState::Active, true),
            Ok(GrantState::Revoked)
        );
        assert_eq!(
            grant_revoke(GrantState::Revoked, true),
            Ok(GrantState::Revoked)
        );
        assert!(grant_revoke(GrantState::Active, false).is_err());
        assert!(grant_actions(GrantStatus::Active, Surface::Browser)[0].allowed);
        assert!(!grant_actions(GrantStatus::Active, Surface::Agent)[0].allowed);
        assert!(!grant_actions(GrantStatus::Revoked, Surface::Browser)[0].allowed);
    }
}
