//! People, teams and machines on the server (plan 01, 3.2): roles, invitations, sign-in codes and
//! machines.

use crate::actions::Surface;
use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// A person's role in a team.
    pub enum Role("role") {
        Owner = "owner", "Owner",
        Admin = "admin", "Admin",
        Member = "member", "Member",
    }
}

impl Role {
    /// Owners and admins manage people, machines and settings.
    pub fn is_admin(self) -> bool {
        matches!(self, Role::Owner | Role::Admin)
    }
}

closed_list! {
    /// The role an invitation gives. Nobody is invited as owner.
    pub enum InvitedRole("invited_role") {
        Admin = "admin", "Admin",
        Member = "member", "Member",
    }
}

closed_list! {
    /// An invitation's stored state.
    pub enum InvitationState("invitation_state") {
        Open = "open", "Open",
        Accepted = "accepted", "Accepted",
        Revoked = "revoked", "Revoked",
    }
}

closed_list! {
    /// An invitation as screens show it: `expired` is decided on read, never stored.
    pub enum InvitationStatus("invitation_status") {
        Open = "open", "Open",
        Expired = "expired", "Expired",
        Accepted = "accepted", "Accepted",
        Revoked = "revoked", "Revoked",
    }
}

/// How long an invitation can be accepted, from when it is made or last sent again:
/// `expires_at` is [`invitation_expires_at`] of the insert's `now()`, and "Send again" sets it
/// again in its own guarded `UPDATE` ([`InvitationMove::Resend`]), so the invitee gets a fresh
/// 48 hours with the new link. An invitation stored while the lifetime was 7 days keeps the
/// `expires_at` it was stored with until it is sent again.
pub const INVITATION_LIFETIME: Millis = Millis::hours(48);

/// When an invitation made, or sent again, at `now` runs out: `now + INVITATION_LIFETIME`. The
/// one definition for the insert and for "Send again" (`expires_at = now() + interval '48
/// hours'`, with the database's `now()`).
pub fn invitation_expires_at(now: Millis) -> Millis {
    now + INVITATION_LIFETIME
}

/// An invitation's status at `now`.
pub fn invitation_status(
    state: InvitationState,
    expires_at: Millis,
    now: Millis,
) -> InvitationStatus {
    match state {
        InvitationState::Accepted => InvitationStatus::Accepted,
        InvitationState::Revoked => InvitationStatus::Revoked,
        InvitationState::Open if expires_at.is_after(now) => InvitationStatus::Open,
        InvitationState::Open => InvitationStatus::Expired,
    }
}

/// Whether an invitation in this status is listed: only an open invitation that has not run
/// out. Accepted, revoked and ran-out invitations stay in the database but are listed to
/// nobody (`api::MembersAnswer.invitations`); a 409 still carries one as it is now
/// (`api::Current::Invitation`), so a late move can say what happened to it. `status` is
/// [`invitation_status`] at the time of the read, so a row leaves the list the moment its
/// `expires_at` passes: the server's list reads `WHERE` [`crate::sql::invitation_listed`],
/// and a client drops a listed row once its `expires_at` is not after its own `now`.
///
/// A ran-out invitation had no action left (`actions::invitation_actions` allows "Send again"
/// and "Revoke" only while it is open), so hiding it takes nothing away: the address is invited
/// again, and the new invitation replaces the ran-out one ([`may_invite_address`]).
pub fn invitation_listed(status: InvitationStatus) -> bool {
    status == InvitationStatus::Open
}

/// The line of an open invitation that says when it runs out, from `expires_at` and the
/// reader's `now`, on the reader's own clock like every other time on a screen:
///
/// - under an hour: "Runs out in 25 minutes" ("Runs out in a minute" under two);
/// - under a day: "Runs out in 5 hours" ("Runs out in an hour" under two);
/// - from a day: "Runs out tomorrow at 09:00", or "Runs out on Sat 19 Dec at 09:00" for a later
///   day (an invitation stored with the old 7 days), the day and the time on the reader's clock.
///
/// `offset_minutes`: the reader's offset from UTC at `now`, as for `stop::limit_reset_line`.
/// The email has no reader's clock, so it says UTC (`email::invitation_runs_out`).
///
/// Minutes and hours are rounded down, so the line never promises more time than is left.
/// `None` for any status but open, and once `expires_at` is not after `now`: the row is then no
/// longer listed ([`invitation_listed`]). Computed when read, never stored.
pub fn invitation_runs_out_line(
    status: InvitationStatus,
    expires_at: Millis,
    now: Millis,
    offset_minutes: i32,
) -> Option<String> {
    use crate::words::fill;
    if status != InvitationStatus::Open || !expires_at.is_after(now) {
        return None;
    }
    let left = expires_at - now;
    Some(if left.0 < Millis::HOUR.0 {
        let minutes = left.0 / Millis::MINUTE.0;
        if minutes < 2 {
            RUNS_OUT_IN_A_MINUTE.to_owned()
        } else {
            fill(RUNS_OUT_IN_MINUTES, &[("n", &minutes.to_string())])
        }
    } else if left.0 < Millis::DAY.0 {
        let hours = left.0 / Millis::HOUR.0;
        if hours < 2 {
            RUNS_OUT_IN_AN_HOUR.to_owned()
        } else {
            fill(RUNS_OUT_IN_HOURS, &[("n", &hours.to_string())])
        }
    } else {
        use crate::stop::ResetWhen;
        match crate::stop::reset_when(expires_at, now, offset_minutes) {
            // A day or more ahead is never today.
            ResetWhen::Today(time) | ResetWhen::Tomorrow(time) => {
                fill(RUNS_OUT_TOMORROW, &[("time", &time)])
            }
            ResetWhen::On(day, time) => fill(RUNS_OUT_ON, &[("day", &day), ("time", &time)]),
        }
    })
}

/// Whether opening an invitation's link now is recorded as its first opening (`opened_at`):
/// the first time a valid secret is opened while the invitation is open and has time left.
///
/// Being opened is a fact on an open invitation, not a state of its own: an opened invitation is
/// accepted, revoked, sent again and runs out exactly like one nobody opened, so a state
/// `opened` would only copy `open` and need every rule twice. `opened_at` is set once and never
/// cleared; sending the invitation again keeps it (the person saw the invitation, whichever
/// link it was). The preview's write, after the secret matched:
///
/// ```sql
/// UPDATE rondun.invitations SET opened_at = now()
///  WHERE id = $1 AND state = 'open' AND expires_at > now() AND opened_at IS NULL
/// ```
///
/// Accepting uses the link too, so the write that accepts sets
/// `opened_at = COALESCE(opened_at, now())`: every accepted invitation was opened
/// (`rules::sql::invitation_opened_checks`). Each write that sets it wakes the team's feed
/// (`api::me_feed`).
pub fn records_opening(
    state: InvitationState,
    expires_at: Millis,
    opened_at: Option<Millis>,
    now: Millis,
) -> bool {
    state == InvitationState::Open && expires_at.is_after(now) && opened_at.is_none()
}

/// The line of an open invitation that says whether its link was opened: "Opened 3 min ago" or
/// "Not opened yet". `opened_ago` is how long ago `InvitationView.opened_at` was, in the
/// screen's own words ("3 min ago"), `None` when it is not set. Only an open invitation has the
/// line; `None` for any other status.
pub fn invitation_opened_line(
    status: InvitationStatus,
    opened_ago: Option<&str>,
) -> Option<String> {
    if status != InvitationStatus::Open {
        return None;
    }
    Some(match opened_ago {
        Some(ago) => crate::words::fill(INVITATION_OPENED, &[("ago", ago)]),
        None => INVITATION_NOT_OPENED.to_owned(),
    })
}

/// Who is told what happened to an invitation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvitationReader<'a> {
    /// An admin of the team: "Revoke", "Send again" and the People screen.
    Admin,
    /// A person on the invitation's page: "Accept". `in_team` is the team's name when this person
    /// is in the team already, `None` otherwise.
    Invitee { in_team: Option<&'a str> },
}

/// What happened to an invitation that is no longer open, in the words its reader is shown;
/// `None` while it is open. `accepted_by` is the name in `InvitationView.accepted_by`, when
/// known. Screens call it when they read an invitation in that status, and
/// [`invitation_refusal`] makes it the message of a refused move, so the answer to a request
/// that came too late says what actually happened.
pub fn invitation_outcome(
    status: InvitationStatus,
    accepted_by: Option<&str>,
    reader: InvitationReader<'_>,
) -> Option<String> {
    use InvitationReader::{Admin, Invitee};
    Some(match (status, reader) {
        (InvitationStatus::Open, _) => return None,
        (
            _,
            Invitee {
                in_team: Some(team),
            },
        ) => crate::words::fill(ALREADY_IN_TEAM, &[("team", team)]),
        (InvitationStatus::Accepted, _) => match accepted_by {
            Some(person) => crate::words::fill(INVITATION_ACCEPTED_BY, &[("person", person)]),
            None => INVITATION_WAS_ACCEPTED.to_owned(),
        },
        (InvitationStatus::Revoked, Admin) => INVITATION_WAS_REVOKED.to_owned(),
        (InvitationStatus::Revoked, Invitee { .. }) => INVITATION_REVOKED_ASK.to_owned(),
        (InvitationStatus::Expired, Admin) => INVITATION_RAN_OUT.to_owned(),
        (InvitationStatus::Expired, Invitee { .. }) => INVITATION_EXPIRED.to_owned(),
    })
}

