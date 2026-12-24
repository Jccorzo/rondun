//! What answers show: one view per kind of thing, each with its one word and the allowed actions
//! (plan 02, 2.2 rules 1 and 2). The local socket and the server send the same views.

use crate::common::*;
use crate::version::Version;
use crate::word::OpenWord;
use rules::actions::Action;
use rules::checkpoint::{CheckpointMode, CheckpointState};
use rules::claim::{ClaimStatus, PathMode};
use rules::email::MailState;
use rules::github::{GateSetup, GateVerdict, InstallationState};
use rules::handoff::HandoffState;
use rules::item::{ItemStatus, Source};
use rules::message::{MessageKind, MessageWord};
use rules::note::NoteWord;
use rules::people::{CloudKeyStatus, InvitationStatus, MachineState, Role};
use rules::repository::{CheckpointSetting, Home, Overlap, ShareStatus};
use rules::session::{Agent, PauseReason, SessionState, SessionWord};
use rules::session_link::LinkState;
use rules::setup::ConnectionWord;
use rules::takeover::{TakeoverReason, TakeoverStatus};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One action, and whether this reader may do it. A refused action says why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ActionView {
    pub action: OpenWord<Action>,
    pub allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl From<rules::actions::Allowed> for ActionView {
    fn from(a: rules::actions::Allowed) -> ActionView {
        ActionView {
            action: a.action.into(),
            allowed: a.allowed,
            reason: a.reason.map(str::to_owned),
        }
    }
}

/// Turns `rules`' verdicts into views.
pub fn action_views(list: Vec<rules::actions::Allowed>) -> Vec<ActionView> {
    list.into_iter().map(ActionView::from).collect()
}

/// A repository, as answers name it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoryRef {
    pub id: RepositoryId,
    pub name: String,
    pub home: OpenWord<Home>,
    /// The team it is in now, on the server's answers (the board, the settings, the notes, the
    /// teams of `me`). A machine that reads another team here than the one it keeps for the
    /// repository learns that the repository moved (by a move from another of the person's
    /// machines, or the browser): it settles its own pending move as accepted, or takes
    /// `repository::HomeMove::Rehome` to that team. `None` from an older server, and for a
    /// repository on this machine only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamId>,
}

/// Whether a person, or a team, may use the cloud, and until when the trial runs
/// (`rules::people::cloud`, `rules::people::team_cloud`), read when the answer is made.
/// Screens show `rules::people::trial_line` of it, with the answer's `server_time` as now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudView {
    pub access: OpenWord<rules::people::CloudAccess>,
    /// When the trial ends: set for `trial` and `ended`, `None` for `paid` and `free`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial_ends: Option<Time>,
}

impl From<rules::people::Cloud> for CloudView {
    fn from(c: rules::people::Cloud) -> CloudView {
        CloudView {
            access: c.access.into(),
            trial_ends: c.trial_ends.map(Time::from),
        }
    }
}

impl CloudView {
    /// The `rules` value back, for `rules::people::trial_line` and `may_use_cloud`. An access
    /// this version doesn't know reads as `None`: show nothing, refuse nothing.
    pub fn known(&self) -> Option<rules::people::Cloud> {
        Some(rules::people::Cloud {
            access: self.access.known()?,
            trial_ends: self.trial_ends.map(rules::Millis::from),
        })
    }
}

/// A team of the person that already has a repository with a given address (root key): the
/// team's own repository. Answered by `team_copies`, carried by a move refused because the
/// target has the repository, and shown by the card `rules::attention::Card::TeamHasIt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamCopy {
    pub team: TeamId,
    pub team_name: String,
    /// The team's repository: its id there, its name, `home: team` and `team`.
    pub repository: RepositoryRef,
    /// The address it was found by (`github:<number>` or the cleaned remote address).
    pub root_key: String,
}

/// An agent session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionView {
    pub id: SessionId,
    pub handle: SessionHandle,
    pub agent: OpenWord<Agent>,
    /// `None` for an unattended session (release 3).
    pub person: Option<PersonRef>,
    pub machine: MachineRef,
    pub word: OpenWord<SessionWord>,
    /// Set when the word is `stopped`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<OpenWord<PauseReason>>,
    /// The item it holds, if any.
    pub item: Option<ItemId>,
    /// The session's title (from its first prompt, secrets hidden), even before it edits files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub last_event_at: Time,
    pub ended_at: Option<Time>,
    pub share: OpenWord<ShareStatus>,
    pub actions: Vec<ActionView>,
    /// The paths an open session really edited, each with when it last did, newest first; empty
    /// for a closed session. A teammate's edit check reads them to warn before an edit; how
    /// recent counts is decided by `rules`, when read. Missing in copies saved before it
    /// existed: read as none.
    #[serde(default)]
    pub touched: Vec<TouchView>,
    /// For a session stopped at a usage limit: when the limit resets, when the tool said
    /// (`rules::stop::reset_at`). Cleared when the session works again. Missing from older
    /// servers and cores: read as not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_resets_at: Option<Time>,
    /// The session's plan in short, when it has one. Missing from older servers and cores:
    /// read as none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanProgress>,
    /// The session's last work (`rules::session_link::moves_mark`), by its machine's clock. The
    /// server sends it only for a session the reader may link: their own, the newest of its
    /// conversation, and not a subagent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worked_at: Option<Time>,
}

