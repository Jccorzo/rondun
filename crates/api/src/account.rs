//! Signing in with an email code, a person's sign-in methods, the machine-approval page, and the
//! invitation page. The rules are in `rules::email`, `rules::limit` and `rules::people`; this is
//! their JSON.
//!
//! Every route here is called by the web app with its cookie (`Caller::Browser`), signed out
//! for the sign-in page, the email routes and the invitation preview. A refusal is an
//! [`crate::ErrorBody`]; `rate_limited` carries `retry_after_ms`.

use crate::common::*;
use crate::views::ActionView;
use crate::word::{OpenWord, Word};
use rules::email::{EmailCodePurpose, EmailOutcome, EmailService};
use rules::people::{InvitationStatus, Role, SignInDecision, SignInStatus};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// ---- The sign-in page ----

/// `GET /v0/auth/methods`, signed out: which buttons the sign-in page shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AuthMethods {
    pub server_time: Time,
    /// Whether "Continue with email" works now. `off` and `paused` show `email_note`.
    pub email: OpenWord<EmailService>,
    /// Whether "Continue with GitHub" is offered (`GET /v0/auth/github`).
    pub github: bool,
    /// Why email sign-in is off or paused (`rules::email::email_available`); `None` while on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_note: Option<String>,
}

/// `POST /v0/auth/email/start`: send a six-digit code and a link to an address.
///
/// The answer sets the browser-binding cookie (`rules::email::BINDING_COOKIE`, 15 minutes):
/// the code and the link work only in this browser. Starting again for the same address
/// replaces the code, no sooner than `resend_after`. The answer is the same whether the address
/// has an account or not.
///
/// For `add_email` the person is signed in, and the address is added to their account when the
/// code is right. Refused `email_off` while email is off or paused, `bad_input` for an address
/// `rules::email::fold` refuses, `rate_limited` past a limit of `rules::email::CODE_START_LIMITS`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailCodeStart {
    /// As typed; the server folds it.
    pub email: String,
    pub purpose: Word<EmailCodePurpose>,
    /// Where to go once signed in: a path on the web app (`rules::email::next_ok`), such as
    /// `/invitations/<id>` or `/device?code=ABCD-EFGH`. Anything else is dropped for `/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// The answer to [`EmailCodeStart`]: the page asks for the code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailCodeStarted {
    pub server_time: Time,
    /// The address as typed, for "We sent a code to {email}".
    pub sent_to: String,
    /// When the code and the link stop working.
    pub expires_at: Time,
    /// When "Send a new code" works.
    pub resend_after: Time,
}

/// `POST /v0/auth/email/verify`: the code typed on the page. The code is found by the
/// browser-binding cookie, never by the address.
///
/// A wrong code answers `bad_input` with the tries left, the fifth `wrong_state`; a code of
/// another browser `not_allowed`; no live code in this browser `not_found`
/// (`rules::email::email_code_step`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailCodeVerify {
    /// As typed; the server keeps only its digits (`rules::email::normalize_code`).
    pub code: String,
}

/// `POST /v0/auth/email/link`: the page the email's button opens
/// (`/sign-in/email#<id>.<secret>`) sends what follows `#`, so a mail scanner that opens the
/// link signs nobody in. It needs the same browser-binding cookie as the code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailLinkVerify {
    pub id: EmailCodeId,
    pub secret: String,
}

/// `POST /v0/auth/email/register`: the name of a new account, after a right code for an
/// address without one (`needs_name`). Makes the account and its personal workspace, and signs
/// in. A name `rules::people::person_name` refuses is `bad_input`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailRegister {
    pub name: String,
}

/// The answer to a right code, a link, or a registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailVerified {
    pub server_time: Time,
    /// `signed_in` (the session cookie is set), `needs_name` (ask the name, then
    /// [`EmailRegister`]), or `email_added` (to the signed-in account).
    pub outcome: OpenWord<EmailOutcome>,
    /// Where to go now: the start's `next`, or `/`.
    pub next: String,
    /// For `needs_name`: the name field's first value (`rules::email::name_from_address`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_suggestion: Option<String>,
    /// Who is signed in, for `signed_in` and `email_added`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<PersonRef>,
}

