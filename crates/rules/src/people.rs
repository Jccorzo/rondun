//! People, teams and machines on the server (plan 01, 3.2): roles, invitations, sign-in codes and
//! machines.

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

/// How long an invitation can be accepted.
pub const INVITATION_LIFETIME: Millis = Millis::days(7);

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

/// A move of an invitation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvitationMove {
    /// Someone accepts it. The inviter's role is read in the same write (plan 01, 3.2): an
    /// invitation from someone who is no longer an admin can't be accepted.
    Accept {
        now: Millis,
        expires_at: Millis,
        inviter_role: Option<Role>,
    },
    /// An admin withdraws it.
    Revoke,
}

/// The one function that moves an invitation: `open → accepted | revoked`.
pub fn invitation_step(
    from: InvitationState,
    mv: InvitationMove,
) -> Result<InvitationState, Refusal> {
    if from != InvitationState::Open {
        return refuse(Code::WrongState);
    }
    match mv {
        InvitationMove::Accept {
            now,
            expires_at,
            inviter_role,
        } => {
            if !expires_at.is_after(now) {
                return refuse(Code::Expired);
            }
            if !inviter_role.is_some_and(Role::is_admin) {
                return Err(Refusal::with_message(
                    Code::NotAllowed,
                    "The person who invited you is no longer an admin of this team.",
                ));
            }
            Ok(InvitationState::Accepted)
        }
        InvitationMove::Revoke => Ok(InvitationState::Revoked),
    }
}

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
        };
        assert_eq!(
            invitation_step(InvitationState::Open, ok),
            Ok(InvitationState::Accepted)
        );
        let lapsed = InvitationMove::Accept {
            now: NOW,
            expires_at: later,
            inviter_role: Some(Role::Member),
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
