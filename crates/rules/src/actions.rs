//! Which actions are allowed: one function per kind of thing, which `local-core` and `server`
//! both call, so every client shows the same buttons with the same reasons (plan 01, 2; plan 02,
//! 2.2 rule 2). A client never works out permissions itself.

use crate::checkpoint::CheckpointState;
use crate::claim::ClaimStatus;
use crate::closed_list;
use crate::email::EmailService;
use crate::github::{GateVerdict, InstallationState, Tied};
use crate::item::{Intake, ItemStatus, Source};
use crate::message::{MessageKind, MessageState};
use crate::note::NoteState;
use crate::people::{
    CloudKeyStatus, InvitationMove, InvitationState, InvitationStatus, MachineState,
    MembershipFacts, MembershipMove, Methods, Role, SignInMethod, SignInStatus,
};
use crate::session::SessionStatus;
use crate::{ClosedList, Millis};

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
        /// Take back a link between two sessions (`crate::session_link`).
        RemoveLink = "remove_link", "Remove link",
        Answer = "answer", "Answer",
        Withdraw = "withdraw", "Withdraw",
        AcceptNote = "accept_note", "Accept",
        RejectNote = "reject_note", "Decline",
        RetireNote = "retire_note", "Retire",
        DeleteCheckpoint = "delete_checkpoint", "Delete saved work",
        ChangeSettings = "change_settings", "Change settings",
        /// Make an invitation link that anyone who holds it accepts.
        Invite = "invite", "Create an invitation link",
        /// Invite an address: the server sends the email, and only that address accepts.
        InviteByEmail = "invite_by_email", "Invite by email",
        /// Send an invitation by email again, with a new link.
        ResendInvitation = "resend_invitation", "Send again",
        ChangeRole = "change_role", "Change role",
        RemoveMember = "remove_member", "Remove from the team",
        RemoveMachine = "remove_machine", "Remove this machine",
        RevokeInvitation = "revoke_invitation", "Revoke",
        /// Join the team of an invitation (the invitation page).
        AcceptInvitation = "accept_invitation", "Join",
        /// Add an email address to the account, or replace the one it has.
        AddEmail = "add_email", "Add email",
        RemoveEmail = "remove_email", "Remove email",
        ConnectGithub = "connect_github", "Connect GitHub",
        RemoveGithub = "remove_github", "Remove GitHub",
        /// Sign a machine in as the reader (the machine-approval page).
        ApproveSignIn = "approve_sign_in", "Approve",
        RefuseSignIn = "refuse_sign_in", "Refuse",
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
pub(crate) const NOT_OPEN: &str = "It is not open.";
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

