//! The JSON of every request and its answer (plan 01, 4.1). Top-level answers carry
//! `server_time`, the answering side's clock (plan 02, 2.2 rule 4).
//!
//! Ids are made by the machine, so a retry sends the same id and gets the same answer; no
//! idempotency table is needed.

use crate::common::*;
use crate::error::ErrorDetail;
use crate::views::*;
use crate::word::{OpenWord, Word};
use rules::checkpoint::CheckpointMode;
use rules::claim::PathMode;
use rules::item::Intake;
use rules::message::MessageKind;
use rules::people::{InvitedRole, Role};
use rules::repository::{CheckpointSetting, Overlap};
use rules::session::{Agent, HookEvent, PauseReason};
use rules::takeover::TakeoverReason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// ---- Joining a team (plan 01, 2 "Joining a team without duplicates") ----

/// `POST /join`: the records the person chose, each with the id the machine made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinRequest {
    pub machine: MachineId,
    pub repository: RepositoryId,
    /// `github:<number>` or the cleaned remote address.
    pub root_key: String,
    pub name: String,
    pub items: Vec<JoinItem>,
}

/// One item the person ticked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinItem {
    pub local_id: ItemId,
    /// An issue matches by its number. Work without a ticket is never matched by guessing.
    pub number: Option<i64>,
    pub title: String,
}

/// The shared ids. A repeated upload gets the same answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinAnswer {
    pub server_time: Time,
    pub repository: RepositoryId,
    pub items: Vec<JoinMapping>,
}

/// A local id and the shared id it maps to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinMapping {
    pub local_id: ItemId,
    pub id: ItemId,
}

// ---- The outbox ----

/// The most changes in one batch.
pub const BATCH_MAX: usize = 200;

/// `POST /batch`: up to 200 outbox changes, in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BatchRequest {
    pub machine: MachineId,
    pub changes: Vec<Change>,
}

/// One outbox change: its id, the machine's number (newer events win), and what changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    pub id: ChangeId,
    /// The machine's number. The server applies a session event only when it is higher than
    /// the last one it applied to that session.
    pub seq: i64,
    pub at: Time,
    #[serde(flatten)]
    pub body: ChangeBody,
}

/// What changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChangeBody {
    /// A hook event of a session; a `start` creates the session.
    SessionEvent {
        session: SessionId,
        agent: Word<Agent>,
        external_id: String,
        generation: i32,
        attended: bool,
        event: Word<HookEvent>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<Word<PauseReason>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// On a `turn_failed` for a usage limit: when the limit resets, when the tool said.
        /// Only the time is sent, never the tool's words. Older servers ignore it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit_resets_at: Option<Time>,
    },
    /// Paths the session really edited (`touches`), never confused with what it claimed.
    Touched {
        session: SessionId,
        paths: Vec<String>,
    },
    /// Work started without a ticket.
    ItemCreated { item: ItemId, title: String },
    /// A held claim's lease, renewed on a hook event.
    ClaimRenewed { claim: ClaimId, session: SessionId },
}

/// One answer per change, in the same order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BatchAnswer {
    pub server_time: Time,
    pub results: Vec<ChangeResult>,
}

/// A change's answer: its HTTP-like status and, when refused, why. A refused row stays in the
/// outbox as `refused` with this answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ChangeResult {
    pub id: ChangeId,
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorDetail>,
}

// ---- Reads ----

/// `GET /board`: items, claims, questions, notes and the counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Board {
    pub server_time: Time,
    pub repository: RepositoryRef,
    pub items: Vec<ItemView>,
    pub sessions: Vec<SessionView>,
    pub questions: Vec<MessageView>,
    pub notes: Vec<NoteView>,
    pub counts: Counts,
    /// For a team repository answered from the core's copy: when the copy was last updated.
    /// `None` when the answer is fresh from its home.
    pub as_of: Option<Time>,
}

