//! Answers only the local core gives, on its socket: the repositories this machine watches, and
//! the reviewed change of a tool's settings file (desktop/experience.md, sections 2 and 3).
//!
//! A settings change is previewed first and applied with the hash of the file the person saw.
//! If the file changed since, nothing is written: the answer is `409 stale` with the new preview
//! as `current`. A read-only file is `403 not_allowed`, a file that isn't valid JSON is
//! `400 bad_input`; in both nothing is written.

use crate::common::*;
use crate::error::ErrorDetail;
use crate::project::{LocalFileRestore, ProjectRef};
use crate::views::RepositoryRef;
pub use crate::views::{LinkEnd, SessionLink};
use crate::word::{OpenWord, Word};
use rules::attention::Card;
use rules::launch::{Choice, Effort};
use rules::plan_order::PlanChange;
use rules::project_file::{PlanStep, Visibility};
use rules::session::{Agent, SessionWord};
use rules::session_link::{LinkReason, LinkState};
use rules::settings::{
    ContinueWith, LinkQuestions, NewRepositories, PilotPhase, ShareCounts, TeamFeatures,
};
use rules::setup::{DiffSide, SetupChange};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

/// A repository or linked folder this machine watches, with its folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalRepository {
    /// By this machine's id: what the core's routes take.
    pub repository: RepositoryRef,
    /// The id the team knows the repository by, once it is in a team. It can differ from
    /// `repository.id`. A link to the web uses this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_repository: Option<RepositoryId>,
    /// The folder of its main checkout (or plain folder), as the system writes it.
    pub folder: String,
    /// True when the folder has `.git`; false when it is a plain non-git folder.
    #[serde(default = "default_true")]
    pub is_git: bool,
    /// The team it belongs to, when its home is `team` or `joining`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamId>,
    /// The project paired with this folder, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    /// Every checkout folder seen for this repository on this machine (newest first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkouts: Vec<String>,
    /// Cleaned git remote or GitHub slug (`None` for plain folders or local-only git repos).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Cloud sandbox providers configured under `.rondun/cloud/` in a local checkout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cloud_agents: Vec<String>,
    /// Why the team refused this repository's last join, or its project's last share, while it
    /// is on this machine only again. Kept until the next join or share. Also why its last
    /// move was refused, while it is still in the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<ErrorDetail>,
    /// While a move of it to another team waits for the server (its move row is `pending`):
    /// that team. Screens show `rules::moves::moving_line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving_to: Option<TeamId>,
    /// One of the person's teams has this repository, and the person has not answered the card
    /// `rules::attention::Card::TeamHasIt` yet: that team's copy (the first by team name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_copy: Option<crate::views::TeamCopy>,
}

/// `GET /v0/local/repositories`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoriesAnswer {
    pub server_time: Time,
    pub repositories: Vec<LocalRepository>,
}

/// One folder found when scanning this machine for repositories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ScannedFolder {
    pub folder: String,
    pub name: String,
    pub root_key: String,
    pub is_git: bool,
    pub already_tracked: bool,
}

/// `POST /v0/local/repositories/scan`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ScanRepositoriesAnswer {
    pub server_time: Time,
    pub folders: Vec<ScannedFolder>,
}

/// `POST /v0/local/repositories/add`: link a local git repository or plain folder from the UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalRepositoryAdd {
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    /// Name of a new project to create when `project` is `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
}

/// `POST /v0/local/repositories/join-all`: send many repositories of this machine to one
/// place at once, the one list the person ticked. Each repository on this machine joins the
/// place; each in the person's own workspace moves to it (when the place is a team). The answer
/// says at once what was started for each ([`LocalJoinResult`]); the joins and moves go on in
/// the background.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalJoinAll {
    /// The place: the person's own workspace or a team, by its id (`MeAnswer::teams`).
    pub team: TeamId,
    pub repositories: Vec<RepositoryId>,
    /// Share each repository's project with it (as `LocalRepositoryJoin::share_project`). A
    /// project shared with a team takes all its repositories along: every one of them must be
    /// in the list.
    #[serde(default)]
    pub share_projects: bool,
    /// For a team: what teammates see of the past. Ignored for the person's own workspace,
    /// which always takes everything (`rules::moves::join_carries`).
    #[serde(default)]
    pub history: Option<Word<rules::moves::MoveHistory>>,
}

/// What was started for each repository, in the order asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalJoinAllAnswer {
    pub server_time: Time,
    pub results: Vec<LocalJoinResult>,
}

