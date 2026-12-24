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
use rules::session_link::LinkState;
use rules::takeover::TakeoverReason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// ---- Joining a team (plan 01, 2 "Joining a team without duplicates") ----

/// `POST /join`: the records the person chose, each with the id the machine made.
///
/// What it carries besides the open items is `rules::moves::join_carries` of the place and
/// `history`: into the person's own workspace, everything (done items and past sessions); into
/// a team, the past only with `all`. The server refuses `bad_input` a join that carries what
/// that rule excludes, and `cloud_ended` when the team may not use the cloud.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinRequest {
    pub machine: MachineId,
    pub repository: RepositoryId,
    /// `github:<number>` or the cleaned remote address.
    pub root_key: String,
    pub name: String,
    pub items: Vec<JoinItem>,
    /// What teammates see of the past. Left out (older clients): `from_now`, and older clients
    /// send no done item and no session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Word<rules::moves::MoveHistory>>,
    /// The heads of past sessions: closed ones, the newest first, at most
    /// `rules::moves::JOIN_MAX_SESSIONS`, each one `rules::moves::join_takes_session`. Their
    /// newest checkpoint may upload afterwards (`rules::checkpoint::BeginSession::Closed` with
    /// `carried`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<JoinSession>,
}

/// One item the person ticked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinItem {
    pub local_id: ItemId,
    /// An issue matches by its number. Work without a ticket is never matched by guessing.
    pub number: Option<i64>,
    pub title: String,
    /// The item is done (closed or gone) on this machine. The server makes a new item of work
    /// without a ticket as `closed`; an issue keeps what its tracker says. Older clients leave
    /// it out: open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done: bool,
}

/// The head of a past session, as a join carries it: enough for the server to know the session
/// (its row in `sessions`, closed) so its newest checkpoint can upload, and so it shows in the
/// history. Never its prompts or its conversation.
///
/// The server makes the session's row with this id (the machine's, as the batch uses it), the
/// joining machine and the caller as its person, and marks the row as carried by a join. A
/// session this machine's join carried already into this repository counts as taken again, so
/// a retry gets the same answer. Any other session it knows already with this id, or one
/// `join_takes_session` refuses by the server's clock, is not taken and is listed in
/// `JoinAnswer::skipped`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinSession {
    pub id: SessionId,
    pub agent: Word<Agent>,
    /// The tool's own id of the conversation.
    pub external_id: String,
    pub generation: i32,
    pub attended: bool,
    /// A closed state: `ended`, `taken_over` or `revoked`. An open one is refused `bad_input`.
    pub state: Word<rules::session::SessionState>,
    pub started_at: Time,
    pub last_event_at: Time,
    /// The machine's number of its last event: later events with a lower number are ignored.
    pub last_event_seq: i64,
    pub ended_at: Time,
    /// The title it showed (the first prompt's, cut by `rules::item::check_title`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The project file its plan was saved to, as a path in the repository's project. The
    /// server ties it to the session (`session_plans`) when the file is there; otherwise it is
    /// ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_path: Option<String>,
}

/// The shared ids. A repeated upload gets the same answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JoinAnswer {
    pub server_time: Time,
    pub repository: RepositoryId,
    pub items: Vec<JoinMapping>,
    /// The sessions of the request the server did not take (see [`JoinSession`]); their
    /// checkpoints are not sent. Older servers leave it out and take none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SessionId>,
}

// ---- Moving repositories from the person's own workspace to a team ----