/// `GET /briefing?session=…`: what a session is told at its start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Briefing {
    pub server_time: Time,
    pub session: SessionView,
    pub item: Option<ItemView>,
    pub takeover: Option<TakeoverView>,
    pub handoff: Option<HandoffView>,
    pub messages: Vec<MessageView>,
    /// The messages of `messages` this session gets for the first time: the hook shows these
    /// as new ("new messages" at a prompt). Each one now has a receipt for this session.
    #[serde(default)]
    pub new_messages: Vec<MessageId>,
    pub notes: Vec<NoteView>,
    /// The text the hook gives the agent, newest first, marked where it comes from others.
    /// At most [`BRIEFING_MAX_CHARS`] characters.
    pub text: String,
}

/// Claude Code's limit on a hook's added context.
pub const BRIEFING_MAX_CHARS: usize = 10_000;

// ---- Claims ----

/// `PUT /claims/{claim}`: take an item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClaimRequest {
    pub item: ItemId,
    pub session: SessionId,
}

/// The claim, created (201) or already yours (200).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClaimAnswer {
    pub server_time: Time,
    pub claim: ClaimView,
    pub item: ItemView,
}

/// `POST /claims/{claim}:release`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReleaseRequest {
    pub session: SessionId,
}

/// `PUT /claims/{claim}/paths`: the whole list, and the version it saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PathsRequest {
    pub session: SessionId,
    pub paths: Vec<PathRequest>,
    pub seen_version: i64,
}

/// One path to declare.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PathRequest {
    pub path: String,
    pub mode: Word<PathMode>,
}

// ---- Items ----

/// `POST /items/{item}:hold_back` and `:reopen`: a person, with the version they saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct IntakeRequest {
    pub intake: Word<Intake>,
    pub seen_version: i64,
}

// ---- Checkpoints ----

/// `PUT /sessions/{session}/checkpoints/{seq}`: begin. The same manifest gets the same answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckpointBegin {
    pub item: Option<ItemId>,
    /// SHA-256 of the manifest, as 64 hexadecimal digits.
    pub manifest_sha256: String,
    pub mode: Word<CheckpointMode>,
    pub base_sha: String,
    /// At most 65,536 bytes as text.
    pub facts: serde_json::Value,
    pub files: Vec<CheckpointFile>,
}

/// One file of a checkpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckpointFile {
    pub name: String,
    pub size: i64,
    pub sha256: String,
}

/// Upload links and the data key, sealed for this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckpointBeginAnswer {
    pub server_time: Time,
    pub checkpoint: CheckpointView,
    pub uploads: Vec<FileLink>,
    /// The data key, base64.
    pub data_key: String,
}

/// A link to upload or download one file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileLink {
    pub name: String,
    pub url: String,
    pub expires_at: Time,
}

/// `POST /sessions/{session}/checkpoints/{seq}:commit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckpointCommit {
    pub manifest_sha256: String,
}

/// `GET /items/{item}/checkpoint`: the newest readable checkpoint, with download links.
/// Every read is audited.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ItemCheckpointAnswer {
    pub server_time: Time,
    pub checkpoint: Option<CheckpointView>,
    pub facts: Option<serde_json::Value>,
    pub downloads: Vec<FileLink>,
    pub data_key: Option<String>,
}

/// `GET /sessions/{session}/checkpoints`, in the browser: the session's checkpoints that can
/// still be read, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckpointsAnswer {
    pub server_time: Time,
    pub checkpoints: Vec<CheckpointView>,
}

/// `GET /sessions/{session}/checkpoints/{seq}`, in the browser: one checkpoint's facts, its
/// download links and key. Any member reads the code; the conversation only its own person and
/// whoever continues the work (`conversation` says which, and why not). Every read is audited,
/// and its own person sees the reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckpointReadAnswer {
    pub server_time: Time,
    pub checkpoint: CheckpointView,
    pub facts: serde_json::Value,
    pub downloads: Vec<FileLink>,
    /// The data key, base64.
    pub data_key: String,
    pub conversation: crate::word::OpenWord<rules::checkpoint::ConversationAccess>,
    /// Who read it, newest first: only for its own person, else empty.
    pub reads: Vec<CheckpointReadView>,
}