/// One end of a link between two sessions. It carries what a line needs, for a session that is
/// on no board any more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkEnd {
    pub session: SessionId,
    pub agent: OpenWord<Agent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Always on the server's answers. From the local core only for a session of another
    /// machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineRef>,
    /// Whose session it is, as `machine`. From the local core only for a teammate's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<PersonRef>,
    /// Always on the server's answers. From the local core only when the two ends are in two
    /// repositories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<RepositoryRef>,
}

/// A link between two sessions (`rules::session_link`): the work of `from` went on in `to`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionLink {
    pub from: LinkEnd,
    pub to: LinkEnd,
    /// The last work of `from` when the person linked it: with the two sessions, the link's key.
    pub stopped_at: Time,
    /// The person linked a stop that `from` had worked past already, from this time on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_at: Option<Time>,
    /// The work is still there (`rules::session_link::is_current`): `from` asks for nothing.
    /// `false`: `from` worked again since, or rondun continued it. The link is history.
    pub current: bool,
    /// Why `from` stopped, while the link is current.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<OpenWord<PauseReason>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_resets_at: Option<Time>,
    /// `rules::actions::session_link_actions`, for this reader.
    #[serde(default)]
    pub actions: Vec<ActionView>,
}

/// A link on the team's board, for a reader who sees both sessions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamLink {
    pub link: SessionLink,
    /// `dismissed` ones are listed only to the person who said so, so that their other machines
    /// learn that a link was taken back. Nobody shows them.
    pub state: OpenWord<LinkState>,
    /// The last work of `to` when the person said it.
    pub to_worked_at: Time,
    pub said_at: Time,
}

/// A session's plan in short: its steps done and all of them (dropped ones aside), and whether
/// the person approved it in its tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanProgress {
    pub done: u32,
    pub total: u32,
    /// `None` when the plan says neither (`rules::project_file::plan_approval`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<OpenWord<rules::project_file::PlanApproval>>,
}

/// A path a session edited (`touches`), with the last time it did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TouchView {
    /// A repository path with `/`, the same form as [`PathView::path`].
    pub path: String,
    pub at: Time,
}

/// Who holds an item now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HolderView {
    pub session: SessionId,
    pub handle: SessionHandle,
    pub agent: OpenWord<Agent>,
    pub person: Option<PersonRef>,
    pub claim: OpenWord<ClaimStatus>,
    pub lease_until: Time,
    /// The paths its claim declared, so a teammate's edit check sees them before the edit.
    /// Missing in copies saved before it existed: read as none.
    #[serde(default)]
    pub paths: Vec<PathView>,
}

/// A work item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ItemView {
    pub id: ItemId,
    pub source: OpenWord<Source>,
    /// The issue number, for GitHub items.
    pub number: Option<i64>,
    pub title: String,
    pub status: OpenWord<ItemStatus>,
    pub holder: Option<HolderView>,
    /// When the newest readable checkpoint was saved: "Ready, with saved work from 14:02".
    pub saved_work_at: Option<Time>,
    /// For writes that send what the person saw (`hold_back`, `reopen`).
    pub version: i64,
    pub share: OpenWord<ShareStatus>,
    pub actions: Vec<ActionView>,
}

/// One claimed path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PathView {
    /// A repository path with `/`; one that ends in `/` is a folder.
    pub path: String,
    pub mode: OpenWord<PathMode>,
}

/// A claim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClaimView {
    pub id: ClaimId,
    pub item: ItemId,
    pub session: SessionId,
    pub status: OpenWord<ClaimStatus>,
    pub lease_until: Time,
    pub paths: Vec<PathView>,
    /// The version of the path list, which `PUT …/paths` sends back.
    pub paths_version: i64,
}