/// One repository of [`LocalJoinAll`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalJoinResult {
    pub repository: RepositoryId,
    pub outcome: OpenWord<rules::moves::JoinAllOutcome>,
    /// For `refused`: the code and its words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<ErrorDetail>,
    /// For `refused` because the team has it already: the team's own repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_copy: Option<crate::views::TeamCopy>,
}

/// `POST /v0/local/repositories/{repository}/team-copy`: the person's answer to the card
/// `rules::attention::Card::TeamHasIt`. `team` joins the team's copy (`team` names the team,
/// one of the teams that have it; the repository joins it as a join from this machine would,
/// with the history choice of `history`); `machine` keeps it on this machine only. Either way
/// the card is not asked again for this repository. The answer is the repository now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalTeamCopyAnswer {
    pub answer: Word<rules::attention::TeamCopyAnswer>,
    #[serde(default)]
    pub team: Option<TeamId>,
    #[serde(default)]
    pub history: Option<Word<rules::moves::MoveHistory>>,
}

/// `POST /v0/local/repositories/{repository}/join`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalRepositoryJoin {
    pub team: TeamId,
    #[serde(default)]
    pub share_project: bool,
}

/// `POST /v0/local/projects/{project}/files/create`: create a new context file in the project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileCreate {
    pub path: String,
    #[serde(default)]
    pub content: String,
}

/// `POST /v0/local/projects/{project}/files/{file}/move`: move a plan or doc to another project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalFileMove {
    pub target_project: ProjectId,
}

/// One step of a session's saved plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanStepView {
    pub text: String,
    pub status: OpenWord<PlanStep>,
}

/// Step progress summary for a session's saved plan.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanSummary {
    pub done: u32,
    pub in_progress: u32,
    pub pending: u32,
    pub dropped: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_step: Option<String>,
}

/// `GET /v0/local/sessions/{session}/plan`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalSessionPlan {
    pub session: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<PlanSummary>,
    #[serde(default)]
    pub steps: Vec<PlanStepView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
}

/// A project workspace this session may read or write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionWorkspaceAccess {
    pub project: ProjectRef,
    pub folder: String,
    #[serde(default)]
    pub prefix: String,
    /// `"write"` for the repository's own project, `"read"` for a read-only shortcut.
    pub access: String,
    pub via: String,
}

/// One project file read or written by a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionFileTouch {
    pub project: ProjectRef,
    pub path: String,
    /// `"write"` or `"read"`.
    pub access: String,
    pub source: String,
    pub at: Time,
}

/// One repository file a session changed: one its hooks saw it edit, or one its newest
/// checkpoint holds as changed and not committed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionChangedFile {
    /// A repository path with `/`.
    pub path: String,
    /// When the session last edited it; `None` when only the checkpoint lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Time>,
    /// Lines added, against the commit the newest checkpoint started from. `None` when that
    /// checkpoint doesn't list the file, for a binary file, and with no checkpoint (no git, or
    /// not a repository).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    /// Lines removed; `None` as for `added`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
}

/// `GET /v0/local/sessions/{session}/workspace`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalSessionWorkspace {
    pub session: SessionId,
    #[serde(default)]
    pub workspaces: Vec<SessionWorkspaceAccess>,
    #[serde(default)]
    pub activity: Vec<SessionFileTouch>,
    /// The repository files the session changed: the ones it edited, newest first, then the
    /// others its newest checkpoint holds, by path. Missing from older cores: read as none.
    #[serde(default)]
    pub changed: Vec<SessionChangedFile>,
    /// When the checkpoint the line counts come from was saved; `None` without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counted_at: Option<Time>,
}

/// Compact per-session plan and live project usage for the Sessions list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionActivitySummary {
    pub session: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanSummary>,
    #[serde(default)]
    pub writing_projects: Vec<ProjectRef>,
    #[serde(default)]
    pub reading_projects: Vec<ProjectRef>,
}

/// `GET /v0/local/sessions/summary`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalSessionsSummary {
    pub server_time: Time,
    pub sessions: Vec<SessionActivitySummary>,
    /// The cards of the Sessions screen put aside on this machine. Whether each is still aside
    /// is `rules::attention::still_aside`, decided by the reader from the card's subject now.
    #[serde(default)]
    pub asides: Vec<CardAside>,
    /// The sessions the person linked, and the ones rondun asks about. `None` from a core that
    /// doesn't know links yet: offer none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<SessionLinks>,
}