/// The refusal of accept, revoke or send again, as the server answers it: `refused` is
/// [`invitation_step`]'s, `status` the invitation's status read in the same transaction. When
/// the invitation is no longer open and the code is `wrong_state` or `expired`, the message is
/// [`invitation_outcome`]; any other refusal is kept as it is. Every 409 of the three routes
/// (`wrong_state`, `expired`, `stale`) carries the invitation as it is now
/// (`api::Current::Invitation`), so a client shows the outcome and the invitation together.
pub fn invitation_refusal(
    refused: Refusal,
    status: InvitationStatus,
    accepted_by: Option<&str>,
    reader: InvitationReader<'_>,
) -> Refusal {
    match invitation_outcome(status, accepted_by, reader) {
        Some(message) if matches!(refused.code, Code::WrongState | Code::Expired) => {
            Refusal::with_message(refused.code, message)
        }
        _ => refused,
    }
}

/// How soon after its last email an invitation may be sent again.
pub const INVITATION_RESEND_AFTER: Millis = Millis::minutes(10);
/// How many times an invitation by email may be sent again after its first email.
pub const INVITATION_RESENDS_MAX: i32 = 5;
/// The most emails one invitation sends: the first and [`INVITATION_RESENDS_MAX`] more
/// (`CHECK (sent_count BETWEEN 0 AND 6)`).
pub const INVITATION_SENDS_MAX: i32 = 1 + INVITATION_RESENDS_MAX;

/// When an invitation by email may be sent again, from its last email; `None` for a link
/// invitation, which is never sent. Screens count down to it (`InvitationView.resend_after`).
pub fn invitation_resend_after(last_sent_at: Option<Millis>) -> Option<Millis> {
    last_sent_at.map(|at| at + INVITATION_RESEND_AFTER)
}

/// How long until an invitation may be sent again, or `None` when it may be now.
pub fn invitation_resend_wait(last_sent_at: Option<Millis>, now: Millis) -> Option<Millis> {
    invitation_resend_after(last_sent_at)
        .filter(|after| after.is_after(now))
        .map(|after| after - now)
}

/// A move of an invitation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvitationMove<'a> {
    /// Someone accepts it. The inviter's role is read in the same write (plan 01, 3.2): an
    /// invitation from someone who is no longer an admin can't be accepted.
    Accept {
        now: Millis,
        expires_at: Millis,
        inviter_role: Option<Role>,
        /// The invitation's folded address (`invitations.email_folded`); `None` for a link
        /// invitation, which anyone with the link accepts.
        invited: Option<&'a str>,
        /// The accepting account's verified, folded address (`users.email_folded`), if it has
        /// one.
        accepter: Option<&'a str>,
    },
    /// An admin sends an invitation by email again: a new secret (the old link stops working),
    /// one more email, and a fresh [`INVITATION_LIFETIME`] from now
    /// ([`invitation_expires_at`]), set in the same guarded write. A ran-out invitation is
    /// never sent again (`expired`): it is replaced by a new invitation.
    ///
    /// ```sql
    /// UPDATE rondun.invitations
    ///    SET secret_sha256 = $new, sent_count = sent_count + 1, last_sent_at = now(),
    ///        expires_at = now() + interval '48 hours'
    ///  WHERE id = $1 AND state = 'open' AND expires_at > now() AND email_folded IS NOT NULL
    ///    AND sent_count = $seen AND sent_count < 6
    ///    AND last_sent_at <= now() - interval '10 minutes'
    /// ```
    ///
    /// `$seen` is the request's `sent_count`. When nothing moved and the row's count is
    /// `$seen + 1`, the request was a retry of one that went through: it gets the same answer.
    Resend {
        now: Millis,
        expires_at: Millis,
        /// The invitation is by email (`email_folded IS NOT NULL`).
        is_email: bool,
        /// Emails sent so far.
        sent_count: i32,
        last_sent_at: Option<Millis>,
    },
    /// An admin withdraws it. Also how an expired open invitation for an address is cleared
    /// before a new one for that address is made (one open invitation per team and address).
    Revoke,
}

/// The one function that moves an invitation: `open → accepted | revoked`, and `open → open`
/// when it is sent again.
pub fn invitation_step(
    from: InvitationState,
    mv: InvitationMove<'_>,
) -> Result<InvitationState, Refusal> {
    if from != InvitationState::Open {
        return refuse(Code::WrongState);
    }
    match mv {
        InvitationMove::Accept {
            now,
            expires_at,
            inviter_role,
            invited,
            accepter,
        } => {
            if !expires_at.is_after(now) {
                return Err(Refusal::with_message(Code::Expired, INVITATION_EXPIRED));
            }
            if let Some(invited) = invited
                && accepter != Some(invited)
            {
                return Err(Refusal::with_message(
                    Code::WrongEmail,
                    crate::words::fill(WRONG_EMAIL, &[("email", invited)]),
                ));
            }
            if !inviter_role.is_some_and(Role::is_admin) {
                return Err(Refusal::with_message(Code::NotAllowed, INVITER_LAPSED));
            }
            Ok(InvitationState::Accepted)
        }
        InvitationMove::Resend {
            now,
            expires_at,
            is_email,
            sent_count,
            last_sent_at,
        } => {
            if !is_email {
                return Err(Refusal::with_message(Code::WrongState, LINK_NOT_SENT));
            }
            if !expires_at.is_after(now) {
                return Err(Refusal::with_message(Code::Expired, INVITATION_EXPIRED));
            }
            if sent_count >= INVITATION_SENDS_MAX {
                return Err(Refusal::with_message(Code::WrongState, RESENDS_USED_UP));
            }
            if let Some(wait) = invitation_resend_wait(last_sent_at, now) {
                return Err(Refusal::with_message(
                    Code::RateLimited,
                    crate::words::fill(RESEND_WAIT, &[("wait", &crate::limit::wait_words(wait))]),
                ));
            }
            Ok(InvitationState::Open)
        }
        InvitationMove::Revoke => Ok(InvitationState::Revoked),
    }
}

/// The guard for a new invitation by email, read under the team's lock: nobody already in the
/// team, and no other open invitation for the address. `display` is the address as typed.
/// An expired open invitation for the address is revoked first, in the same transaction
/// ([`InvitationMove::Revoke`]), so it is not "another open invitation".
pub fn may_invite_address(
    display: &str,
    already_member: bool,
    open_invitation: bool,
) -> Result<(), Refusal> {
    if already_member {
        return Err(Refusal::with_message(
            Code::WrongState,
            crate::words::fill(ALREADY_MEMBER, &[("email", display)]),
        ));
    }
    if open_invitation {
        return Err(Refusal::with_message(Code::WrongState, INVITATION_EXISTS));
    }
    Ok(())
}

/// Where invitations are made, sent again and revoked: the browser and the desktop app, never
/// the command or an agent (`api::routes::BROWSER_AND_APP_ROUTES`).
pub fn may_manage_people_from(surface: Surface) -> Result<(), Refusal> {
    match surface {
        Surface::Browser | Surface::App => Ok(()),
        Surface::Command | Surface::Agent => Err(Refusal::with_message(
            Code::NotAllowed,
            crate::actions::IN_BROWSER_OR_APP,
        )),
    }
}

/// The web app's page of an invitation. Its link is `<web app>/invitations/<id>#<secret>`
/// ([`invitation_url`]): the secret stays in the fragment.
pub const INVITATION_PATH: &str = "/invitations";

/// An invitation's link, as the inviter copies it or the email carries it.
pub fn invitation_url(web_origin: &str, id: &str, secret: &str) -> String {
    format!(
        "{}{INVITATION_PATH}/{id}#{secret}",
        web_origin.trim_end_matches('/')
    )
}

/// An invitation that ran out.
pub const INVITATION_EXPIRED: &str = "This invitation ran out. Ask for a new one.";
/// An invitation by email, accepted by another account; `{email}` is the invitation's address.
pub const WRONG_EMAIL: &str = "This invitation is for {email}. Sign in with that address.";
/// The inviter's authority lapsed.
pub const INVITER_LAPSED: &str =
    "The person who invited you can't invite to this team any more. Ask for a new invitation.";
/// Inviting someone who is in the team; `{email}` as typed.
pub const ALREADY_MEMBER: &str = "{email} is in this team already.";
/// Inviting an address with an open invitation.
pub const INVITATION_EXISTS: &str =
    "There is an invitation for this address already; send it again or revoke it.";