/// The actions on a link between two sessions (`crate::session_link`). Both are one person's, and
/// `is_holders_person` says the reader is that person: an owner or an admin can't say where
/// someone else's work went on.
pub fn session_link_actions(actor: &Actor) -> Vec<Allowed> {
    let verdict = if actor.role.is_none() {
        no(Action::RemoveLink, NOT_MEMBER)
    } else if !actor.surface.is_person() {
        no(Action::RemoveLink, NOT_FOR_AGENTS)
    } else if !actor.is_holders_person {
        no(Action::RemoveLink, "Only the person of the sessions does.")
    } else {
        yes(Action::RemoveLink)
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

/// The facts about a team that inviting depends on, read in the same transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeamFacts {
    /// A person's own workspace takes no invitation (`people::may_invite`).
    pub is_personal: bool,
    /// Whether the server sends email now.
    pub email: EmailService,
}

/// The gate of inviting: a member, in the browser or the desktop app, an admin, not in a
/// person's own workspace.
fn invite_gate(
    action: Action,
    actor: &Actor,
    is_personal: bool,
    not_admin: &'static str,
) -> Allowed {
    if actor.role.is_none() {
        no(action, NOT_MEMBER)
    } else if crate::people::may_manage_people_from(actor.surface).is_err() {
        no(action, IN_BROWSER_OR_APP)
    } else if !actor.role.is_some_and(Role::is_admin) {
        no(action, not_admin)
    } else if is_personal {
        no(action, OWN_WORKSPACE)
    } else {
        yes(action)
    }
}

/// [`invite_gate`] in a person's own workspace: `people::may_invite`'s sentence.
const OWN_WORKSPACE: &str =
    "A workspace of your own has no other members. Make a team to work with others.";

/// The actions on a team as a whole, for this actor: `invite` (a link) and `invite_by_email`.
/// Both in the browser and the desktop app.
pub fn team_actions(actor: &Actor, team: TeamFacts) -> Vec<Allowed> {
    let link = invite_gate(
        Action::Invite,
        actor,
        team.is_personal,
        "Only an admin invites people.",
    );
    let mut email = invite_gate(
        Action::InviteByEmail,
        actor,
        team.is_personal,
        "Only an admin invites people.",
    );
    if email.allowed
        && let Err(r) =
            crate::email::email_available(team.email, crate::email::EmailUse::Invitation)
    {
        email = no(Action::InviteByEmail, email_reason(&r));
    }
    vec![link, email]
}

/// The static sentence of an `email_off` refusal from `email::email_available`.
fn email_reason(r: &crate::Refusal) -> &'static str {
    use crate::email::*;
    [
        EMAIL_OFF_SIGN_IN,
        EMAIL_PAUSED_SIGN_IN,
        EMAIL_OFF,
        EMAIL_PAUSED,
        EMAIL_OFF_INVITATION,
        EMAIL_PAUSED_INVITATION,
    ]
    .into_iter()
    .find(|s| *s == r.message)
    .unwrap_or(EMAIL_OFF)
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

/// The facts about an invitation that its actions depend on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvitationFacts {
    pub status: InvitationStatus,
    /// An invitation by email; a link invitation is never sent again.
    pub is_email: bool,
    pub sent_count: i32,
    pub last_sent_at: Option<Millis>,
    pub expires_at: Millis,
    pub now: Millis,
    /// Whether the server sends email now.
    pub email: EmailService,
}

/// The actions on an invitation, for this actor, in the browser or the desktop app: an admin
/// sends an invitation by email again (`resend_invitation`, only listed for one by email) and
/// revokes an open one (`revoke_invitation`).
pub fn invitation_actions(inv: &InvitationFacts, actor: &Actor) -> Vec<Allowed> {
    let gate = |action: Action, not_admin: &'static str| {
        if actor.role.is_none() {
            no(action, NOT_MEMBER)
        } else if inv.status != InvitationStatus::Open {
            no(action, NOT_OPEN)
        } else if crate::people::may_manage_people_from(actor.surface).is_err() {
            no(action, IN_BROWSER_OR_APP)
        } else if !actor.role.is_some_and(Role::is_admin) {
            no(action, not_admin)
        } else {
            yes(action)
        }
    };
    let mut out = Vec::new();
    if inv.is_email {
        let mut resend = gate(
            Action::ResendInvitation,
            "Only an admin sends invitations again.",
        );
        if resend.allowed {
            let step = crate::people::invitation_step(
                InvitationState::Open,
                InvitationMove::Resend {
                    now: inv.now,
                    expires_at: inv.expires_at,
                    is_email: true,
                    sent_count: inv.sent_count,
                    last_sent_at: inv.last_sent_at,
                },
            )
            .and_then(|_| {
                crate::email::email_available(inv.email, crate::email::EmailUse::Invitation)
            });
            if let Err(r) = step {
                resend = no(
                    Action::ResendInvitation,
                    match r.code {
                        crate::Code::RateLimited => RESEND_SOON,
                        crate::Code::EmailOff => email_reason(&r),
                        crate::Code::Expired => crate::people::INVITATION_EXPIRED,
                        _ => crate::people::RESENDS_USED_UP,
                    },
                );
            }
        }
        out.push(resend);
    }
    out.push(gate(
        Action::RevokeInvitation,
        "Only an admin revokes invitations.",
    ));
    out
}

/// `resend_invitation` within its 10 minutes; screens count down to `resend_after`.
pub const RESEND_SOON: &str = "It was sent less than 10 minutes ago.";

