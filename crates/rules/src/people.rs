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
}