// ---- Takeovers ----

/// `PUT /takeovers/{takeover}`: offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeoverOffer {
    pub item: ItemId,
    pub reason: Word<TakeoverReason>,
}

/// `POST /takeovers/{takeover}:accept`: the new session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeoverAccept {
    pub session: SessionId,
    /// The new claim's id, made by the accepting machine.
    pub claim: ClaimId,
}

/// The accepted takeover, the new claim and the checkpoint to continue from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeoverAcceptAnswer {
    pub server_time: Time,
    pub takeover: TakeoverView,
    pub claim: ClaimView,
    pub checkpoint: Option<CheckpointView>,
}

/// `POST /takeovers/{takeover}:confirm`: what the new agent restates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeoverConfirm {
    pub session: SessionId,
    pub goal: String,
    pub done: String,
    pub failed: String,
    pub next: String,
    /// The result of running the tests now, compared with the checkpoint's.
    pub test_result: String,
    /// Which steps of the stopped agent's plan are left, in the new agent's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

// ---- Messages, notes, handoffs ----

/// `PUT /messages/{message}`: a notice or a question. At most one of `to_item` and
/// `to_session`; neither means everyone in the repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MessagePut {
    pub kind: Word<MessageKind>,
    pub to_item: Option<ItemId>,
    pub to_session: Option<SessionId>,
    pub from_session: Option<SessionId>,
    pub about_item: Option<ItemId>,
    pub body: String,
    /// Required for a question, absent for a notice.
    pub due_at: Option<Time>,
}

/// `POST /messages/{message}:answer`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AnswerRequest {
    pub session: Option<SessionId>,
    pub answer: String,
}

/// `PUT /notes/{note}`: a session suggests a note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotePut {
    pub session: SessionId,
    pub body: String,
    pub path: Option<String>,
}

/// `POST /notes/{note}:accept` and `:reject`, in the browser, with the version seen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NoteDecision {
    pub seen_version: i64,
    /// "Edit, then accept" (plan 02, 3.3): the text as the person edited it, 1 to 2048 bytes
    /// (`rules::note::check_body`). Only with `:accept`. A repeat with the same text answers
    /// the same; another text on a note already accepted is 409.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

/// `PUT /handoffs/{handoff}`: written by the holder; supersedes the item's current one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HandoffPut {
    pub item: ItemId,
    pub session: SessionId,
    pub goal: String,
    pub done: String,
    pub failed: String,
    pub next: String,
}

// ---- Settings, people and machines ----

/// `PUT /settings`: an admin in the browser, with the version seen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SettingsSave {
    pub overlap: Word<Overlap>,
    pub checkpoints: Word<CheckpointSetting>,
    pub lease_ms: i64,
    pub idle_lease_ms: i64,
    /// How long checkpoints are kept after their session's last event, 1 to 30 days. Left out:
    /// 30 days.
    #[serde(default = "keep_default")]
    pub checkpoint_keep_ms: i64,
    pub seen_version: i64,
}

/// `POST /v0/sign-ins`: a machine asks to be connected and shows the code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SignInStart {
    pub machine: MachineId,
    pub machine_name: String,
}

/// The code to show, and where the person approves it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SignInAnswer {
    pub server_time: Time,
    pub code: String,
    pub approve_url: String,
    pub expires_at: Time,
}

/// `GET /v0/sign-ins/{code}`: the waiting machine asks how it stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SignInStatusAnswer {
    pub server_time: Time,
    pub status: crate::word::OpenWord<rules::people::SignInStatus>,
}

/// `POST /v0/sign-ins/{code}:use`: the machine takes its token, once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SignInUse {
    pub machine: MachineId,
}

/// The machine token. Only the core keeps it, in the system's secret store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MachineToken {
    pub server_time: Time,
    pub token: String,
    pub token_until: Time,
    pub person: PersonRef,
}

/// `POST /v0/teams/{team}/invitations`, in the browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvitationCreate {
    pub id: InvitationId,
    pub role: Word<InvitedRole>,
}