/// The facts the invitation page reads, under the team's lock when it accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcceptFacts<'a> {
    pub state: InvitationState,
    pub expires_at: Millis,
    pub now: Millis,
    /// The reader is signed in.
    pub signed_in: bool,
    /// The invitation's folded address; `None` for a link invitation.
    pub invited: Option<&'a str>,
    /// The reader's verified, folded address.
    pub reader_email: Option<&'a str>,
    /// The inviter's role in the team now.
    pub inviter_role: Option<Role>,
    pub team_is_personal: bool,
}

/// The action of the invitation page, for its reader: `accept_invitation`, refused with the
/// reason `invitation_accept` would give (`people::invitation_step`).
pub fn accept_actions(facts: &AcceptFacts<'_>, surface: Surface) -> Vec<Allowed> {
    let a = Action::AcceptInvitation;
    let verdict = if surface != Surface::Browser {
        no(a, IN_BROWSER)
    } else if facts.state == InvitationState::Accepted {
        no(a, "This invitation was used already.")
    } else if facts.state == InvitationState::Revoked {
        no(a, "This invitation was revoked.")
    } else if !facts.signed_in {
        no(a, "Sign in to join.")
    } else if facts.team_is_personal {
        no(a, OWN_WORKSPACE)
    } else {
        match crate::people::invitation_step(
            facts.state,
            InvitationMove::Accept {
                now: facts.now,
                expires_at: facts.expires_at,
                inviter_role: facts.inviter_role,
                invited: facts.invited,
                accepter: facts.reader_email,
            },
        ) {
            Ok(_) => yes(a),
            Err(r) => no(
                a,
                match r.code {
                    crate::Code::Expired => crate::people::INVITATION_EXPIRED,
                    crate::Code::WrongEmail => crate::Code::WrongEmail.label(),
                    crate::Code::NotAllowed => crate::people::INVITER_LAPSED,
                    _ => NOT_OPEN,
                },
            ),
        }
    };
    vec![verdict]
}

/// The facts the account screen reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountFacts {
    pub methods: Methods,
    /// Whether the server sends email now (adding an address sends a code).
    pub email: EmailService,
    /// Whether the server has GitHub sign-in.
    pub github_on: bool,
}

/// The actions of the account screen, in the browser: `add_email` (adds or replaces the
/// address), `remove_email`, `connect_github`, `remove_github`. The desktop app links there.
pub fn account_actions(facts: &AccountFacts, surface: Surface) -> Vec<Allowed> {
    let all = [
        Action::AddEmail,
        Action::RemoveEmail,
        Action::ConnectGithub,
        Action::RemoveGithub,
    ];
    if surface != Surface::Browser {
        return all.into_iter().map(|a| no(a, IN_BROWSER)).collect();
    }
    let remove = |a: Action, method: SignInMethod| match crate::people::may_remove_method(
        facts.methods,
        method,
    ) {
        Ok(_) => yes(a),
        Err(r) if r.code == crate::Code::LastMethod => no(a, crate::Code::LastMethod.label()),
        Err(_) if method == SignInMethod::Email => no(a, crate::people::NO_EMAIL),
        Err(_) => no(a, crate::people::NO_GITHUB),
    };
    let add = match crate::email::email_available(facts.email, crate::email::EmailUse::AddEmail) {
        Ok(()) => yes(Action::AddEmail),
        Err(r) => no(Action::AddEmail, email_reason(&r)),
    };
    let connect = if !facts.github_on {
        no(
            Action::ConnectGithub,
            "GitHub sign-in is off on this server.",
        )
    } else if facts.methods.github {
        no(Action::ConnectGithub, crate::people::OTHER_GITHUB)
    } else {
        yes(Action::ConnectGithub)
    };
    vec![
        add,
        remove(Action::RemoveEmail, SignInMethod::Email),
        connect,
        remove(Action::RemoveGithub, SignInMethod::Github),
    ]
}

