//! Which actions are allowed: one function per kind of thing, which `local-core` and `server`
//! both call, so every client shows the same buttons with the same reasons (plan 01, 2; plan 02,
//! 2.2 rule 2). A client never works out permissions itself.

use crate::checkpoint::CheckpointState;
use crate::claim::ClaimStatus;
use crate::closed_list;
use crate::github::{GateVerdict, InstallationState, Tied};
use crate::item::{Intake, ItemStatus, Source};
use crate::message::{MessageKind, MessageState};
use crate::note::NoteState;
use crate::people::{
    CloudKeyStatus, InvitationStatus, MachineState, MembershipFacts, MembershipMove, Role,
};
use crate::session::SessionStatus;

closed_list! {
    /// Where a request comes from.
    pub enum Surface("surface") {
        /// The web app, with the person's cookie. Decisions only a person may make happen here.
        Browser = "browser", "Browser",
        /// The desktop app on the person's machine.
        App = "app", "Desktop app",
        /// The `rondun` command typed by a person.
        Command = "command", "Command",
        /// An agent: a hook or an MCP tool. No agent approves, overrides or takes work from a
        /// live session.
        Agent = "agent", "Agent",
    }
}

impl Surface {
    pub fn is_person(self) -> bool {
        self != Surface::Agent
    }
}

closed_list! {
    /// An action a screen or a tool may offer.
    pub enum Action("action") {
        Claim = "claim", "Take",
        Release = "release", "Let go",
        TakeOver = "take_over", "Take over",
        HoldBack = "hold_back", "Hold back",
        Reopen = "reopen", "Allow taking again",
        Close = "close", "Close",
        Revoke = "revoke", "Stop this session",
        Answer = "answer", "Answer",
        Withdraw = "withdraw", "Withdraw",
        AcceptNote = "accept_note", "Accept",
        RejectNote = "reject_note", "Decline",
        RetireNote = "retire_note", "Retire",
        DeleteCheckpoint = "delete_checkpoint", "Delete saved work",
        ChangeSettings = "change_settings", "Change settings",
        Invite = "invite", "Invite someone",
        ChangeRole = "change_role", "Change role",
        RemoveMember = "remove_member", "Remove from the team",
        RemoveMachine = "remove_machine", "Remove this machine",
        RevokeInvitation = "revoke_invitation", "Revoke",
        RevokeCloudKey = "revoke_cloud_key", "Revoke this key",
        RevokeConnectorGrant = "revoke_connector_grant", "Disconnect",
        OverrideGate = "override_gate", "Let it merge",
        TieInstallation = "tie_installation", "Connect to this team",
        WriteFile = "write_file", "Save",
        DeleteFile = "delete_file", "Delete",
        RestoreFile = "restore_file", "Restore",
        RestoreVersion = "restore_version", "Restore this version",
        KeepBoth = "keep_both", "Keep both",
        UseCopy = "use_copy", "Use this version",
        ShareFile = "share_file", "Share with the team",
        /// Clear a deleted file's content now, instead of after its 30 days.
        PurgeFile = "purge_file", "Delete permanently",
        /// Clear the content of every version of a file but its newest.
        PurgeVersions = "purge_versions", "Delete old versions",
        CreateProject = "create_project", "New project",
        DeleteProject = "delete_project", "Delete project",
        /// Delete every deleted file of a project permanently.
        EmptyDeleted = "empty_deleted", "Empty deleted files",
        MoveRepository = "move_repository", "Move to another project",
        CreateShortcut = "create_shortcut", "Add shortcut",
        RemoveShortcut = "remove_shortcut", "Remove shortcut",
        FollowProject = "follow_project", "Sync on this machine",
        UnfollowProject = "unfollow_project", "Stop syncing on this machine",
        PutBack = "put_back", "Put the files back",
        ConfirmDeletes = "confirm_deletes", "Yes, they are deleted",
    }
}