/// `PUT /v0/teams/{team}/moves/{move}`: move repositories, with their projects, from the
/// person's own workspace (the path's `{team}`) to a team they are in. `{move}` is the
/// caller's id: the same id again gets the same answer, even after the move (the server keeps
/// the move's row and answers from it before any check); the same id with another body is
/// `id_reused`.
///
/// The server checks `rules::moves::move_check` under the locks of both teams, in one
/// transaction: it moves each repository (`UPDATE repositories SET team_id = <to> WHERE id = ?
/// AND team_id = <from>`), each project of them with its files, stamps what was closed when
/// `history` is `from_now` (`rules::moves::stamped_at_move`), and appends to both feeds. Every
/// repository of every project of the move must be listed. Nothing moves unless all do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MoveRequest {
    pub to_team: TeamId,
    /// The repositories, by their ids in the workspace.
    pub repositories: Vec<RepositoryId>,
    pub history: Word<rules::moves::MoveHistory>,
    /// New names for projects whose name the target has already (else `name_taken`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_names: Vec<ProjectName>,
}

/// A project of a move and the name it takes in the target team.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectName {
    pub project: ProjectId,
    pub name: String,
}

/// The repositories and projects in their new team. Their ids do not change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MoveAnswer {
    pub server_time: Time,
    /// The team they are in now.
    pub team: TeamId,
    /// Each moved repository, with `team` set to the new team.
    pub repositories: Vec<RepositoryRef>,
    /// The projects that moved with them, with the names they have now.
    pub projects: Vec<crate::project::ProjectRef>,
}

// ---- Which of the person's teams have a repository ----

/// `POST /v0/me/team-copies`: which teams of the caller already have repositories with these
/// addresses. A read, sent as a POST because addresses are text that a query string would have
/// to escape, and a machine asks for all its new repositories at once. At most 100 keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamCopiesRequest {
    /// Root keys, as a join sends them.
    pub root_keys: Vec<String>,
}

/// Every team of the caller (never a personal workspace, the caller's own or another's) that
/// has a repository with one of the keys, by team name, then key. Nothing for a key no team
/// has. Only teams the caller is a member of now are looked at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TeamCopiesAnswer {
    pub server_time: Time,
    pub copies: Vec<TeamCopy>,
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
        /// A subagent's session, which the person can't link. Older servers ignore it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        child: bool,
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
    /// Recent notices (`rules::message::NEWS_FOR`), newest first: to everyone, and to the reader
    /// (a person's sessions and the items they hold; an agent's own session and item). Text from
    /// others. Reading them here doesn't count as being shown them.
    #[serde(default)]
    pub notices: Vec<MessageView>,
    pub notes: Vec<NoteView>,
    pub counts: Counts,
    /// The links between sessions with an end in this repository, newest first
    /// (`rules::session_link::LISTED_FOR`). `None` from a server that doesn't take links yet:
    /// send it none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<TeamLink>>,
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
    /// The messages of `messages` this session hasn't been shown yet. Reading the briefing
    /// doesn't make them shown: only a hook's report does (`crate::delivery`).
    #[serde(default)]
    pub new_messages: Vec<MessageId>,
    pub notes: Vec<NoteView>,
    /// The text the hook gives the agent, newest first, marked where it comes from others.
    /// At most [`BRIEFING_MAX_CHARS`] characters.
    pub text: String,
}

/// Claude Code's limit on a hook's added context.
pub const BRIEFING_MAX_CHARS: usize = 10_000;

// ---- Links between sessions ----

/// `PUT /sessions/{session}/links/{to}`: what the person said about where the work of `session`
/// went on (`rules::session_link`). `{repository}` is that session's. Only the person of both
/// sessions says it. It is history only: no process, claim or takeover changes. What was said
/// last wins (`rules::session_link::said_wins`), so a retry, or one that arrives late, answers
/// `200` with the state that stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionLinkPut {
    /// The last work of `session` when it stopped, by its machine's clock: with the two
    /// sessions, the link's key.
    pub stopped_at: Time,
    /// The last work of `to` when the person said it, or when `session` worked again, for an
    /// earlier stop.
    pub to_worked_at: Time,
    /// When `session` worked again, for an earlier stop, or when it had before this was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_at: Option<Time>,
    pub state: Word<LinkState>,
    /// The plan that went along, when the server knows the file. No answer shows it: only the
    /// history of that plan reads it, for a reader who may see the plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<ProjectFileId>,
    /// When the person said it, on a machine that sends it later. Left out: now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said_at: Option<Time>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionLinkAnswer {
    pub server_time: Time,
    /// The state that stands.
    pub state: OpenWord<LinkState>,
}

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