/// A checkpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckpointView {
    pub session: SessionId,
    pub seq: i64,
    pub item: Option<ItemId>,
    pub state: OpenWord<CheckpointState>,
    pub mode: OpenWord<CheckpointMode>,
    pub base_sha: String,
    pub created_at: Time,
    pub stored_at: Option<Time>,
    /// Past this, every reader treats it as gone. Read now (`rules::checkpoint::kept`), so it
    /// moves with the session's events, the item and the repository's settings.
    pub delete_after: Time,
    pub actions: Vec<ActionView>,
}

/// A takeover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeoverView {
    pub id: TakeoverId,
    pub item: ItemId,
    pub from_session: SessionId,
    pub to_session: Option<SessionId>,
    pub reason: OpenWord<TakeoverReason>,
    /// Read now (`rules::takeover::takeover_status`): an offer past `offered_until` is
    /// `expired`, never `offered`.
    pub status: OpenWord<TakeoverStatus>,
    pub offered_until: Time,
    /// The checkpoint it continues from, fixed when accepted.
    pub from_seq: Option<i64>,
}

/// A notice or a question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MessageView {
    pub id: MessageId,
    pub kind: OpenWord<MessageKind>,
    pub word: OpenWord<MessageWord>,
    pub to_item: Option<ItemId>,
    pub to_session: Option<SessionId>,
    pub from_session: Option<SessionId>,
    pub from_person: Option<PersonRef>,
    pub about_item: Option<ItemId>,
    /// Text from others: screens and briefings mark it as such.
    pub body: String,
    pub answer: Option<String>,
    pub answered_at: Option<Time>,
    pub due_at: Option<Time>,
    pub created_at: Time,
    /// When a hook first showed it to a session it was meant for (a receipt): "the hook showed
    /// it", not "the agent understood it". `None` until then.
    #[serde(default)]
    pub shown_at: Option<Time>,
    pub actions: Vec<ActionView>,
}

/// A note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NoteView {
    pub id: NoteId,
    pub body: String,
    pub path: Option<String>,
    pub word: OpenWord<NoteWord>,
    pub suggested_by: Option<SessionId>,
    /// The person of the session that suggested it.
    pub suggested_person: Option<PersonRef>,
    pub suggested_at: Time,
    /// Who accepted, declined or retired it, and when: a 409 shows "Ana accepted this at 14:41".
    pub decided_by: Option<PersonRef>,
    pub decided_at: Option<Time>,
    pub version: i64,
    pub review_after: Option<Time>,
    pub actions: Vec<ActionView>,
}

/// A handoff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HandoffView {
    pub id: HandoffId,
    pub item: ItemId,
    pub session: SessionId,
    pub state: OpenWord<HandoffState>,
    pub goal: String,
    pub done: String,
    pub failed: String,
    pub next: String,
    pub created_at: Time,
}

/// The default of `checkpoint_keep_ms`: 30 days.
pub fn keep_default() -> i64 {
    rules::checkpoint::KEEP_AFTER_LAST_EVENT.0
}

/// A repository's settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingsView {
    pub repository: RepositoryRef,
    pub overlap: OpenWord<Overlap>,
    pub checkpoints: OpenWord<CheckpointSetting>,
    pub lease_ms: i64,
    pub idle_lease_ms: i64,
    /// How long checkpoints are kept after their session's last event
    /// (`rules::repository::Settings::keep`). Missing from older servers: 30 days.
    #[serde(default = "keep_default")]
    pub checkpoint_keep_ms: i64,
    pub version: i64,
    /// Who saved the current version, and when: a 409 shows "Bob changed this at 14:20".
    /// `None` until someone saves.
    pub changed_by: Option<PersonRef>,
    pub changed_at: Option<Time>,
    /// The people who may change them: "Ana and Bob can change this".
    pub admins: Vec<PersonRef>,
    pub actions: Vec<ActionView>,
}

/// One read of a checkpoint's files: who, when, and whether it included the conversation. Its
/// own person sees "Bob read this at 14:06".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckpointReadView {
    pub person: Option<PersonRef>,
    pub mode: OpenWord<CheckpointMode>,
    pub at: Time,
}

/// A team member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemberView {
    /// Verified address in the team directory. Absent for older servers and accounts without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_display: Option<String>,
    pub person: PersonRef,
    pub role: OpenWord<Role>,
    pub actions: Vec<ActionView>,
}

/// A machine of a person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MachineView {
    pub id: MachineId,
    pub name: String,
    pub person: PersonRef,
    pub state: OpenWord<MachineState>,
    pub actions: Vec<ActionView>,
}