/// Who asks, as read in the same transaction as the write (plan 01, 3: "Re-read the actor's
/// role"). On a repository whose home is `machine`, the one person is `Owner`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Actor {
    pub surface: Surface,
    /// `None`: not a member (any more).
    pub role: Option<Role>,
    /// The actor is the person of the session that holds the thing (or is that session).
    pub is_holders_person: bool,
    /// The actor sent the message, or offered the takeover.
    pub is_sender: bool,
}

/// One action with its verdict. A refused action carries the sentence the screen shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allowed {
    pub action: Action,
    pub allowed: bool,
    pub reason: Option<&'static str>,
}

pub(crate) fn yes(action: Action) -> Allowed {
    Allowed {
        action,
        allowed: true,
        reason: None,
    }
}

pub(crate) fn no(action: Action, reason: &'static str) -> Allowed {
    Allowed {
        action,
        allowed: false,
        reason: Some(reason),
    }
}

pub(crate) const NOT_MEMBER: &str = "You are not in this team any more.";
pub(crate) const IN_BROWSER: &str = "A person does this in the browser.";
pub(crate) const IN_BROWSER_OR_APP: &str = "A person does this in the browser or the desktop app.";
pub(crate) const NOT_FOR_AGENTS: &str = "A person does this, not an agent.";

/// The facts about an item that its actions depend on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemFacts {
    pub status: ItemStatus,
    pub source: Source,
    pub intake: Intake,
    /// The status of the item's held claim, if any.
    pub claim: Option<ClaimStatus>,
    /// A takeover of the item is already offered.
    pub open_offer: bool,
}

/// The actions on an item, for this actor.
pub fn item_actions(item: &ItemFacts, actor: &Actor) -> Vec<Allowed> {
    if actor.role.is_none() {
        return [
            Action::Claim,
            Action::Release,
            Action::TakeOver,
            Action::HoldBack,
            Action::Close,
        ]
        .into_iter()
        .map(|a| no(a, NOT_MEMBER))
        .collect();
    }
    let mut out = Vec::new();

    out.push(match item.status {
        ItemStatus::Ready => yes(Action::Claim),
        ItemStatus::InProgress => no(Action::Claim, "Someone holds it."),
        ItemStatus::Paused => no(Action::Claim, "Its agent stopped. Take it over instead."),
        ItemStatus::Held => no(Action::Claim, "A person held it back."),
        ItemStatus::InReview => no(Action::Claim, "It is in review."),
        ItemStatus::Done => no(Action::Claim, "It is closed."),
    });

    let held = matches!(item.claim, Some(ClaimStatus::Live | ClaimStatus::Paused));
    out.push(if !held {
        no(Action::Release, "Nobody holds it.")
    } else if actor.is_holders_person {
        yes(Action::Release)
    } else {
        no(Action::Release, "Only its holder lets go.")
    });

    out.push(
        match crate::takeover::may_offer(item.claim, item.open_offer, actor) {
            Ok(()) => yes(Action::TakeOver),
            Err(r) => no(Action::TakeOver, takeover_reason(r.code, item.claim)),
        },
    );

    let open = item.status != ItemStatus::Done;
    match item.intake {
        Intake::Open if !open => out.push(no(Action::HoldBack, "It is closed.")),
        Intake::Open if !actor.surface.is_person() => {
            out.push(no(Action::HoldBack, NOT_FOR_AGENTS))
        }
        Intake::Open => out.push(yes(Action::HoldBack)),
        Intake::Held if !actor.surface.is_person() => out.push(no(Action::Reopen, NOT_FOR_AGENTS)),
        Intake::Held => out.push(yes(Action::Reopen)),
    }

    out.push(match (item.source, open) {
        (Source::Github, _) => no(Action::Close, "A GitHub issue is closed on GitHub."),
        (Source::Local, false) => no(Action::Close, "It is closed."),
        (Source::Local, true) if actor.is_holders_person || actor.surface.is_person() => {
            yes(Action::Close)
        }
        (Source::Local, true) => no(Action::Close, "Only its holder or a person closes it."),
    });
    out
}