/// The code to show, and where the person approves it. rondun makes the code
/// (`rules::email::approve_code_from_random`, shown `ABCD-EFGH`) and `approve_url` is the web
/// app's approval page with it (`rules::people::device_url`); a server before that sent
/// GitHub's device code and page in the same fields.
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

/// `POST /v0/teams/{team}/invitations`, in the browser or the desktop app. With `email`, the
/// server sends the invitation to that address and only that address accepts it
/// (`invite_by_email`); without, it is a link that anyone who holds it accepts (`invite`).
///
/// An address in the team already, or with an open invitation, is refused `wrong_state`
/// (`rules::people::may_invite_address`; the second with `Current::Invitation`); an address
/// `rules::email::fold` refuses is `bad_input`; email off is `email_off`; the team's 50 a day
/// are `rate_limited`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InvitationCreate {
    pub id: InvitationId,
    pub role: Word<InvitedRole>,
    /// The address to invite, as typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

/// `POST /v0/invitations/{invitation}/accept`, in the browser. Accepting an invitation that is
/// no longer open is 409 `wrong_state` or `expired`, with the invitation as it is now
/// (`Current::Invitation`) and a message that says what happened to it
/// (`rules::people::invitation_refusal` for an invitee).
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
    /// The team's open invitations that have not run out, read at `server_time`
    /// (`rules::people::invitation_listed`, `WHERE rules::sql::invitation_listed()`).
    /// Accepted, revoked and ran-out invitations stay on the server but are listed to nobody;
    /// a client drops a row as soon as its `expires_at` is not after the client's own now, and
    /// a row missing from the next read was settled. A 409 on one still carries it as it is
    /// now (`Current::Invitation`), so the client can say what happened to it.
    pub invitations: Vec<InvitationView>,
    /// The team's own actions for this reader: `invite` (a link) and `invite_by_email`
    /// (`rules::actions::team_actions`).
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
    /// The person's own cloud (`rules::people::cloud`). `None` from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<CloudView>,
}

/// `202 Accepted` from the local core: a write in a team repository was recorded in the outbox
/// and waits to be sent. The final answer is the outbox row's, once the core sent it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WaitingAnswer {
    /// Always `waiting` here.
    pub share: OpenWord<rules::repository::ShareStatus>,
    /// The outbox row's number.
    pub outbox: i64,
    /// What else the writer must know: that the session a message names is over, and which one gets
    /// it instead, if another goes on with its work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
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

#[cfg(test)]
mod compat_tests {
    //! The shapes this version adds to, read both ways: what an older peer sends is read here,
    //! and what this version sends is read by an older peer (whose structs ignore fields they
    //! don't know; the copies below are the older shapes).
    use super::*;
    use crate::local::{LocalRepository, MachineSettings, MachineSettingsChange};
    use serde_json::json;