/// The links between sessions (`rules::session_link`): work that stopped in one conversation and
/// went on in another one that rondun didn't start. Those of this machine, and of the team's
/// boards it keeps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionLinks {
    /// This machine. The person links from its own sessions; the other one may be on another of
    /// their machines.
    pub machine: MachineId,
    /// Newest stop first, those of the past too.
    pub links: Vec<SessionLink>,
    /// What to ask about sessions that stopped. Two or more for one session: the person chooses.
    /// None while the person turned the questions off (`rules::settings::LinkQuestions`).
    pub suggestions: Vec<LinkSuggestion>,
}

/// Work rondun saw in another session after `from` stopped. It asks; only the person links.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkSuggestion {
    pub from: SessionId,
    pub stopped_at: Time,
    pub to: LinkEnd,
    pub reason: OpenWord<LinkReason>,
    /// When `to` did what the reason says.
    pub at: Time,
}

/// `GET /v0/local/sessions/{session}/links`: the sessions the person may link this one to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkChoices {
    /// The newest session of its conversation: the tool may have closed it and opened it again.
    /// A link shows there.
    pub session: SessionId,
    /// Sessions that worked after this one stopped: it may have gone on there.
    pub went_on: Vec<LinkChoice>,
    /// Sessions that stopped before this one worked: its work may have come from there.
    pub came_from: Vec<LinkChoice>,
    /// The plans that may go with a link from this session: those it worked on, the one a link
    /// takes by itself first.
    #[serde(default)]
    pub plans: Vec<LinkPlan>,
}

/// A plan that may go with a link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkPlan {
    pub project: ProjectId,
    pub file: ProjectFileId,
    pub path: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkChoice {
    pub other: LinkEnd,
    /// What a [`LinkDecision`] sends: the last work of the link's source, which is this session
    /// in `went_on` and the other one in `came_from`.
    pub stopped_at: Time,
    /// An earlier stop: the source worked again from this time on. A link of it is history from
    /// the start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_at: Option<Time>,
    pub word: OpenWord<SessionWord>,
    /// The last work of the other session.
    pub worked_at: Time,
    /// The checkout folder it works in, when a hook named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Why rondun would ask about it; these come first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<OpenWord<LinkReason>>,
    /// The team server gets a link with it: both sessions are in a team's repository.
    #[serde(default)]
    pub in_team: bool,
    /// The plans that may go with this link, when they aren't [`LinkChoices::plans`]: those of the
    /// other session in `came_from`. For an earlier stop (`back_at`), in both lists, only those
    /// its source had by then; none: no plan goes with the link.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plans: Vec<LinkPlan>,
}

/// `POST /v0/local/links`: what the person says about a pair of sessions. `linked`: the work of
/// `from` went on in `to`. `dismissed`: it didn't; this puts a suggestion away and takes a link
/// back. It is history only: no process, claim or takeover changes. Said again, it answers the
/// same. `409 stale` when `from` worked after `stopped_at`, unless `back_at` says that this is
/// an earlier stop, and when the plan isn't one of the source's any more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkDecision {
    pub from: SessionId,
    pub to: SessionId,
    pub stopped_at: Time,
    /// The [`LinkChoice::back_at`] of an earlier stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_at: Option<Time>,
    pub decision: Word<LinkState>,
    /// The plan that goes with the link ([`LinkPlan::file`]). Left out: the first one that may.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<ProjectFileId>,
}

/// A card of the Sessions screen put aside: which card, what it is about, the mark of its
/// subject when it was put aside (`rules::attention::AsideSubject::mark`), and until when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CardAside {
    pub card: OpenWord<Card>,
    /// The session's id, or the project's for a project's card.
    pub subject: String,
    pub mark: String,
    /// `None`: until its subject changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Time>,
    pub at: Time,
}

/// `POST /v0/local/cards/aside`: puts a card aside, or puts it aside again with a new mark.
/// Only a card with `rules::attention::Card::aside_word` may be put aside.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalCardAside {
    pub card: Word<Card>,
    pub subject: String,
    pub mark: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Time>,
}

/// `POST /v0/local/cards/back`: brings a card put aside back into the list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalCardBack {
    pub card: Word<Card>,
    pub subject: String,
}

/// The answer of `local_card_aside` and `local_card_back`: every card put aside, as stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalAsides {
    pub server_time: Time,
    pub asides: Vec<CardAside>,
}