/// Sending a link invitation again.
pub const LINK_NOT_SENT: &str = "A link invitation isn't sent by email.";
/// Sending an invitation again too often; `{wait}` from `limit::wait_words`.
pub const RESEND_WAIT: &str = "It was sent a moment ago. You can send it again in {wait}.";
/// Sending an invitation again after its last allowed email.
pub const RESENDS_USED_UP: &str = "It was sent again 5 times already. Revoke it and invite again.";
/// A link whose secret is not the invitation's: wrong, or replaced by "Send again", or the
/// invitation is gone. Answered `not_found` by the preview and the accept.
pub const INVITATION_LINK_DEAD: &str = "This invitation link doesn't work. It may have been sent again or revoked: use the newest email, or ask for a new invitation.";
/// The question of the invitation page; `{role}` is the role's label in small letters.
pub const JOIN_QUESTION: &str = "Join {team} as {role}?";
/// An invitation in the list of the People screen; `{ago}` is how long ago it was last sent
/// ("2 min ago").
pub const INVITED_LINE: &str = "Invited {email}, {role}, sent {ago}";
/// [`invitation_opened_line`] once the link was opened; `{ago}` like "3 min ago".
pub const INVITATION_OPENED: &str = "Opened {ago}";
/// [`invitation_opened_line`] while nobody opened the link.
pub const INVITATION_NOT_OPENED: &str = "Not opened yet";
/// [`invitation_runs_out_line`] under two minutes.
pub const RUNS_OUT_IN_A_MINUTE: &str = "Runs out in a minute";
/// [`invitation_runs_out_line`] from 2 to 59 minutes; `{n}` rounded down.
pub const RUNS_OUT_IN_MINUTES: &str = "Runs out in {n} minutes";
/// [`invitation_runs_out_line`] from one to two hours.
pub const RUNS_OUT_IN_AN_HOUR: &str = "Runs out in an hour";
/// [`invitation_runs_out_line`] from 2 to 23 hours; `{n}` rounded down.
pub const RUNS_OUT_IN_HOURS: &str = "Runs out in {n} hours";
/// [`invitation_runs_out_line`] a day or more ahead, on the reader's next day; `{time}` is
/// `HH:MM` on the reader's clock.
pub const RUNS_OUT_TOMORROW: &str = "Runs out tomorrow at {time}";
/// [`invitation_runs_out_line`] on a later day; `{day}` is `stop::RESET_DAY` ("Sat 19 Dec"),
/// `{day}` and `{time}` (`HH:MM`) on the reader's clock.
pub const RUNS_OUT_ON: &str = "Runs out on {day} at {time}";
/// [`invitation_outcome`]: accepted, by a person whose name is known.
pub const INVITATION_ACCEPTED_BY: &str = "{person} accepted this invitation already.";
/// [`invitation_outcome`]: accepted, by an account that no longer exists.
pub const INVITATION_WAS_ACCEPTED: &str = "This invitation was accepted already.";
/// [`invitation_outcome`]: revoked, told to an admin.
pub const INVITATION_WAS_REVOKED: &str = "This invitation was revoked.";
/// [`invitation_outcome`]: revoked, told to the invited person.
pub const INVITATION_REVOKED_ASK: &str = "This invitation was revoked. Ask for a new one.";
/// [`invitation_outcome`]: ran out, told to an admin. The invited person is told
/// [`INVITATION_EXPIRED`].
pub const INVITATION_RAN_OUT: &str = "This invitation ran out.";
/// [`invitation_outcome`]: the invited person is in the team already; `{team}` is its name.
pub const ALREADY_IN_TEAM: &str = "You are in {team} already.";
/// The People screen's choice of an invitation that anyone with the link accepts.
pub const CREATE_LINK_INSTEAD: &str = "Create a link instead";

closed_list! {
    /// A sign-in code's stored state: the code a machine shows while it waits.
    pub enum SignInState("sign_in_state") {
        Waiting = "waiting", "Waiting",
        Approved = "approved", "Approved",
        Refused = "refused", "Refused",
        Used = "used", "Used",
    }
}

closed_list! {
    /// A sign-in code as the waiting machine sees it; `expired` is decided on read.
    pub enum SignInStatus("sign_in_status") {
        Waiting = "waiting", "Waiting for approval",
        Approved = "approved", "Approved",
        Refused = "refused", "Refused",
        Used = "used", "Used",
        Expired = "expired", "Expired",
    }
}

/// How long a sign-in code lives (plan 01, 3.2).
pub const SIGN_IN_LIFETIME: Millis = Millis::minutes(10);

/// A sign-in code's status at `now`. Only `waiting` and `approved` codes run out.
pub fn sign_in_status(state: SignInState, expires_at: Millis, now: Millis) -> SignInStatus {
    let live = expires_at.is_after(now);
    match state {
        SignInState::Waiting if live => SignInStatus::Waiting,
        SignInState::Approved if live => SignInStatus::Approved,
        SignInState::Waiting | SignInState::Approved => SignInStatus::Expired,
        SignInState::Refused => SignInStatus::Refused,
        SignInState::Used => SignInStatus::Used,
    }
}

/// A move of a sign-in code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInMove {
    /// The person approves it in the browser.
    Approve,
    /// The person refuses it.
    Refuse,
    /// The machine takes its token, once.
    Use,
}

/// The one function that moves a sign-in code: `waiting → approved | refused`, `approved → used`.
/// Every move needs the code to be unexpired (`WHERE … AND expires_at > now()`).
pub fn sign_in_step(
    from: SignInState,
    mv: SignInMove,
    expires_at: Millis,
    now: Millis,
) -> Result<SignInState, Refusal> {
    let to = match (from, mv) {
        (SignInState::Waiting, SignInMove::Approve) => SignInState::Approved,
        (SignInState::Waiting, SignInMove::Refuse) => SignInState::Refused,
        (SignInState::Approved, SignInMove::Use) => SignInState::Used,
        _ => return refuse(Code::WrongState),
    };
    if !expires_at.is_after(now) {
        return refuse(Code::Expired);
    }
    Ok(to)
}

closed_list! {
    /// What the person decides on the machine-approval page: the body of
    /// `POST /v0/sign-ins/{code}/decide`.
    pub enum SignInDecision("sign_in_decision") {
        Approve = "approve", "Approve",
        Refuse = "refuse", "Refuse",
    }
}

impl From<SignInDecision> for SignInMove {
    fn from(d: SignInDecision) -> SignInMove {
        match d {
            SignInDecision::Approve => SignInMove::Approve,
            SignInDecision::Refuse => SignInMove::Refuse,
        }
    }
}

/// A signed-in person's decision on a machine's sign-in code, in the browser. rondun issues the
/// code (`email::approve_code_from_random`) and the person approves it on rondun's page
/// ([`device_url`]); the server asks GitHub nothing. The write:
///
/// ```sql
/// UPDATE rondun.sign_ins SET state = $new, user_id = <the reader, for approve>
///  WHERE code_sha256 = $1 AND state = 'waiting' AND expires_at > now()
/// ```
///
/// A decision sent again gets the same answer: approving a code the reader approved already
/// (`approved_by_reader`, from `user_id`) answers its state, even once used or run out, and
/// refusing a refused code answers `refused`. Anything else is [`sign_in_step`] with words.
pub fn sign_in_decide(
    from: SignInState,
    decision: SignInDecision,
    approved_by_reader: bool,
    expires_at: Millis,
    now: Millis,
) -> Result<SignInState, Refusal> {
    match (from, decision) {
        (SignInState::Approved | SignInState::Used, SignInDecision::Approve)
            if approved_by_reader =>
        {
            return Ok(from);
        }
        (SignInState::Refused, SignInDecision::Refuse) => return Ok(from),
        _ => {}
    }
    sign_in_step(from, decision.into(), expires_at, now).map_err(|r| {
        let message = match (r.code, from) {
            (Code::Expired, _) => SIGN_IN_CODE_EXPIRED,
            (_, SignInState::Refused) => SIGN_IN_WAS_REFUSED,
            (_, SignInState::Approved | SignInState::Used) => SIGN_IN_WAS_APPROVED,
            _ => return r,
        };
        Refusal::with_message(r.code, message)
    })
}

/// The path of the web app's machine-approval page.
pub const DEVICE_PATH: &str = "/device";

/// `SignInAnswer.approve_url`: the approval page with the code, such as
/// `https://app.rondun.com/device?code=ABCD-EFGH`. The code is `email::normalize_approve_code`'s
/// form, which needs no escaping.
pub fn device_url(web_origin: &str, code: &str) -> String {
    format!(
        "{}{DEVICE_PATH}?code={code}",
        web_origin.trim_end_matches('/')
    )
}

/// The approval page's question; `{machine}` is the machine's name, `{person}` the reader's.
pub const SIGN_IN_QUESTION: &str = "Sign in {machine} to rondun as {person}?";
/// Under the question: the code to compare with the machine's.
pub const SIGN_IN_CHECK_CODE: &str = "Check that the machine shows {code}.";
/// After approving.
pub const SIGN_IN_APPROVED: &str = "Approved. {machine} finishes signing in by itself.";
/// After refusing.
pub const SIGN_IN_REFUSED: &str = "Refused. {machine} is not signed in.";
/// Deciding on a code that ran out.
pub const SIGN_IN_CODE_EXPIRED: &str = "This code ran out. Start the sign-in again on the machine.";
/// Deciding on a code that was approved (by someone else) already.
pub const SIGN_IN_WAS_APPROVED: &str = "This code was approved already.";
/// Approving a refused code.
pub const SIGN_IN_WAS_REFUSED: &str = "This sign-in was refused. Start it again on the machine.";
/// What the command prints while it waits; `{url}` is `approve_url`.
pub const SIGN_IN_OPEN_PAGE: &str = "Open {url} and approve the code {code}";
/// What the desktop app shows above the code.
pub const SIGN_IN_APPROVE_ON_PAGE: &str = "Approve this computer on the page, {url}:";
/// Under the code, in the command and the desktop app.
pub const SIGN_IN_CODE_WORKS: &str = "The code works for 10 minutes.";
/// The desktop app's line while signed out.
pub const SIGNED_OUT_HINT: &str = "Sign in to share work with your team. It shows a code to approve in your browser; your first sign-in makes your account.";

closed_list! {
    /// A machine's stored state.
    pub enum MachineState("machine_state") {
        Active = "active", "Active",
        Removed = "removed", "Removed",
    }
}

/// How long a machine token lives; each use renews it (plan 01, 3.2).
pub const MACHINE_TOKEN_LIFETIME: Millis = Millis::days(90);

/// The guard for removing a machine: its person, or an admin of the team. `active → removed`.
pub fn machine_remove(
    from: MachineState,
    actor_is_owner_of_machine: bool,
    actor_role: Option<Role>,
) -> Result<MachineState, Refusal> {
    if !(actor_is_owner_of_machine || actor_role.is_some_and(Role::is_admin)) {
        return refuse(Code::NotAllowed);
    }
    match from {
        MachineState::Active => Ok(MachineState::Removed),
        // "200 if already so" (plan 01, 4.1).
        MachineState::Removed => Ok(MachineState::Removed),
    }
}

closed_list! {
    /// A cloud key's stored state (plan 05, 4.1): a key for one repository and one provider's
    /// cloud, kept in that provider's secret store.
    pub enum CloudKeyState("cloud_key_state") {
        Active = "active", "Active",
        Revoked = "revoked", "Revoked",
    }
}