    #[test]
    fn older_shapes_are_read_with_their_new_fields_empty() {
        let join: JoinRequest = serde_json::from_value(json!({
            "machine": "m", "repository": "r", "root_key": "github:1", "name": "shop",
            "items": [{"local_id": "i", "number": null, "title": "Fix it"}]
        }))
        .unwrap();
        assert_eq!(join.history, None);
        assert!(join.sessions.is_empty());
        assert!(!join.items[0].done);
        let answer: JoinAnswer =
            serde_json::from_value(json!({"server_time": 1, "repository": "r", "items": []}))
                .unwrap();
        assert!(answer.skipped.is_empty());
        let repo: RepositoryRef =
            serde_json::from_value(json!({"id": "r", "name": "shop", "home": "team"})).unwrap();
        assert_eq!(repo.team, None);
        let me: MeAnswer = serde_json::from_value(json!({
            "server_time": 1, "person": {"id": "u", "name": "Ana"},
            "teams": [{"id": "t", "name": "Acme", "role": "owner", "repositories": []}]
        }))
        .unwrap();
        assert_eq!(me.cloud, None);
        assert_eq!(me.teams[0].cloud, None);
        let error: crate::ErrorBody =
            serde_json::from_value(json!({"error": {"code": "wrong_state", "message": "No."}}))
                .unwrap();
        assert_eq!((error.team_copy, error.retry_after_ms), (None, None));
        let settings: MachineSettings = serde_json::from_value(json!({
            "version": 1, "continue_with": "ask", "team_features": "on",
            "share_counts": "off", "pilot_phase": "none"
        }))
        .unwrap();
        assert_eq!(settings.new_repositories, None);
        assert_eq!(settings.link_questions, None);
        let change: MachineSettingsChange = serde_json::from_value(json!({
            "seen_version": 1, "continue_with": "ask", "team_features": "on",
            "share_counts": "off"
        }))
        .unwrap();
        assert_eq!(change.new_repositories, None);
        assert_eq!(change.link_questions, None);
        let local: LocalRepository = serde_json::from_value(json!({
            "repository": {"id": "r", "name": "shop", "home": "machine"},
            "folder": "/code/shop"
        }))
        .unwrap();
        assert_eq!((local.moving_to, local.team_copy), (None, None));
        // An invitation from a server before invitations by email, and a request from a
        // client before them.
        let inv: InvitationView = serde_json::from_value(json!({
            "id": "i", "role": "member", "status": "open", "expires_at": 1, "actions": []
        }))
        .unwrap();
        assert_eq!(
            (inv.email_display, inv.sent_at, inv.sent_count, inv.mail),
            (None, None, 0, None)
        );
        let create: InvitationCreate =
            serde_json::from_value(json!({"id": "i", "role": "member"})).unwrap();
        assert_eq!(create.email, None);
        let members: MembersAnswer = serde_json::from_value(json!({
            "server_time": 1, "members": [], "machines": [], "invitations": [],
            "actions": [{"action": "invite", "allowed": true}]
        }))
        .unwrap();
        assert_eq!(members.actions.len(), 1);
        // A board from before links between sessions, an event from a machine before subagents
        // were named, and the counts of a week from before links were counted.
        let mut board = serde_json::to_value(crate::examples::board()).unwrap();
        board.as_object_mut().unwrap().remove("links");
        for s in board["sessions"].as_array_mut().unwrap() {
            s.as_object_mut().unwrap().remove("worked_at");
        }
        let board: Board = serde_json::from_value(board).unwrap();
        assert_eq!(board.links, None);
        assert_eq!(board.sessions[0].worked_at, None);
        let event: ChangeBody = serde_json::from_value(json!({
            "kind": "session_event", "session": "s", "agent": "codex", "external_id": "x",
            "generation": 1, "attended": true, "event": "prompt"
        }))
        .unwrap();
        assert!(matches!(
            event,
            ChangeBody::SessionEvent { child: false, .. }
        ));
        // An older server reads a week with no links: it isn't sent a field it doesn't know.
        let week = serde_json::to_value(LedgerWeek::default()).unwrap();
        assert_eq!(week.get("links"), None);
        let week: LedgerWeek = serde_json::from_value(week).unwrap();
        assert_eq!(week.links, 0);
    }

    /// Only a subagent's session says so, so what every other session sends stays the same.
    #[test]
    fn an_event_names_only_a_subagent() {
        let event = |child| {
            serde_json::to_value(ChangeBody::SessionEvent {
                session: SessionId::new("s"),
                agent: Word(Agent::ClaudeCode),
                external_id: "x".into(),
                generation: 1,
                attended: true,
                event: Word(HookEvent::Prompt),
                reason: None,
                title: None,
                limit_resets_at: None,
                child,
            })
            .unwrap()
        };
        assert_eq!(event(false).get("child"), None);
        assert_eq!(event(true)["child"], json!(true));
    }