fn takeover_reason(code: crate::Code, claim: Option<ClaimStatus>) -> &'static str {
    match code {
        crate::Code::TakeoverOpen => "A takeover is already offered.",
        crate::Code::NotMember => NOT_MEMBER,
        crate::Code::NotAllowed => {
            "Its agent is still working. Only its person or an admin can take it over."
        }
        _ if claim.is_none() => "Nobody holds it: take it instead.",
        _ => "It can't be taken over now.",
    }
}

/// The actions on a session, for this actor.
pub fn session_actions(session: SessionStatus, actor: &Actor) -> Vec<Allowed> {
    let open = matches!(
        session,
        SessionStatus::Working | SessionStatus::Idle | SessionStatus::Paused
    );
    let verdict = if actor.role.is_none() {
        no(Action::Revoke, NOT_MEMBER)
    } else if !open {
        no(Action::Revoke, "It is over already.")
    } else if !actor.surface.is_person() {
        no(Action::Revoke, NOT_FOR_AGENTS)
    } else if actor.is_holders_person || actor.role.is_some_and(Role::is_admin) {
        yes(Action::Revoke)
    } else {
        no(Action::Revoke, "Only its person or an admin stops it.")
    };
    vec![verdict]
}

/// The actions on a message, for this actor. `is_recipient`: the actor holds the item it was
/// sent to, or is the session it was sent to.
pub fn message_actions(
    kind: MessageKind,
    state: MessageState,
    is_recipient: bool,
    actor: &Actor,
) -> Vec<Allowed> {
    if kind == MessageKind::Notice {
        return Vec::new();
    }
    let open = state == MessageState::Open;
    let answer = if !open {
        no(Action::Answer, "It is not open.")
    } else if is_recipient || actor.role.is_some() {
        yes(Action::Answer)
    } else {
        no(Action::Answer, NOT_MEMBER)
    };
    let withdraw = if !open {
        no(Action::Withdraw, "It is not open.")
    } else if actor.is_sender {
        yes(Action::Withdraw)
    } else {
        no(Action::Withdraw, "Only its sender withdraws it.")
    };
    vec![answer, withdraw]
}

/// The actions on a note, for this actor. Decisions are the browser's.
pub fn note_actions(state: NoteState, actor: &Actor) -> Vec<Allowed> {
    let gate = |action: Action, wanted: NoteState, wrong: &'static str| {
        if actor.role.is_none() {
            no(action, NOT_MEMBER)
        } else if state != wanted {
            no(action, wrong)
        } else if actor.surface != Surface::Browser {
            no(action, IN_BROWSER)
        } else {
            yes(action)
        }
    };
    vec![
        gate(
            Action::AcceptNote,
            NoteState::Suggested,
            "It was decided already.",
        ),
        gate(
            Action::RejectNote,
            NoteState::Suggested,
            "It was decided already.",
        ),
        gate(
            Action::RetireNote,
            NoteState::Accepted,
            "Only an accepted note is retired.",
        ),
    ]
}

/// The actions on a checkpoint, for this actor.
pub fn checkpoint_actions(state: CheckpointState, actor: &Actor) -> Vec<Allowed> {
    let verdict = if actor.role.is_none() {
        no(Action::DeleteCheckpoint, NOT_MEMBER)
    } else if state != CheckpointState::Stored {
        no(
            Action::DeleteCheckpoint,
            "There is nothing saved to delete.",
        )
    } else if !actor.surface.is_person() {
        no(Action::DeleteCheckpoint, NOT_FOR_AGENTS)
    } else if actor.is_holders_person || actor.role.is_some_and(Role::is_admin) {
        yes(Action::DeleteCheckpoint)
    } else {
        no(
            Action::DeleteCheckpoint,
            "Only its person or an admin deletes it.",
        )
    };
    vec![verdict]
}

/// The gate of the team's own decisions (settings, invitations): a member, in the browser, an
/// admin.
fn admin_gate(action: Action, actor: &Actor, not_admin: &'static str) -> Allowed {
    if actor.role.is_none() {
        no(action, NOT_MEMBER)
    } else if actor.surface != Surface::Browser {
        no(action, IN_BROWSER)
    } else if !actor.role.is_some_and(Role::is_admin) {
        no(action, not_admin)
    } else {
        yes(action)
    }
}