/// An invitation. A link invitation's `secret` is sent once, in the answer that creates it; an
/// invitation by email never sends it (only the email carries the link).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvitationView {
    pub id: InvitationId,
    pub role: OpenWord<Role>,
    pub status: OpenWord<InvitationStatus>,
    /// When it runs out: `rules::people::INVITATION_LIFETIME` (48 hours) after it was made or
    /// last sent again (`rules::people::invitation_expires_at`; "Send again" restarts the 48
    /// hours); an invitation stored with the old 7 days keeps its own until it is sent again.
    /// Screens show `rules::people::invitation_runs_out_line` from it and their own now ("Runs
    /// out in 5 hours", the templates `runs_out_*`), and drop a listed invitation once it is
    /// not after now (`rules::people::invitation_listed`).
    pub expires_at: Time,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// For an invitation by email: its address as the inviter typed it. `None` for a link
    /// invitation, and from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_display: Option<String>,
    /// When its last email was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<Time>,
    /// Emails sent: 1 to `rules::people::INVITATION_SENDS_MAX`; 0 for a link invitation.
    #[serde(default)]
    pub sent_count: i32,
    /// When "Send again" works (`rules::people::invitation_resend_after`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resend_after: Option<Time>,
    /// How its last email went: `pending` (sending), `sent`, `failed` (couldn't send).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<OpenWord<MailState>>,
    /// Who made it, or sent it again last. `None` from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invited_by: Option<PersonRef>,
    /// When its link was first opened while it was open (`rules::people::records_opening`);
    /// screens say "Opened 3 min ago" or "Not opened yet"
    /// (`rules::people::invitation_opened_line`). Kept after it is accepted, revoked or sent
    /// again. `None` until then, and from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_at: Option<Time>,
    /// Who accepted it, for an accepted invitation whose account still exists. Screens say
    /// "Ana accepted this invitation already." (`rules::people::invitation_outcome`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_by: Option<PersonRef>,
    /// `resend_invitation` (only for one by email) and `revoke_invitation`
    /// (`rules::actions::invitation_actions`).
    pub actions: Vec<ActionView>,
}

/// A team the reader belongs to, with the reader's role and the team's repositories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamView {
    pub id: TeamId,
    pub name: String,
    pub role: OpenWord<Role>,
    /// True for the private workspace created automatically on a person's first sign-in.
    #[serde(default)]
    pub is_personal: bool,
    pub repositories: Vec<RepositoryRef>,
    /// The team's cloud: the best of its owners' (`rules::people::team_cloud`). Clients use it
    /// to say why nothing is sent, and to turn off a move to a team that may not use the cloud.
    /// `None` from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<CloudView>,
}

/// A cloud key: one repository and one provider's cloud. `secret` is sent once, in the answer
/// that creates it; only its hash is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudKeyView {
    pub id: CloudKeyId,
    pub repository: RepositoryId,
    pub cloud: OpenWord<Agent>,
    pub created_by: PersonRef,
    pub status: OpenWord<CloudKeyStatus>,
    /// The sandbox can read it (the environment-variable fallback): 7 days instead of 90.
    pub visible_in_sandbox: bool,
    pub created_at: Time,
    pub expires_at: Time,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    pub actions: Vec<ActionView>,
}

/// The counts of the notes screen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NoteCounts {
    /// Suggested notes waiting for a person.
    pub suggested: u32,
    /// Accepted notes: each goes into every briefing.
    pub accepted: u32,
}

/// A coding tool on this machine and whether it is connected (local core only).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolView {
    pub tool: OpenWord<Agent>,
    pub connection: OpenWord<ConnectionWord>,
    /// Whether the tool's program was found on this machine.
    pub found: bool,
    /// The settings file our entry goes in.
    pub file: String,
}

/// A live claim whose exclusive paths a pull request changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GateHeldView {
    pub claim: ClaimId,
    pub item: ItemId,
    /// `#42`, or the item's title when it isn't an issue.
    pub item_name: String,
    /// The claim's exclusive paths that the pull request changes.
    pub paths: Vec<String>,
    /// The person of the session that holds it; `None` for an unattended session.
    pub holder: Option<PersonRef>,
}

/// A pull request's merge gate check at its head commit (plan 01, 7). The verdict is the one
/// GitHub shows; `held` and `actions` are read now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GateCheckView {
    pub repository: RepositoryId,
    /// The pull request's number on GitHub.
    pub number: i64,
    pub head_sha: String,
    /// `None` until the first check is written to GitHub.
    pub verdict: Option<OpenWord<GateVerdict>>,
    /// The session the head commit names in its `Rondun-Session` trailer, when it is one of
    /// this repository's, and that session's stored state.
    pub session: Option<SessionId>,
    pub session_state: Option<OpenWord<SessionState>>,
    pub held: Vec<GateHeldView>,
    /// Who let it merge at this commit, and when; `None` when nobody did or it lapsed (a new
    /// commit, or another claim).
    pub overridden_by: Option<PersonRef>,
    pub overridden_at: Option<Time>,
    /// When the verdict was last written to GitHub.
    pub checked_at: Option<Time>,
    pub actions: Vec<ActionView>,
}