closed_list! {
    /// A cloud key as every reader sees it. `expired` and `lapsed` are decided on read, never
    /// stored: `lapsed` means its maker is no longer in the team, which refuses it at once.
    pub enum CloudKeyStatus("cloud_key_status") {
        Active = "active", "Active",
        Expired = "expired", "Expired",
        Revoked = "revoked", "Revoked",
        Lapsed = "lapsed", "Its maker left the team",
    }
}

/// How long a cloud key lives. It is not renewed by use: it sits in a store we can't rotate.
pub const CLOUD_KEY_LIFETIME: Millis = Millis::days(90);
/// How long a key the sandbox can read lives (the environment-variable fallback).
pub const CLOUD_KEY_VISIBLE_LIFETIME: Millis = Millis::days(7);
/// The app warns this long before a cloud key ends.
pub const CLOUD_KEY_WARN_BEFORE: Millis = Millis::days(14);

/// A cloud key's lifetime: shorter when the sandbox can read it.
pub fn cloud_key_lifetime(visible_in_sandbox: bool) -> Millis {
    if visible_in_sandbox {
        CLOUD_KEY_VISIBLE_LIFETIME
    } else {
        CLOUD_KEY_LIFETIME
    }
}

/// A cloud key's status at `now`. Server, app and web all call this; only `active` is accepted.
pub fn cloud_key_status(
    state: CloudKeyState,
    expires_at: Millis,
    now: Millis,
    maker_is_member: bool,
) -> CloudKeyStatus {
    match state {
        CloudKeyState::Revoked => CloudKeyStatus::Revoked,
        CloudKeyState::Active if !maker_is_member => CloudKeyStatus::Lapsed,
        CloudKeyState::Active if expires_at.is_after(now) => CloudKeyStatus::Active,
        CloudKeyState::Active => CloudKeyStatus::Expired,
    }
}

/// The guard for revoking a cloud key: its maker or an admin. `active → revoked`; a revoked key
/// answers 200 again.
pub fn cloud_key_revoke(
    from: CloudKeyState,
    actor_is_maker: bool,
    actor_role: Option<Role>,
) -> Result<CloudKeyState, Refusal> {
    let Some(role) = actor_role else {
        return refuse(Code::NotMember);
    };
    if !(actor_is_maker || role.is_admin()) {
        return refuse(Code::NotAllowed);
    }
    match from {
        CloudKeyState::Active | CloudKeyState::Revoked => Ok(CloudKeyState::Revoked),
    }
}

/// A change to one membership, decided under the team's lock (plan 01, 3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MembershipMove {
    /// Give the person another role.
    ChangeRole(Role),
    /// Remove the person, or the person leaves.
    Remove,
}

/// The facts read under the team's lock for a membership change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MembershipFacts {
    /// The actor's role, re-read under the lock. `None`: not a member.
    pub actor_role: Option<Role>,
    /// The actor changes their own membership.
    pub actor_is_target: bool,
    /// The target's current role.
    pub target_role: Role,
    /// How many owners the team has now, the target included.
    pub owners: u32,
}

/// The guard for a membership change. Returns the target's new role, or `None` when removed.
///
/// - A person may leave by themselves, and nobody else may change their own role.
/// - Admins manage members and admins; only owners make or unmake owners.
/// - The last owner can't leave or stop being owner.
pub fn membership_step(
    facts: MembershipFacts,
    mv: MembershipMove,
) -> Result<Option<Role>, Refusal> {
    let Some(actor) = facts.actor_role else {
        return refuse(Code::NotMember);
    };
    let loses_owner =
        facts.target_role == Role::Owner && !matches!(mv, MembershipMove::ChangeRole(Role::Owner));
    if loses_owner && facts.owners <= 1 {
        return refuse(Code::LastOwner);
    }
    let touches_owner =
        facts.target_role == Role::Owner || matches!(mv, MembershipMove::ChangeRole(Role::Owner));
    let allowed = match mv {
        MembershipMove::Remove if facts.actor_is_target => true,
        _ if facts.actor_is_target => false,
        _ if touches_owner => actor == Role::Owner,
        _ => actor.is_admin(),
    };
    if !allowed {
        return refuse(Code::NotAllowed);
    }
    Ok(match mv {
        MembershipMove::ChangeRole(role) => Some(role),
        MembershipMove::Remove => None,
    })
}

// ---- A person and their ways to sign in ----

/// The longest name, in characters (`CHECK (length(name) BETWEEN 1 AND 200)`).
pub const NAME_MAX: usize = 200;

/// A person's name as they typed it: trimmed, control characters dropped, 1 to [`NAME_MAX`]
/// characters, else `bad_input` with [`NAME_LENGTH`].
pub fn person_name(input: &str) -> Result<String, Refusal> {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).collect();
    let count = name.chars().count();
    if count == 0 || count > NAME_MAX {
        return Err(Refusal::with_message(Code::BadInput, NAME_LENGTH));
    }
    Ok(name)
}

/// [`person_name`] refused.
pub const NAME_LENGTH: &str = "A name has 1 to 200 characters.";

closed_list! {
    /// A way a person signs in. An account has GitHub, a verified email address, or both
    /// (`users`: `CHECK (github_id IS NOT NULL OR email_folded IS NOT NULL)`). Two accounts are
    /// never merged: each method belongs to one account.
    pub enum SignInMethod("sign_in_method") {
        Email = "email", "Email",
        Github = "github", "GitHub",
    }
}

/// The methods an account has now, read under the account's row lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Methods {
    pub email: bool,
    pub github: bool,
}

impl Methods {
    pub fn has(self, method: SignInMethod) -> bool {
        match method {
            SignInMethod::Email => self.email,
            SignInMethod::Github => self.github,
        }
    }
}

/// The guard for removing a sign-in method: it must be connected, and another must stay.
/// Returns the methods after. The write repeats it:
/// `UPDATE users SET email_folded = NULL, … WHERE id = $1 AND email_folded = $seen AND github_id IS NOT NULL`.
pub fn may_remove_method(methods: Methods, method: SignInMethod) -> Result<Methods, Refusal> {
    if !methods.has(method) {
        return Err(Refusal::with_message(
            Code::WrongState,
            match method {
                SignInMethod::Email => NO_EMAIL,
                SignInMethod::Github => NO_GITHUB,
            },
        ));
    }
    let after = match method {
        SignInMethod::Email => Methods {
            email: false,
            ..methods
        },
        SignInMethod::Github => Methods {
            github: false,
            ..methods
        },
    };
    if !after.email && !after.github {
        return refuse(Code::LastMethod);
    }
    Ok(after)
}

/// The guard for adding a verified address to an account: no other account has it verified.
/// An account has one address; adding one replaces the one it had (the old address is told).
pub fn may_add_email(taken_by_another: bool) -> Result<(), Refusal> {
    if taken_by_another {
        return Err(Refusal::with_message(Code::MethodTaken, EMAIL_TAKEN));
    }
    Ok(())
}

/// The account's GitHub connection, as read for connecting one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GithubNow {
    /// No GitHub account is connected.
    None,
    /// The same GitHub account is connected already.
    Same,
    /// Another GitHub account is connected.
    Other,
}

/// The guard for connecting a GitHub account (the OAuth web flow in connect mode): not another
/// rondun account's, and not in place of another GitHub account. Connecting the one already
/// connected changes nothing and succeeds.
pub fn may_connect_github(taken_by_another: bool, now: GithubNow) -> Result<(), Refusal> {
    if taken_by_another {
        return Err(Refusal::with_message(Code::MethodTaken, GITHUB_TAKEN));
    }
    match now {
        GithubNow::None | GithubNow::Same => Ok(()),
        GithubNow::Other => Err(Refusal::with_message(Code::WrongState, OTHER_GITHUB)),
    }
}

/// The server's own page that connects GitHub to the signed-in account: a redirect to GitHub,
/// like `GET /v0/auth/github` but in connect mode, back to `?return_to=` (a path, as
/// `email::next_ok`). Not a JSON route. A refusal returns to that path with
/// `?github=<code>` (`method_taken`, `wrong_state`, `expired`, `unavailable`).
pub const GITHUB_CONNECT_PATH: &str = "/v0/auth/github/connect";

/// Adding an address another account has.
pub const EMAIL_TAKEN: &str = "This address belongs to another account.";
/// Connecting a GitHub account another rondun account has.
pub const GITHUB_TAKEN: &str = "This GitHub account belongs to another rondun account.";
/// Connecting a GitHub account while another is connected.
pub const OTHER_GITHUB: &str = "Another GitHub account is connected. Remove it first.";
/// Removing an address the account doesn't have.
pub const NO_EMAIL: &str = "No email address is connected.";
/// Removing GitHub from an account without it.
pub const NO_GITHUB: &str = "No GitHub account is connected.";
/// The account screen's line of a verified address.
pub const EMAIL_METHOD_LINE: &str = "Email: {email} (verified)";
/// The account screen's line of GitHub.
pub const GITHUB_METHOD_LINE: &str = "GitHub: @{login}";
/// The account screen's heading.
pub const METHODS_HEADING: &str = "Sign-in methods";
/// Tying a GitHub App installation needs the person's GitHub account.
pub const CONNECT_GITHUB_FIRST: &str = "Connect GitHub in settings to do this.";

// ---- A personal workspace ----

/// The guard for inviting someone to a team, and for accepting an invitation, read in the same
/// transaction as the write: a person's own workspace (`teams.is_personal`) has one member, so
/// both are refused there. The server calls it in `invitation_create` and again in
/// `invitation_accept` (an invitation made before the workspace was marked personal).
pub fn may_invite(team_is_personal: bool) -> Result<(), Refusal> {
    if team_is_personal {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            "A workspace of your own has no other members. Make a team to work with others.",
        ));
    }
    Ok(())
}