/// The actions on a repository's settings, for this actor. Only an admin saves them, in the
/// browser (plan 02, 3.6).
pub fn settings_actions(actor: &Actor) -> Vec<Allowed> {
    vec![admin_gate(
        Action::ChangeSettings,
        actor,
        "Only an admin changes settings.",
    )]
}

/// The actions on a team as a whole, for this actor: inviting people.
pub fn team_actions(actor: &Actor) -> Vec<Allowed> {
    vec![admin_gate(
        Action::Invite,
        actor,
        "Only an admin invites people.",
    )]
}

fn membership_reason(code: crate::Code) -> &'static str {
    match code {
        crate::Code::NotMember => NOT_MEMBER,
        crate::Code::LastOwner => "A team needs an owner. Make someone else owner first.",
        _ => "Only an admin changes members; only an owner changes owners.",
    }
}

/// The actions on one membership, for this actor, from the facts `membership_step` reads.
/// `change_role` is allowed when at least one other role is.
pub fn member_actions(facts: MembershipFacts, surface: Surface) -> Vec<Allowed> {
    if facts.actor_role.is_none() {
        return vec![
            no(Action::ChangeRole, NOT_MEMBER),
            no(Action::RemoveMember, NOT_MEMBER),
        ];
    }
    if surface != Surface::Browser {
        return vec![
            no(Action::ChangeRole, IN_BROWSER),
            no(Action::RemoveMember, IN_BROWSER),
        ];
    }
    let change = if facts.actor_is_target {
        no(Action::ChangeRole, "Nobody changes their own role.")
    } else {
        let mut first_refusal = None;
        let mut any = false;
        for role in <Role as crate::ClosedList>::ALL {
            if *role == facts.target_role {
                continue;
            }
            match crate::people::membership_step(facts, MembershipMove::ChangeRole(*role)) {
                Ok(_) => any = true,
                Err(r) => {
                    first_refusal.get_or_insert(r.code);
                }
            }
        }
        if any {
            yes(Action::ChangeRole)
        } else {
            no(
                Action::ChangeRole,
                membership_reason(first_refusal.unwrap_or(crate::Code::NotAllowed)),
            )
        }
    };
    let remove = match crate::people::membership_step(facts, MembershipMove::Remove) {
        Ok(_) => yes(Action::RemoveMember),
        Err(r) => no(Action::RemoveMember, membership_reason(r.code)),
    };
    vec![change, remove]
}

/// The actions on a machine, for this actor: its person or an admin removes it.
pub fn machine_actions(
    state: MachineState,
    is_owner_of_machine: bool,
    actor: &Actor,
) -> Vec<Allowed> {
    let verdict = if actor.role.is_none() {
        no(Action::RemoveMachine, NOT_MEMBER)
    } else if state == MachineState::Removed {
        no(Action::RemoveMachine, "It is removed already.")
    } else if actor.surface != Surface::Browser {
        no(Action::RemoveMachine, IN_BROWSER)
    } else if crate::people::machine_remove(state, is_owner_of_machine, actor.role).is_ok() {
        yes(Action::RemoveMachine)
    } else {
        no(
            Action::RemoveMachine,
            "Only its person or an admin removes it.",
        )
    };
    vec![verdict]
}

/// The actions on an invitation, for this actor: an admin revokes an open one.
pub fn invitation_actions(status: InvitationStatus, actor: &Actor) -> Vec<Allowed> {
    if status != InvitationStatus::Open {
        let verdict = if actor.role.is_none() {
            no(Action::RevokeInvitation, NOT_MEMBER)
        } else {
            no(Action::RevokeInvitation, "It is not open.")
        };
        return vec![verdict];
    }
    vec![admin_gate(
        Action::RevokeInvitation,
        actor,
        "Only an admin revokes invitations.",
    )]
}