/// One plan this machine has: a Markdown project file under a `plans/` folder, or the file a
/// session's plan was saved to. The desktop app's Plans screen lists them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalPlanView {
    pub project: ProjectRef,
    pub file: ProjectFileId,
    pub path: String,
    /// What the list shows: `rules::project_file::plan_title`.
    pub title: String,
    pub visibility: OpenWord<Visibility>,
    /// `Some(true)`: the person approved it in its tool. `Some(false)`: refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<bool>,
    /// The steps' counts; all zero for a plan with no list of steps.
    pub summary: PlanSummary,
    /// The session that works on it now, or did last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// Every tool whose session wrote or carried the plan, the first one first.
    #[serde(default)]
    pub agents: Vec<OpenWord<Agent>>,
    /// Who had the work, in order, once it moved between sessions by a link or a takeover
    /// (`rules::session_link::plan_turns`); a tool may come back. The last one is `session`.
    /// Empty when the work never moved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<PlanTurn>,
    /// What its file says about order. `None` from a core that doesn't read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<LocalPlanOrder>,
    pub changed_at: Time,
}

/// The lines about order in a plan's file: `rules::plan_lines` reads them, and
/// `rules::plan_order` says what they mean beside the other plans.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalPlanOrder {
    /// As they stand in the file, in its order.
    pub lines: Vec<String>,
    /// The folder of the plan's project under `rondun/projects/` on this machine: a full path in a
    /// line says by it which project it means.
    pub folder: String,
    /// A session saves this plan by itself: its order can't be changed here, and a plan can still
    /// wait for it.
    pub saved_by_session: bool,
}

/// `POST /v0/local/projects/{project}/files/{file}/order`: one change of the lines about order in
/// a plan's file. Only a person asks for it; an agent writes the lines in the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalPlanOrderChange {
    pub change: Word<PlanChange>,
    /// The other plan: for `wait_for` and `no_wait`, and always for `part_of`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<ProjectFileId>,
    /// For `did_it`, and for a `no_wait` without `plan`: one text of the wait, as the file has it.
    /// Every item that means the same goes with it (`rules::plan_order::WaitToEnd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<String>,
    /// For a `wait_for` without `plan`: who does it, as it goes into the file (`@Ana`). `None`:
    /// the person whose plan it is, in a plan that only they see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub who: Option<String>,
    /// For a `wait_for` without `plan`: what that person does, in one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
    /// For `done`: the day on the person's calendar, as `2026-12-24`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<String>,
}

/// The answer of `local_project_file_order`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalPlanOrderAnswer {
    pub server_time: Time,
    /// The lines as they stand now.
    pub order: LocalPlanOrder,
    /// `false`: the file said it already, and was not written.
    pub changed: bool,
    /// The body for `local_project_file_restore` that puts the file back as it was. `None` when
    /// it was not written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<LocalFileRestore>,
}

/// One turn of a plan: the session that had the work, and since when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanTurn {
    pub session: SessionId,
    pub agent: OpenWord<Agent>,
    pub at: Time,
}

/// `GET /v0/local/plans`, the plan changed last first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalPlans {
    pub server_time: Time,
    pub plans: Vec<LocalPlanView>,
}

/// `POST /v0/local/tools/{tool}/preview`: what connecting or disconnecting would write.
/// Nothing is written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetupPreviewRequest {
    pub change: Word<SetupChange>,
    /// `None`: the tool's file in the home folder, for every folder. Otherwise the project
    /// file of this one folder.
    pub folder: Option<String>,
}

/// One line of the file as it would be.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffLine {
    pub side: OpenWord<DiffSide>,
    pub text: String,
}

/// The preview of a settings change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetupPreviewView {
    pub tool: OpenWord<Agent>,
    pub change: OpenWord<SetupChange>,
    pub folder: Option<String>,
    /// The settings file.
    pub file: String,
    /// SHA-256 of the file as read for this preview, 64 hexadecimal digits; `None` when the
    /// file doesn't exist yet and applying creates it.
    pub file_sha256: Option<String>,
    /// The whole file as it would be, line by line.
    pub lines: Vec<DiffLine>,
    /// Where the copy of the file goes before it is changed; `None` when it is created.
    pub backup: Option<String>,
}