/// The actions of the machine-approval page, for its signed-in reader: approve or refuse a
/// waiting code, in the browser.
pub fn sign_in_actions(status: SignInStatus, surface: Surface) -> Vec<Allowed> {
    let gate = |action: Action| {
        if surface != Surface::Browser {
            return no(action, IN_BROWSER);
        }
        match status {
            SignInStatus::Waiting => yes(action),
            SignInStatus::Expired => no(action, crate::people::SIGN_IN_CODE_EXPIRED),
            SignInStatus::Refused => no(action, "This sign-in was refused."),
            SignInStatus::Approved | SignInStatus::Used => {
                no(action, crate::people::SIGN_IN_WAS_APPROVED)
            }
        }
    };
    vec![gate(Action::ApproveSignIn), gate(Action::RefuseSignIn)]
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
/// the App on that account, which GitHub allows only its admins. `has_github`: the actor's
/// account has GitHub connected (an email-only person can't be the installer). `tied`: which
/// team it is tied to.
pub fn installation_actions(
    state: InstallationState,
    tied: Tied,
    is_installer: bool,
    has_github: bool,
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
    } else if !has_github {
        no(a, crate::people::CONNECT_GITHUB_FIRST)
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
        assert!(team_actions(&admin, team_on())[0].allowed);
        let member = member(Surface::Browser);
        let s = settings_actions(&member)[0];
        assert!(!s.allowed);
        assert_eq!(s.reason, Some("Only an admin changes settings."));
        let app = Actor {
            surface: Surface::App,
            ..admin
        };
        assert!(!settings_actions(&app)[0].allowed);
        assert!(invitation_actions(&link(InvitationStatus::Open), &admin)[0].allowed);
        assert!(!invitation_actions(&link(InvitationStatus::Expired), &admin)[0].allowed);
        assert!(!invitation_actions(&link(InvitationStatus::Open), &member)[0].allowed);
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
        assert!(installation_actions(active, Tied::No, true, true, &admin)[0].allowed);
        assert!(!installation_actions(active, Tied::No, false, true, &admin)[0].allowed);
        assert!(!installation_actions(active, Tied::Here, true, true, &admin)[0].allowed);
        assert!(!installation_actions(active, Tied::Elsewhere, true, true, &admin)[0].allowed);
        assert!(
            !installation_actions(InstallationState::Suspended, Tied::No, true, true, &admin)[0]
                .allowed
        );
        let member = Actor {
            role: Some(Role::Member),
            ..admin
        };
        assert!(!installation_actions(active, Tied::No, true, true, &member)[0].allowed);
        let command = Actor {
            surface: Surface::Command,
            ..admin
        };
        assert!(!installation_actions(active, Tied::No, true, true, &command)[0].allowed);
    }

    fn team_on() -> TeamFacts {
        TeamFacts {
            is_personal: false,
            email: EmailService::On,
        }
    }

    const T: Millis = Millis(10_000_000);

    fn link(status: InvitationStatus) -> InvitationFacts {
        InvitationFacts {
            status,
            is_email: false,
            sent_count: 0,
            last_sent_at: None,
            expires_at: T + crate::people::INVITATION_LIFETIME,
            now: T,
            email: EmailService::On,
        }
    }

    fn by_email(sent_count: i32, sent_ago: Millis) -> InvitationFacts {
        InvitationFacts {
            is_email: true,
            sent_count,
            last_sent_at: Some(T - sent_ago),
            ..link(InvitationStatus::Open)
        }
    }

    fn admin(surface: Surface) -> Actor {
        Actor {
            surface,
            role: Some(Role::Admin),
            is_holders_person: false,
            is_sender: false,
        }
    }

    #[test]
    fn admins_invite_in_the_browser_and_the_app() {
        for surface in [Surface::Browser, Surface::App] {
            let acts = team_actions(&admin(surface), team_on());
            assert_eq!(
                acts.iter().map(|a| a.action).collect::<Vec<_>>(),
                [Action::Invite, Action::InviteByEmail]
            );
            assert!(acts.iter().all(|a| a.allowed), "{surface}");
        }
        for surface in [Surface::Command, Surface::Agent] {
            for a in team_actions(&admin(surface), team_on()) {
                assert_eq!(a.reason, Some(IN_BROWSER_OR_APP), "{surface}");
            }
        }
        for a in team_actions(&member(Surface::App), team_on()) {
            assert_eq!(a.reason, Some("Only an admin invites people."));
        }
        let personal = TeamFacts {
            is_personal: true,
            ..team_on()
        };
        for a in team_actions(&admin(Surface::App), personal) {
            assert_eq!(a.reason, Some(OWN_WORKSPACE));
            assert_eq!(
                Some(
                    crate::people::may_invite(true)
                        .unwrap_err()
                        .message
                        .as_str()
                ),
                a.reason
            );
        }
        for (service, reason) in [
            (EmailService::Off, crate::email::EMAIL_OFF_INVITATION),
            (EmailService::Paused, crate::email::EMAIL_PAUSED_INVITATION),
        ] {
            let acts = team_actions(
                &admin(Surface::Browser),
                TeamFacts {
                    email: service,
                    ..team_on()
                },
            );
            assert!(find(&acts, Action::Invite).allowed);
            assert_eq!(find(&acts, Action::InviteByEmail).reason, Some(reason));
        }
    }

    #[test]
    fn an_invitation_by_email_is_sent_again_after_10_minutes_and_5_times_at_most() {
        let a = admin(Surface::App);
        let resend =
            |f: &InvitationFacts| find(&invitation_actions(f, &a), Action::ResendInvitation);
        assert!(resend(&by_email(1, Millis::minutes(10))).allowed);
        assert_eq!(
            resend(&by_email(1, Millis::minutes(9))).reason,
            Some(RESEND_SOON)
        );
        assert!(resend(&by_email(5, Millis::minutes(10))).allowed);
        assert_eq!(
            resend(&by_email(6, Millis::minutes(10))).reason,
            Some(crate::people::RESENDS_USED_UP)
        );
        let off = InvitationFacts {
            email: EmailService::Off,
            ..by_email(1, Millis::HOUR)
        };
        assert_eq!(
            resend(&off).reason,
            Some(crate::email::EMAIL_OFF_INVITATION)
        );
        let expired = InvitationFacts {
            status: InvitationStatus::Expired,
            ..by_email(1, Millis::HOUR)
        };
        assert_eq!(resend(&expired).reason, Some(NOT_OPEN));
        // A link invitation lists only revoke.
        let acts = invitation_actions(&link(InvitationStatus::Open), &a);
        assert_eq!(acts.len(), 1);
        assert_eq!(acts[0].action, Action::RevokeInvitation);
        assert!(acts[0].allowed);
        // The command and agents don't manage invitations; members don't either.
        for f in [by_email(1, Millis::HOUR), link(InvitationStatus::Open)] {
            for x in invitation_actions(&f, &admin(Surface::Command)) {
                assert_eq!(x.reason, Some(IN_BROWSER_OR_APP));
            }
            for x in invitation_actions(&f, &member(Surface::Browser)) {
                assert!(!x.allowed && x.reason.is_some());
            }
        }
    }

    #[test]
    fn the_invitation_page_says_why_it_cannot_join() {
        let open = AcceptFacts {
            state: InvitationState::Open,
            expires_at: T + Millis::DAY,
            now: T,
            signed_in: true,
            invited: Some("ana@example.com"),
            reader_email: Some("ana@example.com"),
            inviter_role: Some(Role::Admin),
            team_is_personal: false,
        };
        let one = |f: AcceptFacts<'_>| accept_actions(&f, Surface::Browser)[0];
        assert!(one(open).allowed);
        assert!(
            one(AcceptFacts {
                invited: None,
                reader_email: None,
                ..open
            })
            .allowed
        );
        let cases: [(AcceptFacts<'_>, &str); 8] = [
            (
                AcceptFacts {
                    signed_in: false,
                    ..open
                },
                "Sign in to join.",
            ),
            (
                AcceptFacts {
                    reader_email: Some("bob@example.com"),
                    ..open
                },
                crate::Code::WrongEmail.label(),
            ),
            (
                AcceptFacts {
                    reader_email: None,
                    ..open
                },
                crate::Code::WrongEmail.label(),
            ),
            (
                AcceptFacts {
                    expires_at: T,
                    ..open
                },
                crate::people::INVITATION_EXPIRED,
            ),
            (
                AcceptFacts {
                    inviter_role: Some(Role::Member),
                    ..open
                },
                crate::people::INVITER_LAPSED,
            ),
            (
                AcceptFacts {
                    team_is_personal: true,
                    ..open
                },
                OWN_WORKSPACE,
            ),
            (
                AcceptFacts {
                    state: InvitationState::Revoked,
                    ..open
                },
                "This invitation was revoked.",
            ),
            (
                AcceptFacts {
                    state: InvitationState::Accepted,
                    ..open
                },
                "This invitation was used already.",
            ),
        ];
        for (facts, reason) in cases {
            assert_eq!(one(facts).reason, Some(reason), "{facts:?}");
        }
        assert_eq!(
            accept_actions(&open, Surface::App)[0].reason,
            Some(IN_BROWSER)
        );
    }

    #[test]
    fn the_account_keeps_one_way_to_sign_in() {
        let both = AccountFacts {
            methods: Methods {
                email: true,
                github: true,
            },
            email: EmailService::On,
            github_on: true,
        };
        let acts = account_actions(&both, Surface::Browser);
        assert_eq!(
            acts.iter().map(|a| a.action).collect::<Vec<_>>(),
            [
                Action::AddEmail,
                Action::RemoveEmail,
                Action::ConnectGithub,
                Action::RemoveGithub
            ]
        );
        assert!(find(&acts, Action::AddEmail).allowed);
        assert!(find(&acts, Action::RemoveEmail).allowed);
        assert!(find(&acts, Action::RemoveGithub).allowed);
        assert_eq!(
            find(&acts, Action::ConnectGithub).reason,
            Some(crate::people::OTHER_GITHUB)
        );
        let email_only = AccountFacts {
            methods: Methods {
                email: true,
                github: false,
            },
            ..both
        };
        let acts = account_actions(&email_only, Surface::Browser);
        assert_eq!(
            find(&acts, Action::RemoveEmail).reason,
            Some(crate::Code::LastMethod.label())
        );
        assert_eq!(
            find(&acts, Action::RemoveGithub).reason,
            Some(crate::people::NO_GITHUB)
        );
        assert!(find(&acts, Action::ConnectGithub).allowed);
        let github_only = AccountFacts {
            methods: Methods {
                email: false,
                github: true,
            },
            email: EmailService::Off,
            github_on: true,
        };
        let acts = account_actions(&github_only, Surface::Browser);
        assert_eq!(
            find(&acts, Action::AddEmail).reason,
            Some(crate::email::EMAIL_OFF)
        );
        assert_eq!(
            find(&acts, Action::RemoveEmail).reason,
            Some(crate::people::NO_EMAIL)
        );
        assert_eq!(
            find(&acts, Action::RemoveGithub).reason,
            Some(crate::Code::LastMethod.label())
        );
        let no_github_server = AccountFacts {
            github_on: false,
            ..email_only
        };
        assert!(
            !find(
                &account_actions(&no_github_server, Surface::Browser),
                Action::ConnectGithub
            )
            .allowed
        );
        for a in account_actions(&both, Surface::App) {
            assert_eq!(a.reason, Some(IN_BROWSER));
        }
    }

    #[test]
    fn a_machine_is_approved_while_its_code_waits() {
        for status in SignInStatus::ALL {
            let acts = sign_in_actions(*status, Surface::Browser);
            assert_eq!(acts.len(), 2);
            for a in &acts {
                assert_eq!(a.allowed, *status == SignInStatus::Waiting, "{status}");
                assert_eq!(a.allowed, a.reason.is_none());
            }
        }
        for a in sign_in_actions(SignInStatus::Waiting, Surface::App) {
            assert_eq!(a.reason, Some(IN_BROWSER));
        }
    }

    #[test]
    fn an_email_only_admin_connects_github_before_tying_an_installation() {
        let admin = admin(Surface::Browser);
        let a = installation_actions(InstallationState::Active, Tied::No, false, false, &admin)[0];
        assert_eq!(a.reason, Some(crate::people::CONNECT_GITHUB_FIRST));
    }
}