/// The actions on a cloud key, for this actor: its maker or an admin revokes it, in the browser.
pub fn cloud_key_actions(status: CloudKeyStatus, is_maker: bool, actor: &Actor) -> Vec<Allowed> {
    let verdict = if actor.role.is_none() {
        no(Action::RevokeCloudKey, NOT_MEMBER)
    } else if status == CloudKeyStatus::Revoked {
        no(Action::RevokeCloudKey, "It is revoked already.")
    } else if actor.surface != Surface::Browser {
        no(Action::RevokeCloudKey, IN_BROWSER)
    } else if is_maker || actor.role.is_some_and(Role::is_admin) {
        yes(Action::RevokeCloudKey)
    } else {
        no(
            Action::RevokeCloudKey,
            "Only its maker or an admin revokes it.",
        )
    };
    vec![verdict]
}

/// The actions on a pull request's merge gate check, for this actor (plan 01, 7). Letting a pull
/// request merge over another session's live claim is a person's decision in the browser, like
/// taking over work that is still running (plan 02, 5): the person whose claim it changes, or an
/// admin. `actor.is_holders_person` means the actor is the person of every claim the pull request
/// changes. Only "a person decides" can be let through; a refusal can't.
pub fn gate_actions(verdict: Option<GateVerdict>, actor: &Actor) -> Vec<Allowed> {
    let a = Action::OverrideGate;
    let verdict = if actor.role.is_none() {
        no(a, NOT_MEMBER)
    } else {
        match verdict {
            None => no(a, "It hasn't been checked yet."),
            Some(GateVerdict::Pass) => no(a, "It can merge already."),
            Some(GateVerdict::Overridden) => no(a, "A person let it merge already."),
            Some(GateVerdict::Refuse) => no(
                a,
                "This repository blocks overlaps, or its session was taken over: it can't be let through.",
            ),
            Some(GateVerdict::NeedsPerson) if actor.surface != Surface::Browser => {
                no(a, IN_BROWSER)
            }
            Some(GateVerdict::NeedsPerson)
                if actor.is_holders_person || actor.role.is_some_and(Role::is_admin) =>
            {
                yes(a)
            }
            Some(GateVerdict::NeedsPerson) => no(
                a,
                "Only the person whose claim it changes, or an admin, lets it merge.",
            ),
        }
    };
    vec![verdict]
}