/// `POST /v0/local/tools/{tool}/apply`: write the change the person saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetupApply {
    pub change: Word<SetupChange>,
    pub folder: Option<String>,
    /// The preview's `file_sha256`, as the person saw it.
    pub seen_sha256: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_has_no_hash_and_no_backup() {
        let p = SetupPreviewView {
            tool: Agent::ClaudeCode.into(),
            change: SetupChange::Connect.into(),
            folder: None,
            file: "~/.claude/settings.json".into(),
            file_sha256: None,
            lines: vec![DiffLine {
                side: DiffSide::Added.into(),
                text: "{".into(),
            }],
            backup: None,
        };
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json["file_sha256"], serde_json::Value::Null);
        assert_eq!(json["lines"][0]["side"], "added");
        assert_eq!(serde_json::from_value::<SetupPreviewView>(json).unwrap(), p);
    }
}

/// One line of `rondun sign-in --json`, printed as it happens: the desktop app runs the command
/// rather than keep a copy of the sign-in. The command's exit code and its last line,
/// [`AccountAnswer`], say how it ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SignInLine {
    /// The code to approve, and the page to approve it on.
    Code {
        code: String,
        approve_url: String,
        expires_at: Time,
    },
    /// The server refused this machine's id for good; it signs in as a new machine, and a new
    /// code follows.
    NewMachine,
    /// Signed in or not: what `rondun account --json` prints, read after the sign-in ended.
    Account(AccountAnswer),
    /// Why the sign-in ended without a token.
    Failed { message: String },
}

/// `rondun account --json`: this machine's sign-in, read from the secret store and the saved
/// address, and what the server says about it (`GET /v0/me`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AccountAnswer {
    /// No machine token on this machine.
    SignedOut,
    /// The server knows the token: who it belongs to and their teams.
    SignedIn {
        server: String,
        me: crate::requests::MeAnswer,
    },
    /// The server no longer takes the token (401): the machine was removed or signed out.
    Refused { server: String },
    /// A token, but the server didn't answer.
    NoAnswer { server: String, why: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalLedger {
    pub server_time: Time,
    pub weeks: Vec<crate::views::LedgerWeek>,
    pub loops: Vec<crate::views::LoopView>,
    /// In a pilot: takeovers whose restatement the person hasn't graded yet. Asked once each.
    #[serde(default)]
    pub ungraded: Vec<crate::TakeoverId>,
}

/// The person's grade of a takeover's restatement (pilot only): a tally, nothing else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TakeoverGrade {
    pub grade: Word<rules::ledger::RestatementGrade>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalStops {
    pub server_time: Time,
    pub stops: Vec<crate::views::StopView>,
}

/// The answer of `POST /v0/local/sync`: the core's next round with the team servers begins now. A
/// hook asks for it once it gave its agent messages, so that they count as shown at once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalSyncAnswer {
    pub server_time: Time,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MachineSettings {
    pub version: i64,
    pub continue_with: OpenWord<ContinueWith>,
    pub team_features: OpenWord<TeamFeatures>,
    pub share_counts: OpenWord<ShareCounts>,
    pub pilot_phase: OpenWord<PilotPhase>,
    /// Where new repositories go once signed in (`rules::moves::new_repository_step`). `None`
    /// from a core that doesn't keep it yet: read it as the default, `cloud`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_repositories: Option<OpenWord<NewRepositories>>,
    /// Whether rondun asks where stopped work went on. `None` from a core that has no such
    /// switch: show none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_questions: Option<OpenWord<LinkQuestions>>,
}

/// The pilot phase comes from the server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MachineSettingsChange {
    pub seen_version: i64,
    pub continue_with: Word<ContinueWith>,
    pub team_features: Word<TeamFeatures>,
    pub share_counts: Word<ShareCounts>,
    /// Left out: unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_repositories: Option<Word<NewRepositories>>,
    /// Left out: unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_questions: Option<Word<LinkQuestions>>,
}

/// Continue a stop or a session with a provider. `model` and `effort` are what the person
/// chose for this start (`rules::launch::choice_args` says what each provider takes); left
/// out, the provider keeps its own setting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum ContinueStart {
    Stop {
        stop: StopId,
        with: Word<Agent>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<Word<Effort>>,
    },
    Session {
        session: SessionId,
        with: Word<Agent>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<Word<Effort>>,
    },
}