// ---- Sign-in methods ----

/// The signed-in person's ways to sign in: `GET /v0/me/account`, and the answer to removing one.
/// Connecting GitHub is the server's own page `rules::people::GITHUB_CONNECT_PATH`, not a JSON
/// route; adding an address is [`EmailCodeStart`] with `add_email`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountMethods {
    pub person: PersonRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<EmailMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<GithubMethod>,
    /// `add_email`, `remove_email`, `connect_github`, `remove_github`
    /// (`rules::actions::account_actions`).
    pub actions: Vec<ActionView>,
}

/// A verified address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EmailMethod {
    /// As the person typed it.
    pub email: String,
    pub verified_at: Time,
}

/// A connected GitHub account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GithubMethod {
    pub login: String,
}

/// `POST /v0/me/account/email/remove`: the address the person saw. Another address now is
/// `stale` with the methods as they are; the last method is `last_method`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountEmailRemove {
    pub email: String,
}

/// `POST /v0/me/account/github/remove`: the login the person saw, as for the address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AccountGithubRemove {
    pub login: String,
}

// ---- The machine-approval page ----

/// A machine's sign-in code as the approval page shows it (`/device?code=ABCD-EFGH`):
/// `GET /v0/sign-ins/{code}/preview` and the answer to [`SignInDecide`]. The path's code is
/// `rules::email::normalize_approve_code`'s form; an unknown code is `not_found`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SignInApproval {
    pub code: String,
    /// The name the machine gave in `sign_in_start`.
    pub machine_name: String,
    pub status: OpenWord<SignInStatus>,
    pub expires_at: Time,
    /// The reader, who the machine signs in as.
    pub person: PersonRef,
    /// `approve_sign_in` and `refuse_sign_in` (`rules::actions::sign_in_actions`).
    pub actions: Vec<ActionView>,
}

/// `POST /v0/sign-ins/{code}/decide`: approve or refuse. Sent again it gets the same answer
/// (`rules::people::sign_in_decide`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SignInDecide {
    pub decision: Word<SignInDecision>,
}

// ---- Invitations ----

/// `POST /v0/invitations/{invitation}/resend`, in the browser or the desktop app: a new email
/// with a new link; the old link stops working. `sent_count` is the count the admin saw: when
/// it moved, a retry of a send that went through gets the invitation as it is, anything else
/// `stale` (`rules::people::InvitationMove::Resend`). Every 409 (`stale`, `wrong_state`,
/// `expired`) carries the invitation as it is now (`Current::Invitation`); for one no longer
/// open the message says what happened to it (`rules::people::invitation_refusal`). Revoke
/// answers the same way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvitationResend {
    pub sent_count: i32,
}

/// `POST /v0/invitations/{invitation}/preview`: the invitation page asks what the link is,
/// signed in or not. The secret is the link's; a wrong or replaced one is `not_found` with
/// `rules::people::INVITATION_LINK_DEAD`. The first preview with the right secret while the
/// invitation is open records `opened_at` (`rules::people::records_opening`) and wakes the
/// team's feed (`crate::me_feed`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvitationPreviewRequest {
    pub secret: String,
}

/// What the invitation page shows: "Join {team} as {role}?".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvitationPreview {
    pub id: InvitationId,
    pub team: TeamId,
    pub team_name: String,
    pub role: OpenWord<Role>,
    pub invited_by: PersonRef,
    pub status: OpenWord<InvitationStatus>,
    pub expires_at: Time,
    /// For an invitation by email: its address, as the inviter typed it. Only that address
    /// accepts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// The reader, when signed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<PersonRef>,
    /// `accept_invitation` for this reader (`rules::actions::accept_actions`).
    pub actions: Vec<ActionView>,
}