/// A GitHub App installation on an account, as a team admin sees it when tying it to a team.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstallationView {
    /// GitHub's installation id.
    pub id: i64,
    /// The account's login on GitHub.
    pub account: String,
    pub state: OpenWord<InstallationState>,
    /// The team it is tied to, if any.
    pub team: Option<TeamId>,
    /// The repositories it may read (`owner/name`).
    pub repositories: Vec<String>,
    pub actions: Vec<ActionView>,
}

/// What GitHub enforces for the merge gate on a repository, as the App can read it. `doctor`
/// shows it, then asks GitHub with the person's own login whether their account is an admin and
/// who may bypass each ruleset (only people who can edit a ruleset see that).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GateSetupView {
    pub setup: OpenWord<GateSetup>,
    /// `owner/name` on GitHub, when the App may read it.
    pub github_repository: Option<String>,
    pub default_branch: Option<String>,
    /// The check's name a rule must require: `rules::github::CHECK_NAME`.
    pub check_name: String,
    /// The App's id, to choose as the check's source; `None` when the server has no App.
    pub app_id: Option<String>,
    /// The rulesets whose active rules require the check on the default branch.
    pub rulesets: Vec<i64>,
    pub overlap: OpenWord<Overlap>,
}

/// The server's version and the oldest client it accepts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VersionView {
    pub server_version: Version,
    pub minimum_client_version: Version,
}

/// The counts a screen shows. Clients never count a list they have only part of (plan 02,
/// 2.2 rule 3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Counts {
    /// Things that wait for this person: stopped sessions, open questions to them, notes to
    /// decide.
    pub needs_you: u32,
    pub ready: u32,
    pub in_progress: u32,
    pub open_questions: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StopView {
    pub id: StopId,
    pub session: SessionId,
    pub repository: RepositoryId,
    pub agent: OpenWord<Agent>,
    pub kind: OpenWord<rules::stop::StopKind>,
    pub state: OpenWord<rules::stop::StopState>,
    pub stopped_at: Time,
    pub notified_at: Option<Time>,
    pub ended_at: Option<Time>,
    pub takeover: Option<TakeoverId>,
}

/// A missing time means no test has run for this tool yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FenceView {
    pub support: OpenWord<rules::fence::FenceSupport>,
    pub refusal: Option<OpenWord<rules::fence::FenceRefusal>>,
    pub checked_at: Option<Time>,
}

/// Fixed keys keep paths, prompts and arbitrary tool names out of weekly reports.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StopCounts {
    pub limit: u32,
    pub billing: u32,
    pub error: u32,
    pub lease: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContinueCounts {
    pub claude_code: u32,
    pub codex: u32,
    pub antigravity: u32,
    pub grok: u32,
    /// Missing from the counts of a rondun older than this field: read as none.
    #[serde(default)]
    pub opencode: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LedgerWeek {
    pub week: String,
    pub stops_by_kind: StopCounts,
    pub median_minutes_to_work: Option<u32>,
    pub continues_by_tool: ContinueCounts,
    pub kept_uncommitted: u32,
    pub warnings: u32,
    pub loops_paused: u32,
    /// Links between sessions the person made that week and didn't take back
    /// (`rules::session_link`). Left out when none, so a server older than this field still takes
    /// the week. Missing: none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub links: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoopView {
    pub session: SessionId,
    pub state: OpenWord<rules::ledger::LoopState>,
    pub signal: Option<OpenWord<rules::ledger::LoopSignal>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReportRow {
    pub repository: RepositoryId,
    pub member: Option<UserId>,
    pub counts: LedgerWeek,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts from a rondun that doesn't know OpenCode's field still read, as none for it.
    #[test]
    fn continue_counts_without_opencode_read_as_none() {
        let old = r#"{"claude_code":1,"codex":2,"antigravity":0,"grok":3}"#;
        let c: ContinueCounts = serde_json::from_str(old).unwrap();
        assert_eq!((c.codex, c.opencode), (2, 0));
        assert!(serde_json::from_str::<ContinueCounts>(r#"{"claude_code":1,"other":1}"#).is_err());
    }
}