    #[test]
    fn new_shapes_are_read_by_older_peers() {
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldJoinItem {
            local_id: ItemId,
            number: Option<i64>,
            title: String,
        }
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldJoinRequest {
            machine: MachineId,
            repository: RepositoryId,
            root_key: String,
            name: String,
            items: Vec<OldJoinItem>,
        }
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldRepositoryRef {
            id: RepositoryId,
            name: String,
            home: OpenWord<rules::repository::Home>,
        }
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldErrorBody {
            error: ErrorDetail,
            #[serde(default)]
            current: Option<crate::Current>,
        }
        let all = crate::examples::all();
        let example = |name: &str| {
            all.iter()
                .find(|e| e.name == name)
                .unwrap_or_else(|| panic!("{name}"))
                .json
                .clone()
        };
        let old: OldJoinRequest = serde_json::from_value(example("join.request")).unwrap();
        assert_eq!(old.items.len(), 2);
        let old: OldRepositoryRef =
            serde_json::from_value(example("move.answer")["repositories"][0].clone()).unwrap();
        assert_eq!(old.name, "notes");
        let old: OldErrorBody = serde_json::from_value(example("error.move_team_has_it")).unwrap();
        assert!(old.current.is_none());
        let old: OldErrorBody = serde_json::from_value(example("error.rate_limited")).unwrap();
        assert_eq!(old.error.code.as_str(), "rate_limited");
        // An older client parses `me` with teams that have a cloud.
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldTeam {
            id: TeamId,
            repositories: Vec<OldRepositoryRef>,
        }
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldMe {
            teams: Vec<OldTeam>,
        }
        let old: OldMe = serde_json::from_value(example("me")).unwrap();
        assert_eq!(old.teams.len(), 2);
        // A 0.2 client reads an invitation by email, the members with one, and an unknown
        // action word in them.
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldInvitation {
            id: InvitationId,
            role: OpenWord<Role>,
            status: OpenWord<rules::people::InvitationStatus>,
            expires_at: Time,
            #[serde(default)]
            secret: Option<String>,
            actions: Vec<ActionView>,
        }
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldMembers {
            invitations: Vec<OldInvitation>,
            actions: Vec<ActionView>,
        }
        let old: OldInvitation = serde_json::from_value(example("invitation.by_email")).unwrap();
        assert_eq!(old.secret, None);
        let old: OldMembers = serde_json::from_value(example("members")).unwrap();
        assert_eq!(old.invitations.len(), 2);
        assert_eq!(old.actions[1].action.as_str(), "invite_by_email");
        // The sign-in answer keeps its shape: a 0.2 command shows the code and the page.
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldSignInAnswer {
            server_time: Time,
            code: String,
            approve_url: String,
            expires_at: Time,
        }
        let old: OldSignInAnswer = serde_json::from_value(example("sign_in_start_answer")).unwrap();
        assert_eq!(
            old.approve_url,
            "https://app.rondun.com/device?code=WDJB-MJHT"
        );
    }