impl ContinueStart {
    /// The model and the effort asked for.
    pub fn choice(&self) -> Choice {
        let (ContinueStart::Stop { model, effort, .. }
        | ContinueStart::Session { model, effort, .. }) = self;
        Choice {
            model: model.clone(),
            effort: effort.map(|e| e.0),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContinueStarted {
    pub launch: LaunchId,
    pub script: String,
    pub folder: String,
}

/// Ask another provider to review a session's work (`local_review_start`). The core saves a
/// checkpoint of the session, writes the brief and a start script under `.rondun/review/`, and
/// starts no takeover: the session keeps its claim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalReviewStart {
    pub session: SessionId,
    /// The provider that reviews; `rules::attention::reviewers` says which may.
    pub with: Word<Agent>,
}

/// The review is ready to start: run `command` in `folder`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalReviewStarted {
    /// The start script, `<folder>/.rondun/review/start.sh`.
    pub script: String,
    pub folder: String,
    /// The command a terminal runs: `sh <script>`.
    pub command: String,
    /// The project file the reviewer is asked to write, `reviews/<date>-<name>.md`.
    pub file: String,
}

/// A private socket identifies the launch. Its caller never chooses a repository,
/// store session, takeover, transcript path or checkpoint folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FenceHook {
    pub agent: Word<Agent>,
    pub external_id: String,
    pub event: Word<rules::session::HookEvent>,
    pub reason: Option<Word<rules::session::PauseReason>>,
    pub attended: Option<bool>,
    pub paths: Vec<String>,
    pub title: Option<String>,
    pub repeat_key: Option<String>,
    pub ran_shell: bool,
    pub carries_context: bool,
    /// Whether the hook gives its agent the messages that come with the answer. Left out where
    /// the other fields say it already ([`FenceHook::wants_messages`]), so it is there only after
    /// a tool on the session's main thread, and at a start or a prompt of a subagent. A core from
    /// before this field refuses a request that has it and records nothing: the hook sends the
    /// event again without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gives_messages: Option<bool>,
    pub prompt: Option<String>,
}

impl FenceHook {
    /// Whether the session's messages go with the answer. A hook that doesn't say gives them
    /// where an event of unknown origin may (`rules::message::given_at`) and context reaches the
    /// agent.
    pub fn wants_messages(&self) -> bool {
        let unsaid = || {
            self.carries_context
                && rules::message::given_at(self.event.0, rules::session::Thread::Unknown)
        };
        self.gives_messages.unwrap_or_else(unsaid)
    }
}

/// The fenced client reads its file under the same restrictions as its tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FenceConfirm {
    pub restated: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FenceReply {
    pub verdict: OpenWord<rules::claim::EditVerdict>,
    pub context: Option<String>,
    pub checkpoint_due: bool,
    /// Messages for the session, which go after `context`. The hook says when it printed them
    /// (`fence_messages_printed`); a hook that doesn't know them leaves them for a later one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<FenceMessages>,
}

/// The messages in a fenced hook's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FenceMessages {
    pub text: String,
    pub messages: Vec<crate::MessageId>,
}

/// The fenced hook printed these messages for its agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FenceMessagesPrinted {
    pub messages: Vec<crate::MessageId>,
}

#[cfg(test)]
mod continue_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn continue_requires_exactly_one_source_and_a_known_tool() {
        for (input, valid) in [
            (json!({"stop":"s","with":"codex"}), true),
            (json!({"session":"s","with":"cursor"}), true),
            (json!({"stop":"s","session":"s","with":"codex"}), false),
            (json!({"with":"codex"}), false),
            (json!({"stop":"s","with":"ask"}), false),
            (
                json!({"stop":"s","with":"codex","model":"gpt-5.5","effort":"high"}),
                true,
            ),
            (
                json!({"session":"s","with":"claude-code","effort":"max"}),
                true,
            ),
            (json!({"session":"s","with":"codex","effort":"most"}), false),
            (json!({"session":"s","with":"codex","speed":"fast"}), false),
        ] {
            assert_eq!(
                serde_json::from_value::<ContinueStart>(input).is_ok(),
                valid
            );
        }
    }

    #[test]
    fn a_continue_with_nothing_chosen_is_written_as_before() {
        let plain = ContinueStart::Session {
            session: SessionId::new("s"),
            with: Word(Agent::Codex),
            model: None,
            effort: None,
        };
        assert!(plain.choice().is_default());
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({"session":"s","with":"codex"})
        );
        let chosen = ContinueStart::Stop {
            stop: StopId::new("s"),
            with: Word(Agent::ClaudeCode),
            model: Some("opus".into()),
            effort: Some(Word(Effort::High)),
        };
        assert_eq!(
            chosen.choice(),
            Choice {
                model: Some("opus".into()),
                effort: Some(Effort::High)
            }
        );
        let json = serde_json::to_value(&chosen).unwrap();
        assert_eq!(
            serde_json::from_value::<ContinueStart>(json).unwrap(),
            chosen
        );
    }
}