// ---- The cloud: who may send work to the team server ----
//
// Work lives on the team server (in a team, or in a person's own workspace) only while the
// cloud may be used. A person may use it while they paid, or during their trial. A team may use
// it when one of its owners may: owners pay, members don't. One switch on the server turns the
// check on (`enforced_since`); while it is off everyone may use the cloud (`Free`). Everything
// here is decided when read, from facts that are passed in, so nothing is rewritten when the
// switch moves or a trial runs out.

/// How long a trial lasts.
pub const TRIAL: Millis = Millis::days(14);

closed_list! {
    /// Whether a person, or a team, may use the cloud now. Decided on read by [`cloud`] and
    /// [`team_cloud`], never stored.
    pub enum CloudAccess("cloud_access") {
        /// They paid, and the time they paid for has not passed.
        Paid = "paid", "Paid",
        /// The trial runs ([`trial_line`] says how long).
        Trial = "trial", "Trial",
        /// The check is off on the server: everyone may use the cloud for now.
        Free = "free", "Free for now",
        /// The trial ended and nobody paid: nothing new is sent; what is there stays readable.
        Ended = "ended", "Trial ended",
    }
}

impl CloudAccess {
    /// Whether work may be sent to the cloud.
    pub fn may_send(self) -> bool {
        self != CloudAccess::Ended
    }

    /// The order [`team_cloud`] picks the best by: paid, free, trial, ended.
    fn rank(self) -> u8 {
        match self {
            CloudAccess::Paid => 0,
            CloudAccess::Free => 1,
            CloudAccess::Trial => 2,
            CloudAccess::Ended => 3,
        }
    }
}

/// A person's or a team's cloud now: the access, and when the trial ends (`Some` exactly for
/// `Trial` and `Ended`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cloud {
    pub access: CloudAccess,
    pub trial_ends: Option<Millis>,
}

/// One person's cloud at `now`.
///
/// - `enforced_since`: when the server's switch was turned on; `None` while it is off. The
///   server keeps it (a setting of the operator, never a route); clients only read the answer.
/// - `paid_until`: the end of the time the person paid for, if they paid.
/// - `trial_started`: the person's first sign-in (the server passes `users.created_at`).
///
/// The trial runs [`TRIAL`] from the later of `trial_started` and `enforced_since`, so turning
/// the switch on gives everyone who has not paid a fresh 14 days without a write.
pub fn cloud(
    enforced_since: Option<Millis>,
    paid_until: Option<Millis>,
    trial_started: Millis,
    now: Millis,
) -> Cloud {
    let Some(since) = enforced_since else {
        return Cloud {
            access: CloudAccess::Free,
            trial_ends: None,
        };
    };
    if paid_until.is_some_and(|p| p.is_after(now)) {
        return Cloud {
            access: CloudAccess::Paid,
            trial_ends: None,
        };
    }
    let ends = trial_started.max(since) + TRIAL;
    Cloud {
        access: if ends.is_after(now) {
            CloudAccess::Trial
        } else {
            CloudAccess::Ended
        },
        trial_ends: Some(ends),
    }
}

/// One person's access at `now`: [`cloud`] without the trial's end.
pub fn cloud_access(
    enforced_since: Option<Millis>,
    paid_until: Option<Millis>,
    trial_started: Millis,
    now: Millis,
) -> CloudAccess {
    cloud(enforced_since, paid_until, trial_started, now).access
}

/// A team's cloud: the best of its owners' ([`cloud`] of each owner), so a team may use the
/// cloud when one of its owners may. Among owners in a trial, the trial that ends last. A
/// person's own workspace has one owner, the person. No owner (never true of a team): `Ended`.
pub fn team_cloud(owners: impl IntoIterator<Item = Cloud>) -> Cloud {
    owners
        .into_iter()
        .min_by_key(|c| {
            (
                c.access.rank(),
                core::cmp::Reverse(c.trial_ends.unwrap_or(Millis(i64::MIN))),
            )
        })
        .unwrap_or(Cloud {
            access: CloudAccess::Ended,
            trial_ends: None,
        })
}

/// The guard for every write that sends work to the cloud: join, batch, a checkpoint, a project
/// file, a move. The server reads the access of the team the work goes to ([`team_cloud`]) in
/// the same transaction and answers 402 `cloud_ended` when it is `Ended`; the client calls it
/// to say why nothing is sent. `team`: the team's name, `None` for the person's own workspace.
pub fn may_use_cloud(access: CloudAccess, team: Option<&str>) -> Result<(), Refusal> {
    match (access.may_send(), team) {
        (true, _) => Ok(()),
        (false, None) => refuse(Code::CloudEnded),
        (false, Some(team)) => Err(Refusal::with_message(
            Code::CloudEnded,
            crate::words::fill(CLOUD_ENDED_TEAM, &[("team", team)]),
        )),
    }
}

/// The sentence of `cloud_ended` for a team ([`may_use_cloud`]).
pub const CLOUD_ENDED_TEAM: &str = "The cloud trial ended for {team}. Work is kept on this machine and sent when the cloud is on again.";

/// The line about the trial that the Sessions screen and the account show: "12 days left in
/// the trial", "Last day of the trial", "The cloud trial ended."; `None` when there is nothing
/// to say (paid, or free for now). Days are whole days left, rounded up.
pub fn trial_line(cloud: Cloud, now: Millis) -> Option<String> {
    match (cloud.access, cloud.trial_ends) {
        (CloudAccess::Paid | CloudAccess::Free, _) => None,
        (CloudAccess::Ended, _) => Some(TRIAL_ENDED.to_owned()),
        (CloudAccess::Trial, Some(ends)) if !ends.is_after(now) => Some(TRIAL_ENDED.to_owned()),
        (CloudAccess::Trial, Some(ends)) => {
            let left = (ends - now).0;
            let days = (left + Millis::DAY.0 - 1) / Millis::DAY.0;
            Some(if days <= 1 {
                TRIAL_LAST_DAY.to_owned()
            } else {
                crate::words::fill(TRIAL_DAYS_LEFT, &[("days", &days.to_string())])
            })
        }
        (CloudAccess::Trial, None) => None,
    }
}