    #[test]
    fn new_shapes_round_trip() {
        for name in [
            "move.request",
            "move.answer",
            "team_copies",
            "join.request",
            "join.answer",
            "local.join_all",
            "local.repositories_moving",
            "local.settings",
            "me",
        ] {
            let all = crate::examples::all();
            let json = all.iter().find(|e| e.name == name).unwrap().json.clone();
            let again = match name {
                "move.request" => serde_json::to_value(
                    serde_json::from_value::<MoveRequest>(json.clone()).unwrap(),
                ),
                "move.answer" => serde_json::to_value(
                    serde_json::from_value::<MoveAnswer>(json.clone()).unwrap(),
                ),
                "team_copies" => serde_json::to_value(
                    serde_json::from_value::<TeamCopiesAnswer>(json.clone()).unwrap(),
                ),
                "join.request" => serde_json::to_value(
                    serde_json::from_value::<JoinRequest>(json.clone()).unwrap(),
                ),
                "join.answer" => serde_json::to_value(
                    serde_json::from_value::<JoinAnswer>(json.clone()).unwrap(),
                ),
                "local.join_all" => serde_json::to_value(
                    serde_json::from_value::<crate::local::LocalJoinAllAnswer>(json.clone())
                        .unwrap(),
                ),
                "local.repositories_moving" => serde_json::to_value(
                    serde_json::from_value::<crate::local::RepositoriesAnswer>(json.clone())
                        .unwrap(),
                ),
                "local.settings" => serde_json::to_value(
                    serde_json::from_value::<MachineSettings>(json.clone()).unwrap(),
                ),
                _ => {
                    serde_json::to_value(serde_json::from_value::<MeAnswer>(json.clone()).unwrap())
                }
            }
            .unwrap();
            assert_eq!(again, json, "{name}");
        }
        let all = crate::examples::all();
        let names: Vec<&str> = all
            .iter()
            .map(|e| e.name.as_str())
            .filter(|n| {
                [
                    "auth_methods.",
                    "email_",
                    "account",
                    "sign_in_",
                    "invitation",
                    "error.invitation_",
                    "error.rate_limited",
                ]
                .iter()
                .any(|p| n.starts_with(p))
            })
            .collect();
        assert!(names.len() >= 30, "{names:?}");
        for name in names {
            let json = all.iter().find(|e| e.name == name).unwrap().json.clone();
            fn again<T: serde::de::DeserializeOwned + Serialize>(
                json: &serde_json::Value,
            ) -> serde_json::Value {
                serde_json::to_value(serde_json::from_value::<T>(json.clone()).unwrap()).unwrap()
            }
            use crate::account::*;
            let back = match name.split('.').next().unwrap() {
                "auth_methods" => again::<AuthMethods>(&json),
                "email_code_start" => again::<EmailCodeStart>(&json),
                "email_code_started" => again::<EmailCodeStarted>(&json),
                "email_code_verify" => again::<EmailCodeVerify>(&json),
                "email_link" => again::<EmailLinkVerify>(&json),
                "email_register" => again::<EmailRegister>(&json),
                "email_verified" => again::<EmailVerified>(&json),
                "account" => again::<One<AccountMethods>>(&json),
                "account_email_remove" => again::<AccountEmailRemove>(&json),
                "account_github_remove" => again::<AccountGithubRemove>(&json),
                "sign_in_approval" => again::<One<SignInApproval>>(&json),
                "sign_in_decide" => again::<SignInDecide>(&json),
                "sign_in_start_answer" => again::<SignInAnswer>(&json),
                "invitation_create" => again::<InvitationCreate>(&json),
                "invitation" => again::<One<InvitationView>>(&json),
                "invitation_resend" => again::<InvitationResend>(&json),
                "invitation_preview_request" => again::<InvitationPreviewRequest>(&json),
                "invitation_preview" => again::<One<InvitationPreview>>(&json),
                "error" => again::<crate::ErrorBody>(&json),
                other => panic!("no type for {other}"),
            };
            assert_eq!(back, json, "{name}");
        }
        // A word a request doesn't know is refused, not read as another.
        assert!(
            serde_json::from_value::<crate::account::SignInDecide>(json!({"decision": "maybe"}))
                .is_err()
        );
        assert!(
            serde_json::from_value::<crate::account::EmailCodeStart>(
                json!({"email": "a@b.co", "purpose": "invitation_preview"})
            )
            .is_err()
        );
        // An unknown access reads, and `known` says it isn't one.
        let unknown: CloudView = serde_json::from_value(json!({"access": "sponsored"})).unwrap();
        assert_eq!(unknown.known(), None);
        // A local join of everything refuses a word it doesn't know.
        assert!(
            serde_json::from_value::<crate::local::LocalJoinAll>(
                json!({"team": "t", "repositories": [], "history": "some"})
            )
            .is_err()
        );
    }
}