/// The actions on a GitHub App installation, for this actor in this team (plan 01, 7: tied "by a
/// person who is an admin on both sides"). `is_installer`: the actor's GitHub account installed
/// the App on that account, which GitHub allows only its admins. `tied`: which team it is tied to.
pub fn installation_actions(
    state: InstallationState,
    tied: Tied,
    is_installer: bool,
    actor: &Actor,
) -> Vec<Allowed> {
    let a = Action::TieInstallation;
    let verdict = if actor.role.is_none() {
        no(a, NOT_MEMBER)
    } else if state != InstallationState::Active {
        no(a, "Only an active installation connects.")
    } else if tied == Tied::Here {
        no(a, "It is connected to this team.")
    } else if tied == Tied::Elsewhere {
        no(a, "It is connected to another team.")
    } else if actor.surface != Surface::Browser {
        no(a, IN_BROWSER)
    } else if !actor.role.is_some_and(Role::is_admin) {
        no(a, "Only an admin of this team connects it.")
    } else if !is_installer {
        no(
            a,
            "Only the person who installed the App on GitHub connects it.",
        )
    } else {
        yes(a)
    };
    vec![verdict]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    fn find(list: &[Allowed], action: Action) -> Allowed {
        *list
            .iter()
            .find(|a| a.action == action)
            .expect("action listed")
    }

    fn member(surface: Surface) -> Actor {
        Actor {
            surface,
            role: Some(Role::Member),
            is_holders_person: false,
            is_sender: false,
        }
    }

    fn item(status: ItemStatus, claim: Option<ClaimStatus>) -> ItemFacts {
        ItemFacts {
            status,
            source: Source::Local,
            intake: Intake::Open,
            claim,
            open_offer: false,
        }
    }

    #[test]
    fn every_refusal_has_a_reason() {
        let actors = [
            member(Surface::Browser),
            member(Surface::Agent),
            Actor {
                surface: Surface::Browser,
                role: None,
                is_holders_person: false,
                is_sender: false,
            },
        ];
        for actor in &actors {
            for status in ItemStatus::ALL {
                for a in item_actions(&item(*status, Some(ClaimStatus::Live)), actor) {
                    assert_eq!(a.allowed, a.reason.is_none(), "{a:?}");
                }
            }
            for s in SessionStatus::ALL {
                for a in session_actions(*s, actor) {
                    assert_eq!(a.allowed, a.reason.is_none(), "{a:?}");
                }
            }
            for n in NoteState::ALL {
                for a in note_actions(*n, actor) {
                    assert_eq!(a.allowed, a.reason.is_none(), "{a:?}");
                }
            }
        }
    }

    #[test]
    fn a_ready_item_can_be_taken_and_a_live_one_only_taken_over_by_its_person() {
        let ready = item_actions(&item(ItemStatus::Ready, None), &member(Surface::Agent));
        assert!(find(&ready, Action::Claim).allowed);
        assert!(!find(&ready, Action::TakeOver).allowed);
        let live = item_actions(
            &item(ItemStatus::InProgress, Some(ClaimStatus::Live)),
            &member(Surface::Browser),
        );
        let take_over = find(&live, Action::TakeOver);
        assert!(!take_over.allowed);
        assert_eq!(
            take_over.reason,
            Some("Its agent is still working. Only its person or an admin can take it over.")
        );
        let paused = item_actions(
            &item(ItemStatus::Paused, Some(ClaimStatus::Paused)),
            &member(Surface::Agent),
        );
        assert!(find(&paused, Action::TakeOver).allowed);
        assert!(!find(&paused, Action::Claim).allowed);
    }

    #[test]
    fn agents_never_decide_for_people() {
        let agent = member(Surface::Agent);
        assert!(
            note_actions(NoteState::Suggested, &agent)
                .iter()
                .all(|a| !a.allowed)
        );
        assert!(
            !session_actions(
                SessionStatus::Working,
                &Actor {
                    is_holders_person: true,
                    ..agent
                }
            )[0]
            .allowed
        );
        assert!(
            !find(
                &item_actions(&item(ItemStatus::Ready, None), &agent),
                Action::HoldBack
            )
            .allowed
        );
        let browser = member(Surface::Browser);
        assert!(
            find(
                &note_actions(NoteState::Suggested, &browser),
                Action::AcceptNote
            )
            .allowed
        );
    }

    #[test]
    fn questions_are_answered_by_the_recipient_or_a_member() {
        let outsider = Actor {
            surface: Surface::Agent,
            role: None,
            is_holders_person: false,
            is_sender: false,
        };
        let acts = message_actions(MessageKind::Question, MessageState::Open, true, &outsider);
        assert!(find(&acts, Action::Answer).allowed);
        assert!(!find(&acts, Action::Withdraw).allowed);
        assert!(
            message_actions(MessageKind::Notice, MessageState::Sent, true, &outsider).is_empty()
        );
        let deleted = checkpoint_actions(CheckpointState::Deleting, &member(Surface::Browser));
        assert!(!deleted[0].allowed);
    }

    #[test]
    fn team_decisions_are_an_admins_in_the_browser() {
        let admin = Actor {
            surface: Surface::Browser,
            role: Some(Role::Admin),
            is_holders_person: false,
            is_sender: false,
        };
        assert!(settings_actions(&admin)[0].allowed);
        assert!(team_actions(&admin)[0].allowed);
        let member = member(Surface::Browser);
        let s = settings_actions(&member)[0];
        assert!(!s.allowed);
        assert_eq!(s.reason, Some("Only an admin changes settings."));
        let app = Actor {
            surface: Surface::App,
            ..admin
        };
        assert!(!settings_actions(&app)[0].allowed);
        assert!(invitation_actions(InvitationStatus::Open, &admin)[0].allowed);
        assert!(!invitation_actions(InvitationStatus::Expired, &admin)[0].allowed);
        assert!(!invitation_actions(InvitationStatus::Open, &member)[0].allowed);
        assert!(machine_actions(MachineState::Active, true, &member)[0].allowed);
        assert!(!machine_actions(MachineState::Active, false, &member)[0].allowed);
        assert!(machine_actions(MachineState::Active, false, &admin)[0].allowed);
        assert!(!machine_actions(MachineState::Removed, true, &admin)[0].allowed);
    }

    #[test]
    fn member_actions_follow_membership_step() {
        let facts = |actor_role, actor_is_target, target_role, owners| MembershipFacts {
            actor_role,
            actor_is_target,
            target_role,
            owners,
        };
        let last_owner = member_actions(
            facts(Some(Role::Owner), true, Role::Owner, 1),
            Surface::Browser,
        );
        assert!(!find(&last_owner, Action::ChangeRole).allowed);
        let leave = find(&last_owner, Action::RemoveMember);
        assert!(!leave.allowed);
        assert_eq!(
            leave.reason,
            Some("A team needs an owner. Make someone else owner first.")
        );
        let admin_on_member = member_actions(
            facts(Some(Role::Admin), false, Role::Member, 1),
            Surface::Browser,
        );
        assert!(admin_on_member.iter().all(|a| a.allowed));
        let admin_on_owner = member_actions(
            facts(Some(Role::Admin), false, Role::Owner, 2),
            Surface::Browser,
        );
        assert!(admin_on_owner.iter().all(|a| !a.allowed));
        let member_on_member = member_actions(
            facts(Some(Role::Member), false, Role::Member, 1),
            Surface::Browser,
        );
        assert!(
            member_on_member
                .iter()
                .all(|a| !a.allowed && a.reason.is_some())
        );
        let self_leave = member_actions(
            facts(Some(Role::Member), true, Role::Member, 1),
            Surface::Browser,
        );
        assert!(find(&self_leave, Action::RemoveMember).allowed);
        assert!(!find(&self_leave, Action::ChangeRole).allowed);
    }

    #[test]
    fn a_person_lets_a_pull_request_merge_in_the_browser() {
        let member = Actor {
            surface: Surface::Browser,
            role: Some(Role::Member),
            is_holders_person: false,
            is_sender: false,
        };
        let holder = Actor {
            is_holders_person: true,
            ..member
        };
        let admin = Actor {
            role: Some(Role::Admin),
            ..member
        };
        let needs = Some(GateVerdict::NeedsPerson);
        assert!(gate_actions(needs, &holder)[0].allowed);
        assert!(gate_actions(needs, &admin)[0].allowed);
        assert!(!gate_actions(needs, &member)[0].allowed);
        let agent = Actor {
            surface: Surface::Agent,
            ..admin
        };
        assert!(!gate_actions(needs, &agent)[0].allowed);
        let command = Actor {
            surface: Surface::Command,
            ..admin
        };
        assert!(!gate_actions(needs, &command)[0].allowed);
        for v in [
            None,
            Some(GateVerdict::Pass),
            Some(GateVerdict::Overridden),
            Some(GateVerdict::Refuse),
        ] {
            assert!(!gate_actions(v, &admin)[0].allowed, "{v:?}");
        }
        let gone = Actor {
            role: None,
            ..admin
        };
        assert!(!gate_actions(needs, &gone)[0].allowed);
    }

    #[test]
    fn an_admin_who_installed_the_app_connects_it() {
        let admin = Actor {
            surface: Surface::Browser,
            role: Some(Role::Admin),
            is_holders_person: false,
            is_sender: false,
        };
        let active = InstallationState::Active;
        assert!(installation_actions(active, Tied::No, true, &admin)[0].allowed);
        assert!(!installation_actions(active, Tied::No, false, &admin)[0].allowed);
        assert!(!installation_actions(active, Tied::Here, true, &admin)[0].allowed);
        assert!(!installation_actions(active, Tied::Elsewhere, true, &admin)[0].allowed);
        assert!(
            !installation_actions(InstallationState::Suspended, Tied::No, true, &admin)[0].allowed
        );
        let member = Actor {
            role: Some(Role::Member),
            ..admin
        };
        assert!(!installation_actions(active, Tied::No, true, &member)[0].allowed);
        let command = Actor {
            surface: Surface::Command,
            ..admin
        };
        assert!(!installation_actions(active, Tied::No, true, &command)[0].allowed);
    }
}