/// [`trial_line`] with two days or more left.
pub const TRIAL_DAYS_LEFT: &str = "{days} days left in the trial";
/// [`trial_line`] on the trial's last day.
pub const TRIAL_LAST_DAY: &str = "Last day of the trial";
/// [`trial_line`] once the trial ended.
pub const TRIAL_ENDED: &str = "The cloud trial ended.";

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Millis = Millis(1_000_000);

    #[test]
    fn an_invitation_needs_time_left_and_an_inviter_who_is_still_admin() {
        let later = NOW + Millis::HOUR;
        let ok = InvitationMove::Accept {
            now: NOW,
            expires_at: later,
            inviter_role: Some(Role::Admin),
            invited: None,
            accepter: None,
        };
        assert_eq!(
            invitation_step(InvitationState::Open, ok),
            Ok(InvitationState::Accepted)
        );
        let lapsed = InvitationMove::Accept {
            now: NOW,
            expires_at: later,
            inviter_role: Some(Role::Member),
            invited: None,
            accepter: None,
        };
        assert_eq!(
            invitation_step(InvitationState::Open, lapsed)
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        let gone = InvitationMove::Accept {
            now: NOW,
            expires_at: later,
            inviter_role: None,
            invited: None,
            accepter: None,
        };
        assert_eq!(
            invitation_step(InvitationState::Open, gone)
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        let late = InvitationMove::Accept {
            now: NOW,
            expires_at: NOW,
            inviter_role: Some(Role::Owner),
            invited: None,
            accepter: None,
        };
        assert_eq!(
            invitation_step(InvitationState::Open, late)
                .unwrap_err()
                .code,
            Code::Expired
        );
        assert_eq!(
            invitation_step(InvitationState::Revoked, InvitationMove::Revoke)
                .unwrap_err()
                .code,
            Code::WrongState
        );
        assert_eq!(
            invitation_status(InvitationState::Open, NOW, NOW),
            InvitationStatus::Expired
        );
    }

    fn accept<'a>(
        expires_at: Millis,
        inviter_role: Option<Role>,
        invited: Option<&'a str>,
        accepter: Option<&'a str>,
    ) -> InvitationMove<'a> {
        InvitationMove::Accept {
            now: NOW,
            expires_at,
            inviter_role,
            invited,
            accepter,
        }
    }

    fn resend(
        sent_count: i32,
        last_sent_at: Option<Millis>,
        is_email: bool,
    ) -> InvitationMove<'static> {
        InvitationMove::Resend {
            now: NOW,
            expires_at: NOW + Millis::DAY,
            is_email,
            sent_count,
            last_sent_at,
        }
    }

    /// Every stored state with every kind of move.
    #[test]
    fn every_invitation_move_from_every_state() {
        let later = NOW + Millis::HOUR;
        let ana = Some("ana@example.com");
        let moves: [(&str, InvitationMove<'_>, Result<InvitationState, Code>); 12] = [
            (
                "accept link",
                accept(later, Some(Role::Admin), None, None),
                Ok(InvitationState::Accepted),
            ),
            (
                "accept link, inviter owner",
                accept(later, Some(Role::Owner), None, ana),
                Ok(InvitationState::Accepted),
            ),
            (
                "accept email, same",
                accept(later, Some(Role::Admin), ana, ana),
                Ok(InvitationState::Accepted),
            ),
            (
                "accept email, other",
                accept(later, Some(Role::Admin), ana, Some("bob@example.com")),
                Err(Code::WrongEmail),
            ),
            (
                "accept email, none",
                accept(later, Some(Role::Admin), ana, None),
                Err(Code::WrongEmail),
            ),
            (
                "accept, lapsed",
                accept(later, Some(Role::Member), None, None),
                Err(Code::NotAllowed),
            ),
            (
                "accept, inviter gone",
                accept(later, None, ana, ana),
                Err(Code::NotAllowed),
            ),
            (
                "accept, late",
                accept(NOW, Some(Role::Admin), ana, ana),
                Err(Code::Expired),
            ),
            (
                "resend",
                resend(1, Some(NOW - INVITATION_RESEND_AFTER), true),
                Ok(InvitationState::Open),
            ),
            (
                "resend, soon",
                resend(1, Some(NOW - Millis::minutes(9)), true),
                Err(Code::RateLimited),
            ),
            (
                "resend, used up",
                resend(6, Some(NOW - Millis::HOUR), true),
                Err(Code::WrongState),
            ),
            (
                "resend a link",
                resend(0, None, false),
                Err(Code::WrongState),
            ),
        ];
        for from in <InvitationState as crate::ClosedList>::ALL {
            for (name, mv, open_answer) in moves {
                let got = invitation_step(*from, mv).map_err(|r| r.code);
                let want = if *from == InvitationState::Open {
                    open_answer
                } else {
                    Err(Code::WrongState)
                };
                assert_eq!(got, want, "{from} {name}");
            }
            let revoke = invitation_step(*from, InvitationMove::Revoke).map_err(|r| r.code);
            let want = if *from == InvitationState::Open {
                Ok(InvitationState::Revoked)
            } else {
                Err(Code::WrongState)
            };
            assert_eq!(revoke, want, "{from} revoke");
        }
        let late = InvitationMove::Resend {
            now: NOW,
            expires_at: NOW,
            is_email: true,
            sent_count: 1,
            last_sent_at: Some(NOW - Millis::HOUR),
        };
        assert_eq!(
            invitation_step(InvitationState::Open, late)
                .unwrap_err()
                .code,
            Code::Expired
        );
    }

    #[test]
    fn invitation_refusals_say_why_in_the_plans_words() {
        let later = NOW + Millis::HOUR;
        let r = |mv| {
            invitation_step(InvitationState::Open, mv)
                .unwrap_err()
                .message
        };
        assert_eq!(
            r(accept(
                later,
                Some(Role::Admin),
                Some("ana@example.com"),
                Some("bob@example.com")
            )),
            "This invitation is for ana@example.com. Sign in with that address."
        );
        assert_eq!(
            r(accept(later, Some(Role::Member), None, None)),
            "The person who invited you can't invite to this team any more. Ask for a new invitation."
        );
        assert_eq!(
            r(resend(1, Some(NOW - Millis::minutes(2)), true)),
            "It was sent a moment ago. You can send it again in 8 minutes."
        );
        assert_eq!(r(resend(6, None, true)), RESENDS_USED_UP);
        assert_eq!(r(resend(0, None, false)), LINK_NOT_SENT);
        // The address rule comes before the inviter's: someone else learns nothing about it.
        assert_eq!(
            invitation_step(
                InvitationState::Open,
                accept(later, None, Some("ana@example.com"), None)
            )
            .unwrap_err()
            .code,
            Code::WrongEmail
        );
    }

    /// An invitation lives 48 hours from when it is made: a resend of one with a minute left is
    /// allowed, and one a second past its time is refused. "Send again" restarts the 48 hours.
    #[test]
    fn an_invitation_lives_48_hours_and_a_resend_restarts_them() {
        assert_eq!(INVITATION_LIFETIME, Millis::hours(48));
        let made = NOW;
        let expires_at = invitation_expires_at(made);
        assert_eq!(expires_at, made + Millis::hours(48));
        // Sent again with a minute left: 48 hours from the resend, not from when it was made.
        let resent = expires_at - Millis::MINUTE;
        assert_eq!(
            invitation_expires_at(resent),
            made + Millis::hours(96) - Millis::MINUTE
        );
        let resend = |now: Millis| {
            invitation_step(
                InvitationState::Open,
                InvitationMove::Resend {
                    now,
                    expires_at,
                    is_email: true,
                    sent_count: 1,
                    last_sent_at: Some(made),
                },
            )
            .map_err(|r| r.code)
        };
        assert_eq!(
            resend(expires_at - Millis::MINUTE),
            Ok(InvitationState::Open)
        );
        assert_eq!(resend(expires_at), Err(Code::Expired));
        assert_eq!(
            invitation_status(InvitationState::Open, expires_at, made + Millis::hours(47)),
            InvitationStatus::Open
        );
        assert_eq!(
            invitation_status(InvitationState::Open, expires_at, made + Millis::hours(48)),
            InvitationStatus::Expired
        );
    }

    /// Only an open invitation with time left is listed; the others leave the list at once.
    #[test]
    fn only_an_open_invitation_with_time_left_is_listed() {
        use crate::ClosedList;
        for status in InvitationStatus::ALL {
            assert_eq!(
                invitation_listed(*status),
                *status == InvitationStatus::Open,
                "{status}"
            );
        }
        // Read at the second it runs out, it is no longer listed.
        let at = NOW + INVITATION_LIFETIME;
        for state in InvitationState::ALL {
            let listed = |now| invitation_listed(invitation_status(*state, at, now));
            assert_eq!(
                listed(at - Millis(1)),
                *state == InvitationState::Open,
                "{state}"
            );
            assert!(!listed(at), "{state}");
        }
    }

    /// The line that says when an open invitation runs out, at every distance a 48-hour
    /// invitation goes through, and for one stored with the old 7 days.
    #[test]
    fn an_open_invitation_says_when_it_runs_out() {
        // 2026-12-16 17:00 UTC, a Wednesday.
        let now = Millis(1_797_440_400_000);
        let line =
            |left: Millis| invitation_runs_out_line(InvitationStatus::Open, now + left, now, 0);
        let cases: [(Millis, &str); 14] = [
            (Millis(30_000), "Runs out in a minute"),
            (Millis::minutes(1), "Runs out in a minute"),
            (Millis::minutes(2) - Millis(1), "Runs out in a minute"),
            (Millis::minutes(2), "Runs out in 2 minutes"),
            (Millis::minutes(45), "Runs out in 45 minutes"),
            (Millis::HOUR - Millis(1), "Runs out in 59 minutes"),
            (Millis::HOUR, "Runs out in an hour"),
            (Millis::minutes(119), "Runs out in an hour"),
            (Millis::hours(2), "Runs out in 2 hours"),
            (
                Millis::hours(3) + Millis::minutes(40),
                "Runs out in 3 hours",
            ),
            (Millis::DAY - Millis(1), "Runs out in 23 hours"),
            // A day ahead is the next day at the same time.
            (Millis::DAY, "Runs out tomorrow at 17:00"),
            // 48 hours, as made: two days ahead.
            (INVITATION_LIFETIME, "Runs out on Fri 18 Dec at 17:00"),
            // Stored with the old 7 days.
            (Millis::days(7), "Runs out on Wed 23 Dec at 17:00"),
        ];
        for (left, want) in cases {
            assert_eq!(line(left).as_deref(), Some(want), "{left:?}");
        }
        // Across midnight: 23:30, with 30 minutes, 25 hours and 48 hours left.
        let late = Millis(1_797_440_400_000 + 6 * 3_600_000 + 30 * 60_000);
        let line =
            |left: Millis| invitation_runs_out_line(InvitationStatus::Open, late + left, late, 0);
        assert_eq!(
            line(Millis::minutes(30)).as_deref(),
            Some("Runs out in 30 minutes")
        );
        assert_eq!(
            line(Millis::hours(5)).as_deref(),
            Some("Runs out in 5 hours")
        );
        assert_eq!(
            line(Millis::DAY).as_deref(),
            Some("Runs out tomorrow at 23:30")
        );
        // 25 hours from Wed 23:30 is Fri 00:30: not tomorrow.
        assert_eq!(
            line(Millis::hours(25)).as_deref(),
            Some("Runs out on Fri 18 Dec at 00:30")
        );
        assert_eq!(
            line(INVITATION_LIFETIME).as_deref(),
            Some("Runs out on Fri 18 Dec at 23:30")
        );
        // On the reader's clock: Bogotá (UTC-5) reads Wed 17:00 UTC as 12:00, and the old
        // 7 days as Wed 23 Dec 12:00; twelve hours ahead of UTC, 48 hours from Wed 17:00 is
        // Sat 05:00, a day later than UTC's Fri. Minutes and hours left are the same anywhere.
        let at = |left: Millis, offset: i32| {
            invitation_runs_out_line(InvitationStatus::Open, now + left, now, offset)
        };
        assert_eq!(
            at(Millis::DAY, -300).as_deref(),
            Some("Runs out tomorrow at 12:00")
        );
        assert_eq!(
            at(Millis::days(7), -300).as_deref(),
            Some("Runs out on Wed 23 Dec at 12:00")
        );
        assert_eq!(
            at(INVITATION_LIFETIME, 720).as_deref(),
            Some("Runs out on Sat 19 Dec at 05:00")
        );
        assert_eq!(
            at(Millis::hours(5), 720).as_deref(),
            Some("Runs out in 5 hours")
        );
        // No line once it ran out, nor for any other status.
        assert_eq!(
            invitation_runs_out_line(InvitationStatus::Open, now, now, 0),
            None
        );
        assert_eq!(
            invitation_runs_out_line(InvitationStatus::Open, now - Millis(1), now, 0),
            None
        );
        for status in [
            InvitationStatus::Expired,
            InvitationStatus::Accepted,
            InvitationStatus::Revoked,
        ] {
            assert_eq!(
                invitation_runs_out_line(status, now + Millis::HOUR, now, 0),
                None,
                "{status}"
            );
        }
    }

    /// Opening is recorded once, only while the invitation is open and has time left, and it is
    /// no state of its own: every move from an opened invitation is the move from an open one.
    #[test]
    fn an_invitation_records_its_first_opening_while_open() {
        let later = NOW + Millis::HOUR;
        assert!(records_opening(InvitationState::Open, later, None, NOW));
        assert!(!records_opening(
            InvitationState::Open,
            later,
            Some(NOW - Millis::MINUTE),
            NOW
        ));
        assert!(!records_opening(InvitationState::Open, NOW, None, NOW));
        for settled in [InvitationState::Accepted, InvitationState::Revoked] {
            assert!(!records_opening(settled, later, None, NOW), "{settled}");
        }
        assert_eq!(
            invitation_opened_line(InvitationStatus::Open, Some("3 min ago")).as_deref(),
            Some("Opened 3 min ago")
        );
        assert_eq!(
            invitation_opened_line(InvitationStatus::Open, None).as_deref(),
            Some("Not opened yet")
        );
        for s in [
            InvitationStatus::Expired,
            InvitationStatus::Accepted,
            InvitationStatus::Revoked,
        ] {
            assert_eq!(invitation_opened_line(s, Some("3 min ago")), None, "{s}");
        }
    }

    /// What each reader is told about an invitation in each status, and the refusal that carries
    /// it.
    #[test]
    fn a_late_move_on_an_invitation_says_what_happened() {
        use InvitationReader::{Admin, Invitee};
        use InvitationStatus as S;
        let stranger = Invitee { in_team: None };
        let member = Invitee {
            in_team: Some("Acme"),
        };
        let cases: [(S, Option<&str>, InvitationReader<'_>, Option<&str>); 12] = [
            (S::Open, None, Admin, None),
            (S::Open, None, member, None),
            (
                S::Accepted,
                Some("Ana"),
                Admin,
                Some("Ana accepted this invitation already."),
            ),
            (
                S::Accepted,
                Some("Ana"),
                stranger,
                Some("Ana accepted this invitation already."),
            ),
            (
                S::Accepted,
                None,
                Admin,
                Some("This invitation was accepted already."),
            ),
            (
                S::Accepted,
                Some("Ana"),
                member,
                Some("You are in Acme already."),
            ),
            (
                S::Revoked,
                None,
                Admin,
                Some("This invitation was revoked."),
            ),
            (
                S::Revoked,
                None,
                stranger,
                Some("This invitation was revoked. Ask for a new one."),
            ),
            (S::Revoked, None, member, Some("You are in Acme already.")),
            (S::Expired, None, Admin, Some("This invitation ran out.")),
            (
                S::Expired,
                None,
                stranger,
                Some("This invitation ran out. Ask for a new one."),
            ),
            (S::Expired, None, member, Some("You are in Acme already.")),
        ];
        for (status, by, reader, want) in cases {
            assert_eq!(
                invitation_outcome(status, by, reader).as_deref(),
                want,
                "{status} {by:?} {reader:?}"
            );
        }
        // The step's refusal, in the outcome's words; the code stays the step's.
        let accepted =
            invitation_step(InvitationState::Accepted, InvitationMove::Revoke).unwrap_err();
        let r = invitation_refusal(accepted, S::Accepted, Some("Ana"), Admin);
        assert_eq!(
            (r.code, r.message.as_str()),
            (Code::WrongState, "Ana accepted this invitation already.")
        );
        let late = invitation_step(
            InvitationState::Open,
            accept(NOW, Some(Role::Admin), None, None),
        )
        .unwrap_err();
        let r = invitation_refusal(late, S::Expired, None, stranger);
        assert_eq!(
            (r.code, r.message.as_str()),
            (Code::Expired, INVITATION_EXPIRED)
        );
        // A refusal about an open invitation keeps its own words.
        let soon = invitation_step(
            InvitationState::Open,
            resend(1, Some(NOW - Millis::minutes(2)), true),
        )
        .unwrap_err();
        let kept = invitation_refusal(soon.clone(), S::Open, None, Admin);
        assert_eq!(kept, soon);
        let wrong = invitation_step(
            InvitationState::Open,
            accept(
                NOW + Millis::HOUR,
                Some(Role::Admin),
                Some("ana@example.com"),
                None,
            ),
        )
        .unwrap_err();
        assert_eq!(
            invitation_refusal(wrong.clone(), S::Open, None, stranger),
            wrong
        );
    }

    #[test]
    fn an_invitation_is_sent_again_ten_minutes_after_the_last_email() {
        let sent = NOW - Millis::minutes(4);
        assert_eq!(
            invitation_resend_after(Some(sent)),
            Some(NOW + Millis::minutes(6))
        );
        assert_eq!(
            invitation_resend_wait(Some(sent), NOW),
            Some(Millis::minutes(6))
        );
        assert_eq!(
            invitation_resend_wait(Some(NOW - INVITATION_RESEND_AFTER), NOW),
            None
        );
        assert_eq!(invitation_resend_wait(None, NOW), None);
        assert_eq!(invitation_resend_after(None), None);
        assert_eq!(INVITATION_SENDS_MAX, 6);
    }

    #[test]
    fn an_address_is_invited_once_and_never_twice_into_the_team() {
        assert!(may_invite_address("ana@example.com", false, false).is_ok());
        let r = may_invite_address("Ana@Example.com", true, false).unwrap_err();
        assert_eq!(
            (r.code, r.message.as_str()),
            (Code::WrongState, "Ana@Example.com is in this team already.")
        );
        let r = may_invite_address("ana@example.com", false, true).unwrap_err();
        assert_eq!(
            r.message,
            "There is an invitation for this address already; send it again or revoke it."
        );
        for s in [Surface::Browser, Surface::App] {
            assert!(may_manage_people_from(s).is_ok());
        }
        for s in [Surface::Command, Surface::Agent] {
            assert_eq!(
                may_manage_people_from(s).unwrap_err().code,
                Code::NotAllowed
            );
        }
        assert_eq!(
            invitation_url("https://app.rondun.com/", "i1", "s3"),
            "https://app.rondun.com/invitations/i1#s3"
        );
    }

    #[test]
    fn a_person_keeps_one_way_to_sign_in() {
        let both = Methods {
            email: true,
            github: true,
        };
        assert_eq!(
            may_remove_method(both, SignInMethod::Email),
            Ok(Methods {
                email: false,
                github: true
            })
        );
        assert_eq!(
            may_remove_method(both, SignInMethod::Github),
            Ok(Methods {
                email: true,
                github: false
            })
        );
        let email_only = Methods {
            email: true,
            github: false,
        };
        assert_eq!(
            may_remove_method(email_only, SignInMethod::Email)
                .unwrap_err()
                .code,
            Code::LastMethod
        );
        let r = may_remove_method(email_only, SignInMethod::Github).unwrap_err();
        assert_eq!((r.code, r.message.as_str()), (Code::WrongState, NO_GITHUB));
        let github_only = Methods {
            email: false,
            github: true,
        };
        assert_eq!(
            may_remove_method(github_only, SignInMethod::Github)
                .unwrap_err()
                .code,
            Code::LastMethod
        );
        assert_eq!(
            may_remove_method(github_only, SignInMethod::Email)
                .unwrap_err()
                .message,
            NO_EMAIL
        );
        assert!(may_add_email(false).is_ok());
        let r = may_add_email(true).unwrap_err();
        assert_eq!(
            (r.code, r.message.as_str()),
            (
                Code::MethodTaken,
                "This address belongs to another account."
            )
        );
        assert!(may_connect_github(false, GithubNow::None).is_ok());
        assert!(may_connect_github(false, GithubNow::Same).is_ok());
        assert_eq!(
            may_connect_github(false, GithubNow::Other)
                .unwrap_err()
                .code,
            Code::WrongState
        );
        let r = may_connect_github(true, GithubNow::None).unwrap_err();
        assert_eq!(
            (r.code, r.message.as_str()),
            (
                Code::MethodTaken,
                "This GitHub account belongs to another rondun account."
            )
        );
    }

    #[test]
    fn a_name_has_1_to_200_characters() {
        assert_eq!(person_name("  Ana Díaz ").as_deref(), Ok("Ana Díaz"));
        assert_eq!(person_name("A\u{7}na").as_deref(), Ok("Ana"));
        assert_eq!(
            person_name(&"é".repeat(200)).map(|n| n.chars().count()),
            Ok(200)
        );
        for bad in ["", "   ", "\u{7}", &"é".repeat(201)] {
            assert_eq!(
                person_name(bad).unwrap_err().message,
                NAME_LENGTH,
                "{bad:?}"
            );
        }
    }

    /// Every stored state with each decision, by the reader who approved it or by another
    /// person, alive and run out.
    #[test]
    fn a_decision_on_a_machine_code_from_every_state() {
        use SignInDecision as D;
        use SignInState as S;
        let live = NOW + Millis::MINUTE;
        let expect = |from: S, d: D, mine: bool, alive: bool| -> Result<S, Code> {
            match (from, d) {
                (S::Approved | S::Used, D::Approve) if mine => Ok(from),
                (S::Refused, D::Refuse) => Ok(S::Refused),
                (S::Waiting, _) if !alive => Err(Code::Expired),
                (S::Waiting, D::Approve) => Ok(S::Approved),
                (S::Waiting, D::Refuse) => Ok(S::Refused),
                _ => Err(Code::WrongState),
            }
        };
        for from in <S as crate::ClosedList>::ALL {
            for d in <D as crate::ClosedList>::ALL {
                for mine in [true, false] {
                    for (alive, expires) in [(true, live), (false, NOW)] {
                        let got = sign_in_decide(*from, *d, mine, expires, NOW).map_err(|r| r.code);
                        assert_eq!(
                            got,
                            expect(*from, *d, mine, alive),
                            "{from} {d} mine={mine} alive={alive}"
                        );
                    }
                }
            }
        }
        let r = |from, d| {
            sign_in_decide(from, d, false, live, NOW)
                .unwrap_err()
                .message
        };
        assert_eq!(r(S::Approved, D::Approve), SIGN_IN_WAS_APPROVED);
        assert_eq!(r(S::Refused, D::Approve), SIGN_IN_WAS_REFUSED);
        assert_eq!(
            sign_in_decide(S::Waiting, D::Approve, false, NOW, NOW)
                .unwrap_err()
                .message,
            SIGN_IN_CODE_EXPIRED
        );
        assert_eq!(
            device_url("https://app.rondun.com", "ABCD-EFGH"),
            "https://app.rondun.com/device?code=ABCD-EFGH"
        );
    }

    #[test]
    fn a_sign_in_code_is_used_once_and_only_in_time() {
        let until = NOW + SIGN_IN_LIFETIME;
        assert_eq!(
            sign_in_step(SignInState::Waiting, SignInMove::Approve, until, NOW),
            Ok(SignInState::Approved)
        );
        assert_eq!(
            sign_in_step(SignInState::Approved, SignInMove::Use, until, NOW),
            Ok(SignInState::Used)
        );
        assert_eq!(
            sign_in_step(SignInState::Used, SignInMove::Use, until, NOW)
                .unwrap_err()
                .code,
            Code::WrongState
        );
        assert_eq!(
            sign_in_step(SignInState::Waiting, SignInMove::Approve, NOW, NOW)
                .unwrap_err()
                .code,
            Code::Expired
        );
        assert_eq!(
            sign_in_status(SignInState::Approved, NOW, NOW),
            SignInStatus::Expired
        );
        assert_eq!(
            sign_in_status(SignInState::Refused, NOW, NOW),
            SignInStatus::Refused
        );
    }

    #[test]
    fn the_last_owner_cannot_leave() {
        let facts = MembershipFacts {
            actor_role: Some(Role::Owner),
            actor_is_target: true,
            target_role: Role::Owner,
            owners: 1,
        };
        assert_eq!(
            membership_step(facts, MembershipMove::Remove)
                .unwrap_err()
                .code,
            Code::LastOwner
        );
        assert_eq!(
            membership_step(facts, MembershipMove::ChangeRole(Role::Admin))
                .unwrap_err()
                .code,
            Code::LastOwner
        );
        let two = MembershipFacts { owners: 2, ..facts };
        assert_eq!(membership_step(two, MembershipMove::Remove), Ok(None));
    }

    #[test]
    fn admins_manage_members_and_only_owners_manage_owners() {
        let admin_on_member = MembershipFacts {
            actor_role: Some(Role::Admin),
            actor_is_target: false,
            target_role: Role::Member,
            owners: 1,
        };
        assert_eq!(
            membership_step(admin_on_member, MembershipMove::ChangeRole(Role::Admin)),
            Ok(Some(Role::Admin))
        );
        assert_eq!(
            membership_step(admin_on_member, MembershipMove::ChangeRole(Role::Owner))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        let member = MembershipFacts {
            actor_role: Some(Role::Member),
            ..admin_on_member
        };
        assert_eq!(
            membership_step(member, MembershipMove::Remove)
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        let outsider = MembershipFacts {
            actor_role: None,
            ..admin_on_member
        };
        assert_eq!(
            membership_step(outsider, MembershipMove::Remove)
                .unwrap_err()
                .code,
            Code::NotMember
        );
        let self_promote = MembershipFacts {
            actor_is_target: true,
            ..admin_on_member
        };
        assert_eq!(
            membership_step(self_promote, MembershipMove::ChangeRole(Role::Owner))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
    }

    #[test]
    fn a_cloud_key_lapses_when_its_maker_leaves_and_never_renews() {
        let until = NOW + CLOUD_KEY_LIFETIME;
        assert_eq!(
            cloud_key_status(CloudKeyState::Active, until, NOW, true),
            CloudKeyStatus::Active
        );
        assert_eq!(
            cloud_key_status(CloudKeyState::Active, until, NOW, false),
            CloudKeyStatus::Lapsed
        );
        assert_eq!(
            cloud_key_status(CloudKeyState::Active, NOW, NOW, true),
            CloudKeyStatus::Expired
        );
        assert_eq!(
            cloud_key_status(CloudKeyState::Revoked, until, NOW, false),
            CloudKeyStatus::Revoked
        );
        assert_eq!(cloud_key_lifetime(true), Millis::days(7));
        assert_eq!(
            cloud_key_revoke(CloudKeyState::Active, true, Some(Role::Member)),
            Ok(CloudKeyState::Revoked)
        );
        assert_eq!(
            cloud_key_revoke(CloudKeyState::Active, false, Some(Role::Member))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        assert_eq!(
            cloud_key_revoke(CloudKeyState::Active, true, None)
                .unwrap_err()
                .code,
            Code::NotMember
        );
    }

    #[test]
    fn a_machine_is_removed_by_its_person_or_an_admin() {
        assert_eq!(
            machine_remove(MachineState::Active, true, None),
            Ok(MachineState::Removed)
        );
        assert_eq!(
            machine_remove(MachineState::Active, false, Some(Role::Admin)),
            Ok(MachineState::Removed)
        );
        assert_eq!(
            machine_remove(MachineState::Active, false, Some(Role::Member))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        assert_eq!(
            machine_remove(MachineState::Removed, true, None),
            Ok(MachineState::Removed)
        );
    }

    #[test]
    fn a_personal_workspace_takes_no_invitation() {
        assert!(may_invite(false).is_ok());
        let r = may_invite(true).unwrap_err();
        assert_eq!(r.code, Code::NotAllowed);
        assert_eq!(
            r.message,
            "A workspace of your own has no other members. Make a team to work with others."
        );
    }

    #[test]
    fn the_cloud_is_free_until_the_switch_then_a_trial_then_paid_or_ended() {
        let signed_in = Millis::days(100);
        // Off: free, whatever the dates.
        assert_eq!(
            cloud(None, None, signed_in, Millis::days(500)),
            Cloud {
                access: CloudAccess::Free,
                trial_ends: None
            }
        );
        // On before the sign-in: the trial runs 14 days from the sign-in.
        let on = Some(Millis::days(50));
        let c = cloud(on, None, signed_in, Millis::days(101));
        assert_eq!(c.access, CloudAccess::Trial);
        assert_eq!(c.trial_ends, Some(Millis::days(114)));
        assert_eq!(
            cloud_access(on, None, signed_in, Millis::days(114)),
            CloudAccess::Ended
        );
        // On after the sign-in: a fresh 14 days from the switch.
        let late = Some(Millis::days(200));
        assert_eq!(
            cloud(late, None, signed_in, Millis::days(201)).trial_ends,
            Some(Millis::days(214))
        );
        // Paid until a date: paid before it, back to the trial's verdict after it.
        let paid = Some(Millis::days(300));
        assert_eq!(
            cloud(late, paid, signed_in, Millis::days(250)),
            Cloud {
                access: CloudAccess::Paid,
                trial_ends: None
            }
        );
        assert_eq!(
            cloud_access(late, paid, signed_in, Millis::days(300)),
            CloudAccess::Ended
        );
        assert!(!CloudAccess::Ended.may_send());
        for a in [CloudAccess::Paid, CloudAccess::Trial, CloudAccess::Free] {
            assert!(a.may_send());
            assert!(may_use_cloud(a, Some("Acme")).is_ok());
        }
    }

    #[test]
    fn a_team_may_use_the_cloud_when_one_owner_may() {
        let ended = Cloud {
            access: CloudAccess::Ended,
            trial_ends: Some(Millis::days(10)),
        };
        let trial = |d| Cloud {
            access: CloudAccess::Trial,
            trial_ends: Some(Millis::days(d)),
        };
        let paid = Cloud {
            access: CloudAccess::Paid,
            trial_ends: None,
        };
        assert_eq!(team_cloud([ended, trial(20), trial(30)]), trial(30));
        assert_eq!(team_cloud([trial(20), paid, ended]), paid);
        assert_eq!(team_cloud([ended]), ended);
        assert_eq!(team_cloud([]).access, CloudAccess::Ended);
    }

    #[test]
    fn an_ended_cloud_is_refused_in_words_for_the_workspace_or_the_team() {
        let own = may_use_cloud(CloudAccess::Ended, None).unwrap_err();
        assert_eq!(own.code, Code::CloudEnded);
        assert_eq!(
            own.message,
            "Your cloud trial ended. Your work stays on this machine."
        );
        let team = may_use_cloud(CloudAccess::Ended, Some("Acme")).unwrap_err();
        assert_eq!(
            team.message,
            "The cloud trial ended for Acme. Work is kept on this machine and sent when the cloud is on again."
        );
    }

    #[test]
    fn the_trial_line_counts_whole_days_left() {
        let now = Millis::days(100);
        let in_trial = |ends| Cloud {
            access: CloudAccess::Trial,
            trial_ends: Some(ends),
        };
        assert_eq!(
            trial_line(in_trial(Millis::days(112)), now).as_deref(),
            Some("12 days left in the trial")
        );
        assert_eq!(
            trial_line(in_trial(Millis::days(111) + Millis::HOUR), now).as_deref(),
            Some("12 days left in the trial")
        );
        assert_eq!(
            trial_line(in_trial(Millis::days(101)), now).as_deref(),
            Some("Last day of the trial")
        );
        assert_eq!(
            trial_line(in_trial(now + Millis::HOUR), now).as_deref(),
            Some("Last day of the trial")
        );
        assert_eq!(
            trial_line(in_trial(now), now).as_deref(),
            Some("The cloud trial ended.")
        );
        let ended = Cloud {
            access: CloudAccess::Ended,
            trial_ends: Some(now),
        };
        assert_eq!(
            trial_line(ended, now).as_deref(),
            Some("The cloud trial ended.")
        );
        let free = Cloud {
            access: CloudAccess::Free,
            trial_ends: None,
        };
        assert_eq!(trial_line(free, now), None);
    }
}