/// `POST /v0/invitations/{invitation}:accept`, in the browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvitationAccept {
    pub secret: String,
}

/// `PUT /v0/teams/{team}/members/{user}`: change a role.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemberChange {
    pub role: Word<Role>,
}

/// `GET /v0/teams/{team}/members`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MembersAnswer {
    pub server_time: Time,
    pub members: Vec<MemberView>,
    pub machines: Vec<MachineView>,
    pub invitations: Vec<InvitationView>,
    /// The team's own actions for this reader: `invite`.
    pub actions: Vec<ActionView>,
}

/// `PUT /v0/teams/{team}`, in the browser: make a team, with its id made by the browser. The
/// person becomes its owner. The same id and name again answer the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamCreate {
    pub name: String,
}

/// `POST …/cloud-keys`, in the browser: a key for one repository and one cloud.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudKeyCreate {
    pub id: CloudKeyId,
    pub cloud: Word<Agent>,
    /// Only for clouds without proxy secrets: the key then lives 7 days.
    pub visible_in_sandbox: bool,
}

/// `GET …/cloud-keys`: the repository's cloud keys, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudKeysAnswer {
    pub server_time: Time,
    pub keys: Vec<CloudKeyView>,
    /// The reader's own actions here: `create_cloud_key` is not one; any member in the browser
    /// may make a key.
    pub actions: Vec<ActionView>,
}

/// `GET /v0/me`: who is signed in and their teams, for the web app's cookie or a machine token
/// (`join` by team name reads it). 401 when signed out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MeAnswer {
    pub server_time: Time,
    pub person: PersonRef,
    pub teams: Vec<TeamView>,
}

/// `202 Accepted` from the local core: a write in a team repository was recorded in the outbox
/// and waits to be sent. The final answer is the outbox row's, once the core sent it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WaitingAnswer {
    /// Always `waiting` here.
    pub share: OpenWord<rules::repository::ShareStatus>,
    /// The outbox row's number.
    pub outbox: i64,
}

/// `GET /notes`: suggested notes first, then accepted ones, with the counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NotesAnswer {
    pub server_time: Time,
    pub repository: RepositoryRef,
    pub notes: Vec<NoteView>,
    pub counts: NoteCounts,
    /// Set when the accepted notes make every briefing long (`rules::note::briefing_warning`).
    pub warning: Option<String>,
}

/// `GET /v0/local/tools` (local core only): every tool on this machine and its connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolsAnswer {
    pub server_time: Time,
    pub tools: Vec<ToolView>,
}

/// `GET …/pulls`: the merge gate's checks of the repository's open pull requests, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GateChecksAnswer {
    pub server_time: Time,
    pub checks: Vec<GateCheckView>,
}

/// `POST …/pulls/{pull}/override`: a person lets a pull request merge, with the head commit and
/// the claims they saw. When either changed, the answer is 409 with the check as it is now;
/// the override lapses by itself when a new commit or another claim comes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GateOverride {
    pub head_sha: String,
    pub claims: Vec<ClaimId>,
}

/// `GET /v0/teams/{team}/github/installations`: the installations the person installed on
/// GitHub, and those tied to this team.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstallationsAnswer {
    pub server_time: Time,
    pub installations: Vec<InstallationView>,
    /// Where to install the App on GitHub; `None` when the server has no App.
    pub install_url: Option<String>,
}

/// An answer that is one view with the answering side's time. Its schema is named after the
/// view: `One<SessionView>` is `SessionViewAnswer`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "{T}Answer")]
pub struct One<T> {
    pub server_time: Time,
    #[serde(flatten)]
    pub view: T,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WeekCountsPut {
    pub machine: MachineId,
    pub sent_at: Time,
    pub counts: LedgerWeek,
    /// Counts at each duration in whole minutes, to merge medians across machines.
    pub minutes: Vec<MinuteCount>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MinuteCount {
    pub minutes: u32,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamReport {
    pub server_time: Time,
    pub rows: Vec<ReportRow>,
}
