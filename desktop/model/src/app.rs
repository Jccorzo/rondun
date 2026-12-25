//! The whole app's state and its one [`AppModel::update`]: a message in (an answer, a feed
//! event, a tick of the clock, a click), the requests and effects to carry out next out. The app
//! sends the requests through `desktop-link` and gives the answers back as messages.
//!
//! Every request has a generation from one counter. An answer is matched to what asked by its
//! generation; an answer nobody waits for any more is dropped.

use std::collections::{BTreeMap, BTreeSet};

use api::error::{Current, ErrorBody};
use api::feed::{FeedKind, POLL_EVERY_MS};
use api::local::{
    ContinueStart, ContinueStarted, LocalFileCreate, LocalFileMove, LocalLedger, LocalRepository,
    LocalRepositoryAdd, LocalRepositoryJoin, LocalReviewStart, LocalReviewStarted,
    LocalSessionPlan, LocalSessionWorkspace, LocalSessionsSummary, LocalStops, MachineSettings,
    MachineSettingsChange, RepositoriesAnswer, ScanRepositoriesAnswer, SetupApply,
    SetupPreviewRequest, SetupPreviewView,
};
use api::project::{
    FolderDecision, FollowSet, LocalFileContent, LocalFileRestore, LocalFileVersions,
    LocalProjectFiles, LocalProjects, ProjectShare, RepositoryProjectSet,
};
use api::requests::{Board, One, TakeoverOffer, TeamCreate, ToolsAnswer};
use api::routes::{self, Method};
use api::views::{SettingsView, StopView, TakeoverView, TeamView, ToolView};
use api::{
    LOCAL_TEAM, OpenWord, ProjectFileId, ProjectId, RepositoryId, SessionId, StopId, TakeoverId,
    TeamId, Time,
};
use rules::ClosedList;
use rules::Millis;
use rules::project::{FolderChoice, Follow};
use rules::session::{Agent, PauseReason};
use rules::settings::{ContinueWith, LinkQuestions, ShareCounts, TeamFeatures};
use rules::setup::{ConnectionWord, SetupChange};
use rules::stop::{StopKind, StopState, should_notify};
use rules::takeover::TakeoverReason;
use rules::words::SessionWord;
use serde::de::DeserializeOwned;

use crate::account::{Account, Code};
use crate::clock::{Offset, hh_mm};
use crate::connection::Connection;
use crate::files::{
    Act, ActMove, Button, ContentFormat, FileHistory, Files, FilesViewMode, InspectorTab,
    ProjectAsk,
};
use crate::load::{Failure, Load};
use crate::login::StartAtLogin;
use crate::now::{Filter, Order, ProjectNames, Row, Whose, rows_for};
use crate::people::MeLink;
use crate::plans::{PickFor, PlanAsk, PlanFile};
use crate::review::{Folder, Refused, Review, ReviewMove};
use crate::tray::Tray;
use crate::undo::UndoEvent;
use crate::updates::{AppUpdate, Reach, UpdateOut};
use crate::work::{
    Continue, ContinueMove, PlanWork, WorkScreen, WorkTab, continue_command, format_plan_markdown,
    launch_script_command, plan_file_path, plan_start_command_for, plan_start_prompt_for,
};

/// The window's sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, hot_ui::HotValue)]
pub enum Section {
    #[default]
    Now,
    History,
    /// Every plan of the workspace, from every provider.
    Plans,
    /// Projects and project files on this computer.
    Files,
    /// Coding providers connected to rondun.
    Tools,
    /// App preferences, account & teams, repository policies, and cloud keys.
    Settings,
}

/// Which step of the 3-step guided onboarding flow is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, hot_ui::HotValue)]
pub enum OnboardingStep {
    #[default]
    SignIn,
    Providers,
    TryIt,
}

/// Interactive handover demo state on Step 3 of onboarding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, hot_ui::HotValue)]
pub enum DemoPhase {
    #[default]
    Working,
    Stopped,
    Continued,
}

/// Which tab of Settings is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, hot_ui::HotValue)]
pub enum SettingsTab {
    #[default]
    General,
    Account,
    Repositories,
}

/// The appearance preference in Settings → General.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, hot_ui::HotValue)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

/// Which slice of tracked repositories the New Project modal lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, hot_ui::HotValue)]
pub enum NewProjectRepoFilter {
    #[default]
    All,
    Available,
    Assigned,
}

/// Which workspace slice the sidebar & Sessions screen filter to.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum WorkspaceFilter {
    /// Personal workspace, joined teams, and local-only repositories.
    #[default]
    All,
    /// One specific team or personal workspace.
    Team(TeamId),
    /// Only repositories and projects kept strictly on this computer.
    LocalOnly,
}

/// Which screen shows: its kind, its section, and the session of a session's own screen.
type Place = (
    std::mem::Discriminant<Screen>,
    Option<Section>,
    Option<SessionId>,
);

/// What the window shows. Screens with their own state carry it here, in one place.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Screen {
    /// Guided 3-step first-open onboarding.
    Welcome,
    Section(Section),
    Review(Review),
    /// "Connected" is not yet "working": three steps that tick on real events.
    FirstSteps {
        tool: Agent,
    },
    Work(WorkScreen),
    /// A team's People screen; Back goes to the section it was opened from.
    People(Section),
}

/// A request that waits for its answer.
#[derive(Clone, Debug, PartialEq)]
struct Pending {
    target: Target,
    /// The core said that it goes on ([`Msg::Working`]).
    takes_long: bool,
}

/// What a request was for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    WebPlans(ProjectId, Millis),
    Tools,
    Repositories,
    Board(RepositoryId),
    Preview,
    Apply,
    Offer,
    TakeoverRead(TakeoverId),
    Cancel,
    /// This computer's projects.
    Projects,
    /// A project's files.
    ProjectFiles(ProjectId),
    /// A file's local history.
    FileVersions(ProjectFileId),
    /// A file's text preview.
    FileContent(ProjectFileId),
    /// Approve a provider's hooks (e.g. Codex trust).
    ApproveTool(Agent),
    /// A project's button.
    ProjectAct(ProjectId, Button),
    /// Restoring a version of a file.
    Restore(ProjectFileId),
    /// A team project's deleted files, from the team server through the core.
    DeletedFiles(ProjectId),
    /// The open file as the team server has it, with its versions.
    ServerVersions(ProjectFileId),
    /// Deleting files, or freeing the team server's space, in a project.
    FreeSpace(ProjectId),
    /// Per-session plan progress and live project usage.
    SessionsSummary,
    Plans,
    /// Full saved plan of an opened session.
    SessionPlan(SessionId),
    /// Live project workspace access and file touches of an opened session.
    SessionWorkspace(SessionId),
    /// Scan home folders for git repositories.
    RepositoriesScan,
    /// Link a folder/repo to a team/project.
    RepositoryAdd,
    /// Create a new team from the desktop app.
    TeamCreate,
    /// Create a new file inside an opened project.
    ProjectFileCreate(ProjectId),
    /// Create a new plan file inside a project (and optionally launch a coding provider on it).
    ProjectPlanCreate {
        project: ProjectId,
        launch_provider: Option<Agent>,
        work: PlanWork,
    },
    /// Move a plan or file from one project into another.
    ProjectFileMove {
        from_project: ProjectId,
        target_project: ProjectId,
    },
    /// Remove a project from this computer.
    ProjectDelete(ProjectId),
    /// Create a new project by attaching one or more repositories and optionally sharing with a team.
    ProjectCreate {
        project: ProjectId,
        remaining_repos: Vec<(RepositoryId, Option<ProjectId>)>,
        share_team: Option<TeamId>,
    },
    /// Read-only live repository settings for the expanded repository.
    RepoSettings(RepositoryId),
    /// Move, unlink, join, or leave a repository from the Project → Repositories tab.
    RepoManage,
    GithubLink(ProjectId),
    TeamProjects(ProjectId),
    /// Open and recent stops on this machine (`GET /v0/local/stops`).
    Stops,
    /// Mark one stop as notified (`POST /v0/local/stops/{stop}/notified`).
    StopNotified(StopId),
    /// Dismiss one open stop (`POST /v0/local/stops/{stop}/drop`).
    StopDrop(StopId),
    /// The weekly counts and loop watches (`GET /v0/local/ledger`).
    Ledger,
    /// Pause and save, or dismiss, on a session's loop warning.
    LoopAct(SessionId),
    /// The person's grade of a takeover's restatement (pilot).
    Grade(api::TakeoverId),
    /// Machine-level settings (`GET /v0/local/settings`).
    MachineSettings,
    /// Save machine-level settings (`PUT /v0/local/settings`).
    MachineSettingsChange,
    /// One-click fenced handover (`POST /v0/local/continue/start`).
    ContinueStart,
    /// Another provider asked to review a session (`POST /v0/local/review/start`).
    ReviewStart(SessionId),
    /// A card put aside or brought back (`local_card_aside`, `local_card_back`).
    CardAside,
    /// The sessions a session may be linked to (`local_session_links`).
    LinkChoices(SessionId),
    /// What the person said about a pair of sessions (`local_link_decide`).
    LinkDecide,
    /// One change of a plan's lines, or its Undo (`local_project_file_order`,
    /// `local_project_file_restore`).
    PlanOrder,
    /// The people of a team, for the picker of a plan.
    PlanPeople,
    /// The answer to a team's copy of a repository (`local_repository_team_copy`).
    TeamCopy(RepositoryId),
    /// The one list's move (`local_repositories_join_all`).
    JoinAll,
    /// A team's people and invitations (`members`).
    Members(TeamId),
    /// Only the number of team members is needed by Agents Now.
    AgentMembers(TeamId),
    /// A write of the People screen.
    PeopleWrite(TeamId),
    /// Big files: Get, Free, Cancel, transfers, the setting, adding a file.
    Media(MediaTarget),
}

/// A request for the link to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    /// The generation: the socket request's id.
    pub id: u64,
    pub method: Method,
    pub path: String,
    pub body: Option<serde_json::Value>,
}

/// What the app does after an update.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    WebTerminal {
        project: ProjectId,
        root: String,
        path: String,
        folder: String,
        command: String,
        hash: String,
    },
    ReadLaunchModels {
        tool: Agent,
        generation: u64,
    },
    Ask(Ask),
    /// Open a terminal in `folder` that runs `command`.
    OpenTerminal {
        folder: String,
        command: String,
    },
    /// A system notification; `tag` names what it is about
    /// ([`crate::notifications::session_tag`] for a session), and `action` is an optional
    /// `(action_id, label)` button (for example `("continue:codex", "Continue in Codex")`).
    Notify {
        title: String,
        body: String,
        tag: String,
        action: Option<(String, String)>,
    },
    /// Ask the system whether the app may show notifications (it prompts the first time),
    /// then send [`Msg::NotificationAccess`].
    AskNotifications,
    /// Put text on the clipboard.
    Copy(String),
    /// Turn start at login on or off, then read the entry again
    /// ([`Msg::StartAtLoginRead`]).
    SetStartAtLogin(bool),
    /// Open a folder or a file with the system's own program.
    OpenPath(String),
    /// Show a file in the system's file manager.
    RevealPath(String),
    /// Read this computer's sign-in, then answer [`Msg::AccountRead`] with `generation`.
    ReadAccount {
        generation: u64,
    },
    /// Run the sign-in `rondun sign-in` runs: [`Msg::SignInCode`] when the server gives the
    /// code, then [`Msg::AccountRead`] with `attempt` when it ends.
    SignIn {
        attempt: u64,
    },
    /// Stop that sign-in; nothing more of it is kept or answered.
    StopSignIn {
        attempt: u64,
    },
    /// Forget the machine token, then answer [`Msg::AccountRead`] with `generation`.
    SignOut {
        generation: u64,
    },
    /// Open a web page in the browser.
    OpenUrl(String),
    /// Read the signed list of versions; answer with [`Msg::UpdateChecked`].
    CheckForUpdates {
        generation: u64,
    },
    /// Run the update; report with [`Msg::UpdateStep`] and [`Msg::UpdateEnded`].
    RunUpdate {
        generation: u64,
    },
    /// Open the new app once this process has ended, then quit ([`Msg::RelaunchFailed`] if
    /// it can't).
    Relaunch,
    /// Stop the core and start it again from the installed command.
    RestartCore,
    /// Open the OS folder picker and answer with [`Msg::FolderPicked`].
    PickFolder,
    /// Open the OS file picker and answer with [`Msg::ProjectFilePicked`].
    PickFile,
    /// Apply the requested appearance theme.
    SetTheme(ThemeChoice),
    /// Keep how the menu bar's popover was left, for the next start
    /// ([`crate::menu::MenuView::read`]).
    SaveMenuView(String),
}

/// How often the account is read again on the clock while signed in, so a team made on the web
/// shows. Slower than the boards' poll: each read runs the command, which asks the server.
pub const ACCOUNT_READ_EVERY_MS: i64 = 60_000;

/// What comes in.
#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    WebPlans(ProjectId, bool, api::LaunchId),
    WebOpened(ProjectId, bool),
    Connected {
        core_version: String,
        compatible: bool,
        now: Millis,
    },
    Disconnected {
        now: Millis,
    },
    Answer {
        id: u64,
        status: u16,
        body: serde_json::Value,
        now: Millis,
    },
    Event {
        repository: RepositoryId,
        kind: OpenWord<FeedKind>,
        entity: String,
        now: Millis,
    },
    Tick {
        now: Millis,
    },
    /// The app's window came forward: the account is read again, as the web app does when its
    /// tab is shown.
    WindowActivated {
        now: Millis,
    },
    /// The core still works on the request with this `id`: its answer comes later.
    Working {
        id: u64,
        now: Millis,
    },
    /// The person's live feed is open (the core heard its `ready`): everything it would have
    /// woken the app for is read again, and the app polls slowly.
    MeReady {
        now: Millis,
    },
    /// Something about this team changed for the person: the account is read again, and the
    /// team's people if its People screen is open.
    MeTeam {
        team: TeamId,
        now: Millis,
    },
    /// The person's live feed is down: the app polls as before.
    MeDown {
        now: Millis,
    },
    LookForTools {
        now: Millis,
    },
    Show {
        section: Section,
        now: Millis,
    },
    Connect {
        tool: Agent,
        now: Millis,
    },
    Disconnect {
        tool: Agent,
        now: Millis,
    },
    SetScope {
        folder: Folder,
        now: Millis,
    },
    Apply {
        now: Millis,
    },
    CancelReview,
    OpenWork {
        session: SessionId,
    },
    Back,
    OpenContinue,
    PickTool(Agent),
    /// Continue pressed; the app made the takeover's id (legacy takeover-offer path).
    Continue {
        takeover: TakeoverId,
        now: Millis,
    },
    /// One-click fenced continue pressed from Session Detail (`POST /v0/local/continue/start`).
    StartLocalContinue {
        now: Millis,
    },
    /// One-click continue from a notification action, Hero callout card, or Sessions row.
    QuickContinue {
        session: SessionId,
        tool: Option<Agent>,
        now: Millis,
    },
    /// "Ask <provider> to review" on a your-turn card or in a session's pane. It starts at once,
    /// with no undo: nothing of the session moves.
    AskReview {
        session: SessionId,
        tool: Agent,
        now: Millis,
    },
    /// The app opened (or attempted to open) Terminal for the current handover.
    TerminalOpened,
    /// Save the machine's default handover provider (`PUT /v0/local/settings`).
    SetContinueWith {
        choice: ContinueWith,
        now: Millis,
    },
    /// "Share counts with rondun's owner", in a pilot.
    SetShareCounts {
        on: bool,
        now: Millis,
    },
    /// Dismiss an open stop (`POST /v0/local/stops/{stop}/drop`).
    DismissStop {
        stop: StopId,
        now: Millis,
    },
    /// "Pause and save" on a loop warning.
    PauseAndSave {
        session: SessionId,
        now: Millis,
    },
    /// "Dismiss" on a loop warning.
    DismissLoop {
        session: SessionId,
        now: Millis,
    },
    /// In a pilot: the person's answer to "Did the restatement list what you said?".
    GradeRestatement {
        takeover: api::TakeoverId,
        grade: rules::ledger::RestatementGrade,
        now: Millis,
    },
    /// "Report this to rondun's owner": a mail draft with no session content.
    ReportToOwner,
    OpenTerminal,
    CancelContinue {
        now: Millis,
    },
    Copy(String),
    SetOrder(Order),
    /// A pill filter of Sessions.
    SetSessionsFilter(Filter),
    /// Sessions shows only this person's sessions; `None`: everyone's.
    FilterPerson(Option<Whose>),
    /// A session chosen on Sessions: it shows beside the list.
    SelectSession(SessionId),
    /// A card chosen on Sessions, by its id: a session's card selects the session, a project
    /// file's card is selected itself.
    SelectCard(String),
    /// The quiet button of a card: it leaves the list at once, and Undo brings it back.
    PutAside {
        card: rules::attention::Card,
        subject: String,
        mark: String,
        /// The card's title, for the line that says it was put aside.
        title: String,
        /// Until when; `None`: until its subject changes.
        until: Option<Millis>,
        now: Millis,
    },
    /// [Bring back] on a card put aside.
    BringBack {
        card: rules::attention::Card,
        subject: String,
        now: Millis,
    },
    /// "N put aside · Show": the cards put aside, shown (`true`) or not.
    ShowAside(bool),
    /// The picker that links a session to another one.
    OpenLinks {
        session: SessionId,
        now: Millis,
    },
    CloseLinks,
    /// What is typed in the picker's search.
    SetLinkSearch(String),
    /// A session chosen in the picker.
    PickLink(crate::links::LinkPick),
    /// An arrow key in the picker: the choice below the chosen one, or above it.
    StepLink {
        down: bool,
    },
    /// The plan that goes with the link, chosen in the picker.
    PickLinkPlan(api::ProjectFileId),
    /// [Link sessions] in the picker.
    SendLink,
    /// What the person said about a pair of sessions, on the session `on`.
    DecideLink {
        on: SessionId,
        decision: api::local::LinkDecision,
    },
    /// [Dismiss] on the question where a session's work went on.
    DismissLinks(SessionId),
    /// [Share with <team>], on a card of Sessions or on Projects: held, and sent when the time
    /// to undo it is over.
    HoldShare {
        project: ProjectId,
        team: TeamId,
        now: Millis,
    },
    /// [Keep mine], [Keep theirs] or [Keep both] on the card of two versions: held, and sent
    /// when the time to undo it is over.
    HoldResolve {
        project: ProjectId,
        copy: ProjectFileId,
        answer: rules::project_file::CopyAnswer,
        now: Millis,
    },
    /// [Work on it in <team>] or [Keep on this machine] on the card of a repository a team
    /// already has, or the switch to the team's copy after a refused move: held, and sent when
    /// the time to undo it is over.
    HoldTeamCopy {
        repository: RepositoryId,
        answer: rules::attention::TeamCopyAnswer,
        team: Option<TeamId>,
        now: Millis,
    },
    /// Where new repositories go, once signed in (`PUT /v0/local/settings`).
    SetNewRepositories {
        choice: rules::settings::NewRepositories,
        now: Millis,
    },
    /// Whether rondun asks where stopped work went on (`rules::settings::LinkQuestions`).
    SetLinkQuestions {
        on: bool,
        now: Millis,
    },
    /// "Move to a team": the one list of the repositories that can move.
    OpenMoveList,
    CloseMoveList,
    SetMoveTeam(TeamId),
    ToggleMoveRepo(RepositoryId),
    SetMoveHistory(rules::moves::MoveHistory),
    /// [Move to <team>]: held, and sent as one move when the time to undo it is over.
    HoldMove {
        now: Millis,
    },
    /// [Undo] on the line at the bottom of a screen.
    Undo {
        now: Millis,
    },
    /// The person points at that line, or it has the focus; or no longer.
    PointUndoLine {
        on: bool,
        now: Millis,
    },
    /// The close mark of that line.
    CloseUndoLine {
        now: Millis,
    },
    /// "…" on a plan.
    OpenPlanMenu {
        plan: PlanFile,
        now: Millis,
    },
    /// "Add a wait…" and "Make it part of…".
    OpenPlanPicker {
        plan: PlanFile,
        pick: PickFor,
        now: Millis,
    },
    /// Up and Down in the menu or the picker of a plan.
    StepPlanGesture {
        down: bool,
    },
    SetPlanPickSearch(String),
    /// "Something a person does…", and Back.
    PickPerson {
        open: bool,
    },
    PickPlanWho(Option<String>),
    SetPlanPickWhat(String),
    /// One change of the lines about order in a plan's file.
    ChangePlan {
        plan: PlanFile,
        ask: PlanAsk,
        now: Millis,
    },
    /// A key pressed on the Sessions screen. `typing`: a text field has the focus, and the
    /// key is its own.
    SessionsKey {
        key: crate::sessions::SessionsKey,
        typing: bool,
        now: Millis,
    },
    TrayChanged(Tray),
    ReduceMotion(bool),
    /// The system's answer to [`Out::AskNotifications`].
    NotificationAccess(crate::notifications::NotificationAnswer),
    /// The person asks to start at login, or not.
    AskStartAtLogin(bool),
    /// The login entry was read: at start, and after each change. `write_error`: why the
    /// change failed.
    StartAtLoginRead {
        on: Result<bool, String>,
        write_error: Option<String>,
    },
    /// The core says something changed for a project's files.
    FilesChanged {
        project: ProjectId,
        now: Millis,
    },
    OpenProject {
        project: ProjectId,
        now: Millis,
    },
    /// Opens a file in the right-hand inspector (content + local history).
    OpenFileHistory {
        project: ProjectId,
        file: ProjectFileId,
        now: Millis,
    },
    /// Opens a plan's file from the list of plans: its project in Projects, with the file open.
    OpenPlanFile {
        project: ProjectId,
        file: ProjectFileId,
        now: Millis,
    },
    /// Opens a file directly in the full-screen reader (double-click on a file row).
    OpenFileFullScreen {
        project: ProjectId,
        file: ProjectFileId,
        now: Millis,
    },
    /// Toggles full-screen mode for the currently selected file.
    SetFileFullScreen(bool),
    /// Switches between Content and Versions in the File Inspector.
    SetInspectorTab(InspectorTab),
    /// Switches between rendered Markdown and raw plain text.
    SetContentFormat(ContentFormat),
    /// Approves hooks inside a provider (e.g. Codex).
    ApproveTool {
        tool: Agent,
        now: Millis,
    },
    /// "Put the files back" or "Yes, they are deleted".
    FolderDecision {
        project: ProjectId,
        choice: FolderChoice,
        now: Millis,
    },
    /// "Synced on this machine", on or off.
    SetFollow {
        project: ProjectId,
        follow: Follow,
        now: Millis,
    },
    RestoreVersion {
        project: ProjectId,
        file: ProjectFileId,
        n: i64,
        now: Millis,
    },
    OpenPath(String),
    RevealPath(String),
    AskSignIn,
    CancelSignIn,
    AskSignOut,
    /// The server gave the sign-in's code.
    SignInCode {
        attempt: u64,
        code: String,
        url: String,
    },
    /// This computer's sign-in, read after [`Out::ReadAccount`], [`Out::SignIn`] or
    /// [`Out::SignOut`]. `failed`: why the sign-in or sign-out didn't happen.
    AccountRead {
        generation: u64,
        read: Result<api::local::AccountAnswer, String>,
        failed: Option<String>,
    },
    /// Opens a web page.
    OpenUrl(String),
    /// At start: what this copy may update, and the version it shows.
    UpdatesReach {
        reach: Reach,
        version: String,
        now: Millis,
    },
    /// The installed command's version, as it says (`None`: not installed, or it didn't run).
    CommandVersion(Option<String>),
    /// "Check for updates", or "Try again" after a failed check.
    CheckForUpdates {
        now: Millis,
    },
    /// "Update", or "Try again" after a failed update.
    UpdateNow,
    UpdateChecked {
        generation: u64,
        /// The version offered, none, or why the list couldn't be read.
        answer: Result<Option<String>, String>,
    },
    UpdateStep {
        generation: u64,
        step: rules::update::Update,
    },
    UpdateEnded {
        generation: u64,
        end: rules::update::Update,
    },
    RelaunchFailed(String),
    /// Guided onboarding moves.
    SetOnboardingStep {
        step: OnboardingStep,
        now: Millis,
    },
    ChooseLocalOnly,
    FinishOnboarding {
        now: Millis,
    },
    SetDemoPhase(DemoPhase),
    ToggleOnboardingCli,
    /// Opens Session Detail directly on the Handover tab with picker open.
    OpenWorkHandover {
        session: SessionId,
    },
    SetWorkTab(WorkTab),
    /// Sort the active project browser.
    /// "Order" in the tab of a project's plans.
    ShowPlanOrder,
    /// "← Plans", or Escape: from a plan opened on the Plans screen back to its row.
    BackToPlans {
        now: Millis,
    },
    /// The row of this plan has the focus, or gets it.
    PlanAt(api::ProjectFileId),
    /// An arrow key in a list of plans.
    StepPlan {
        down: bool,
        now: Millis,
    },
    SetFileOrder(crate::files::FileOrder),
    TogglePlanFiles,
    ToggleCompletedSteps,
    SetProjectTab(crate::files::ProjectTab),
    SetPlansOrder(crate::plans::PlansOrder),
    /// Ticks or unticks a file to delete.
    ToggleFileSelected(ProjectFileId),
    ClearFileSelection,
    /// "Delete selected (n)", "Delete folder", "Delete permanently", "Empty deleted files",
    /// "Delete old versions": each asks first.
    AskDeleteSelected,
    AskDeleteFolder(String),
    AskPurgeFile(ProjectFileId),
    AskEmptyDeleted,
    AskPurgeVersions,
    /// The yes, or "Cancel", to what was asked.
    ConfirmFreeSpace,
    CancelFreeSpace,
    /// Project file tree & search & file creation.
    SetFilesViewMode(FilesViewMode),
    ToggleDir(String),
    SetRepoPicker(Option<crate::files::RepoPicker>),
    SetRepoQuery(String),
    ToggleProjectOptions,
    SetGithubAddress(String),
    LinkGithub,
    SetFileSearch(String),
    OpenNewFile,
    CloseNewFile,
    SetNewFilePath(String),
    SetNewFileContent(String),
    CreateNewFile {
        now: Millis,
    },
    /// Start a new plan modal and launching any saved plan in a coding provider.
    OpenNewPlan {
        project: Option<ProjectId>,
        title: Option<String>,
        now: Millis,
    },
    CloseNewPlan,
    TogglePlanProjects,
    TogglePlanSettings,
    SetNewPlanProject(ProjectId),
    SetNewPlanTitle(String),
    SetNewPlanSteps(String),
    SetNewPlanShared(bool),
    SetNewPlanProvider(Agent),
    CreateNewPlan {
        launch: bool,
        now: Millis,
    },
    StartPlanWithProvider {
        project: ProjectId,
        file_path: String,
        provider: Agent,
    },
    ReadLaunchModels(Agent),
    LaunchModelsRead {
        tool: Agent,
        generation: u64,
        result: Result<Vec<(String, String)>, Failure>,
    },
    /// The model a provider is started with from now on; `None` is the provider's own.
    SetLaunchModel {
        tool: Agent,
        model: Option<String>,
    },
    /// What is typed in a provider's model field: the name of a model no pick lists.
    TypeLaunchModel {
        tool: Agent,
        text: String,
    },
    /// The effort a provider is started with from now on; `None` is the provider's own.
    SetLaunchEffort {
        tool: Agent,
        effort: Option<rules::launch::Effort>,
    },
    /// Sidebar workspace / team switcher & native team creation.
    ToggleTeamMenu,
    ToggleInspector,
    /// A click on one of the menu bar popover's own controls.
    ChangeMenuView(crate::menu::ViewChange),
    ToggleAgentsNow,
    SetHistorySearch(String),
    SetPlansSearch(String),
    SetProjectsSearch(String),
    CloseTeamMenu,
    DismissOverlay,
    SelectTeam(Option<TeamId>),
    SelectLocalWorkspace,
    /// Repository management actions from Project → Repositories tab.
    MoveRepoProject {
        repo: RepositoryId,
        from_project: ProjectId,
        to_project: ProjectId,
        now: Millis,
    },
    /// Link an already-tracked repository on this computer directly into a project (1-click).
    LinkExistingRepo {
        repo: RepositoryId,
        from_project: Option<ProjectId>,
        to_project: ProjectId,
        now: Millis,
    },
    UnlinkRepoProject {
        repo: RepositoryId,
        now: Millis,
    },
    JoinRepoTeam {
        repo: RepositoryId,
        team: TeamId,
        now: Millis,
    },
    LeaveRepoTeam {
        repo: RepositoryId,
        now: Millis,
    },
    /// Move a plan or doc file from one project to another.
    MoveProjectFile {
        from_project: ProjectId,
        file: ProjectFileId,
        to_project: ProjectId,
        now: Millis,
    },
    /// Two-step project removal.
    AskDeleteProject(ProjectId),
    CancelDeleteProject,
    ConfirmDeleteProject {
        project: ProjectId,
        now: Millis,
    },
    /// The People screen of a team.
    OpenPeople {
        team: TeamId,
        now: Millis,
    },
    /// "Invite people…" in All workspaces, with several teams to invite to: ask which.
    AskInviteTeam,
    OpenInvite {
        team: TeamId,
        now: Millis,
    },
    ToggleInviteForm,
    SetPeopleEmail(String),
    SetPeopleRole(rules::people::InvitedRole),
    /// "Invite by email"; `id` is a fresh one, used unless this repeats a write that got no
    /// answer.
    InviteByEmail {
        id: api::InvitationId,
        now: Millis,
    },
    CreateInvitationLink {
        id: api::InvitationId,
        now: Millis,
    },
    ResendInvitation {
        invitation: api::InvitationId,
        now: Millis,
    },
    RevokeInvitation {
        invitation: api::InvitationId,
        now: Millis,
    },
    OpenCreateTeam,
    CloseCreateTeam,
    SetCreateTeamName(String),
    CreateTeam {
        now: Millis,
    },
    /// Native New Project modal (creates a project and attaches selected tracked repositories).
    OpenNewProject,
    CloseNewProject,
    SetNewProjectName(String),
    SetNewProjectQuery(String),
    SetNewProjectFilter(NewProjectRepoFilter),
    SetNewProjectTeam(Option<TeamId>),
    ToggleNewProjectRepo(RepositoryId),
    SubmitNewProject {
        project_id: ProjectId,
        now: Millis,
    },
    TrackFolderForNewProject {
        now: Millis,
    },
    /// Jump straight to Settings → Repositories.
    OpenSettingsRepositories {
        now: Millis,
    },
    OpenAddRepoForProject {
        project: ProjectId,
        now: Millis,
    },
    /// Looks for repositories again after a search that failed.
    ScanRepositories {
        now: Millis,
    },
    CloseAddRepo,
    PickFolder,
    FolderPicked(Option<String>),
    /// Get, Free or Cancel of a big file.
    PresenceAct {
        project: ProjectId,
        file: ProjectFileId,
        action: rules::project_presence::PresenceAction,
        now: Millis,
    },
    /// "Auto-download project files up to", in bytes.
    SetFetchUpTo {
        bytes: i64,
        now: Millis,
    },
    /// Add a file from this machine to the open project: open the picker.
    PickProjectFile,
    /// The file picked, or none.
    ProjectFilePicked(Option<String>),
    /// Files from this machine dropped on the open project's list.
    PutProjectFiles {
        paths: Vec<String>,
        now: Millis,
    },
    SetAddRepoFolder(String),
    ClearNewProjectFolder,
    SubmitAddRepo {
        now: Millis,
    },
    /// Settings tabs & theme.
    SetSettingsTab {
        tab: SettingsTab,
        now: Millis,
    },
    ToggleRepoAdvanced {
        repo: RepositoryId,
        now: Millis,
    },
    SetTheme(ThemeChoice),
}

/// Modal state for creating a new project and selecting which tracked repositories belong to it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct NewProjectState {
    pub open: bool,
    /// The id of the project this dialog makes, from the first time it is sent. Sent again after an
    /// error it is the same project: the core may have made it and only answered late.
    pub id: Option<ProjectId>,
    pub name: String,
    pub query: String,
    pub filter: NewProjectRepoFilter,
    pub team: Option<TeamId>,
    pub selected_repos: Vec<RepositoryId>,
    pub folder: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
}

/// Modal state for linking a local git repository or plain folder from the UI.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AddRepoState {
    pub open: bool,
    pub scanned: Load<ScanRepositoriesAnswer>,
    pub folder: String,
    pub project: Option<ProjectId>,
    pub busy: bool,
    pub error: Option<String>,
}

pub(crate) fn suggested_project_name(folder: &str) -> String {
    let base = folder
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() || rules::project::check_name(base).is_ok() {
        base.to_owned()
    } else {
        rules::project::name_from(base)
    }
}

/// Modal state for creating a new team natively from the desktop app.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct CreateTeamState {
    pub open: bool,
    pub name: String,
    pub busy: bool,
    pub error: Option<String>,
}

/// Modal state for creating a new file in an opened project.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct NewFileState {
    pub open: bool,
    pub path: String,
    pub content: String,
    pub busy: bool,
    pub error: Option<String>,
}

/// Modal state for creating and optionally starting a new plan in a coding provider.
#[derive(Clone, Debug, PartialEq)]
pub struct NewPlanState {
    pub projects_open: bool,
    pub settings_open: bool,
    pub open: bool,
    pub project: Option<ProjectId>,
    pub title: String,
    pub steps: String,
    pub shared: bool,
    pub provider: Agent,
    pub date: String,
    pub busy: bool,
    pub error: Option<String>,
}

impl Default for NewPlanState {
    fn default() -> Self {
        Self {
            projects_open: false,
            settings_open: false,
            open: false,
            project: None,
            title: String::new(),
            steps: String::new(),
            shared: false,
            provider: Agent::ClaudeCode,
            date: String::new(),
            busy: false,
            error: None,
        }
    }
}

/// The app's state.
#[derive(Clone, Debug, PartialEq)]
pub struct AppModel {
    pub connection: Connection,
    pub offset: Offset,
    pub screen: Screen,
    pub tools: Load<ToolsAnswer>,
    pub repositories: Load<RepositoriesAnswer>,
    pub boards: BTreeMap<RepositoryId, Load<Board>>,
    pub sessions_summary: Load<LocalSessionsSummary>,
    /// Every plan on this machine, as the core listed them.
    pub plans: Load<api::local::LocalPlans>,
    /// How the Plans screen groups them.
    pub plans_order: crate::plans::PlansOrder,
    pub order: Order,
    pub history_search: String,
    pub plans_search: String,
    /// The plan that the keys are at, on Plans and in a project's tab. It stays with the plan,
    /// wherever its row goes.
    pub plan_at: Option<api::ProjectFileId>,
    /// The menu or the picker of a plan, while one is open.
    pub plan_gesture: Option<crate::plans::PlanGesture>,
    /// The change of a plan's lines on its way.
    pub plan_act: crate::files::Act<crate::plans::PlanSent>,
    pub projects_search: String,
    /// The pill filter of Sessions.
    pub sessions_filter: Filter,
    /// Sessions shows only this person's sessions.
    pub person_filter: Option<Whose>,
    /// The session selected on Sessions, shown beside the list in a wide window, with its plan
    /// and files as read for it.
    pub selected: Option<WorkScreen>,
    /// The project file's card selected on Sessions, by its card id. Only one thing is
    /// selected: while this is set, [`Self::selected`] is `None` and no session shows beside
    /// the list.
    pub selected_file: Option<String>,
    /// The cards put aside, as the core last listed them, and the generation of that list.
    pub asides: (u64, Vec<api::local::CardAside>),
    /// Asides and bring-backs sent and not answered yet, by generation: they count at once.
    pub aside_sent: BTreeMap<u64, crate::cards::AsideSent>,
    /// The cards put aside are shown at the end of the list.
    pub show_aside: bool,
    pub inspector_collapsed: bool,
    /// How the person left the menu bar's popover, as read from the app's data folder at start.
    pub menu_view: crate::menu::MenuView,
    /// The one line of the app that says what an answer did, with its undo.
    pub undo: crate::undo::Undo,
    /// Answers about a team's copy sent and not answered yet.
    pub team_copy_busy: BTreeSet<RepositoryId>,
    /// Why the last answer about a repository's team copy didn't happen.
    pub team_copy_said: BTreeMap<RepositoryId, String>,
    /// The one list that moves repositories to a team.
    pub move_list: crate::moves::MoveList,
    /// The picker that links two sessions, while it is open.
    pub link_picker: Option<crate::links::LinkPicker>,
    /// What the person said about pairs of sessions, sent and not answered yet, by generation.
    pub link_sent: BTreeMap<u64, crate::links::LinkSent>,
    /// The session where the last decision that didn't happen was given, and why.
    pub link_failed: Option<(SessionId, String)>,
    pub tray: Tray,
    pub reduce_motion: bool,
    /// Whether the system lets the app notify; asked once per run ([`AppModel::ask_notifications`]).
    pub notification_access: crate::notifications::NotificationAccess,
    pub start_at_login: StartAtLogin,
    /// This computer's sign-in to the team server.
    pub account: Account,
    /// Project files on this computer.
    pub files: Files,
    /// Updates of rondun.
    pub update: AppUpdate,
    /// Guided onboarding state.
    pub onboarding_step: OnboardingStep,
    pub onboarding_return: bool,
    pub local_only_chosen: bool,
    pub ob_demo_phase: DemoPhase,
    pub ob_show_cli: bool,
    /// Active workspace filter (`All`, `Team(id)`, or `LocalOnly`).
    pub workspace_filter: WorkspaceFilter,
    pub team_menu_open: bool,
    pub agents_now_collapsed: bool,
    pub(crate) agent_team_sizes: BTreeMap<TeamId, Load<usize>>,
    /// Last error from a repository management action (Move / Unlink / Join / Leave).
    pub repo_manage_error: Option<String>,
    /// Last error moving a plan/doc between projects.
    pub file_move_error: Option<String>,
    /// Two-step inline confirmation for removing a project.
    pub confirm_delete_project: Option<ProjectId>,
    pub delete_project_busy: bool,
    pub delete_project_error: Option<String>,
    /// Settings state.
    pub settings_tab: SettingsTab,
    pub settings_repo: Option<RepositoryId>,
    pub repo_settings: BTreeMap<RepositoryId, Load<SettingsView>>,
    pub theme_choice: ThemeChoice,
    /// Modals.
    pub add_repo: AddRepoState,
    pub create_team: CreateTeamState,
    /// The People screen of a team, while it is open.
    pub people: Option<crate::people::People>,
    pub new_file: NewFileState,
    pub new_plan: NewPlanState,
    pub new_project: NewProjectState,
    pub(crate) launch_models: BTreeMap<Agent, Load<crate::launch::ModelList>>,
    /// The model and the effort picked for each provider's starts (`crate::launch`). Not
    /// saved: the app starts with every provider's own setting.
    pub launch_choices: BTreeMap<Agent, rules::launch::Choice>,
    /// What is typed in each provider's model field, as typed.
    pub launch_model_typed: BTreeMap<Agent, String>,
    /// Provider currently being approved (e.g. Codex hook trust via app-server).
    pub approving_tool: Option<Agent>,
    /// Last approval error for a provider.
    pub approve_error: Option<(Agent, String)>,
    /// Open and recent stops from the local core (`GET /v0/local/stops`).
    pub stops: Load<LocalStops>,
    /// Weekly counts and loop watches (`GET /v0/local/ledger`).
    pub ledger: Load<LocalLedger>,
    /// Loop actions in flight, by session: `None` until the core answers, then the ledger read
    /// asked after the answer. Busy until that read shows the move.
    pub loop_busy: BTreeMap<SessionId, Option<u64>>,
    pub loop_error: Option<(SessionId, String)>,
    /// A review asked for (`local_review_start`), until the core answers. One at a time.
    pub review_busy: Option<SessionId>,
    /// Why the last review asked for did not start, by session.
    pub review_error: Option<(SessionId, String)>,
    /// A grade sent: `None` until the core answers, then the ledger read asked after it.
    pub grade_busy: Option<(api::TakeoverId, Option<u64>)>,
    pub grade_error: Option<String>,
    /// Machine-level settings (`continue_with`, etc.) from `GET /v0/local/settings`.
    pub machine_settings: Load<MachineSettings>,
    pub settings_save_busy: bool,
    pub settings_save_error: Option<String>,
    /// Stops currently being acknowledged with `local_stop_notified` so polls don't double-notify.
    notifying_stops: BTreeSet<StopId>,
    /// The usage limits whose reset was notified, by session and time, so each is said once.
    pub(crate) limit_notified: BTreeSet<(SessionId, i64)>,
    pending: BTreeMap<u64, Pending>,
    /// Requests made while the core was away. The link couldn't send them, so they are sent
    /// when it is back ([`Msg::Connected`]).
    unsent: Vec<Ask>,
    next_generation: u64,
    /// The newest app clock reading.
    pub now: Millis,
    /// When the boards were last asked for, for the 5-second poll.
    pub(crate) web_plans: BTreeMap<ProjectId, crate::web_plans::Consent>,
    last_poll: Millis,
    /// When the last answer about the account came, for the minute's read
    /// ([`ACCOUNT_READ_EVERY_MS`]).
    last_account_read: Millis,
    /// The person's live feed, as the core says it.
    pub me: MeLink,
    /// "Invite people…" asked which team; shown while the team menu is open.
    pub invite_asking: bool,
}

impl AppModel {
    pub fn new(offset: Offset) -> AppModel {
        AppModel {
            connection: Connection::Connecting,
            offset,
            screen: Screen::Section(Section::Now),
            tools: Load::Idle,
            repositories: Load::Idle,
            boards: BTreeMap::new(),
            sessions_summary: Load::Idle,
            plans: Load::Idle,
            plans_order: crate::plans::PlansOrder::default(),
            order: Order::default(),
            history_search: String::new(),
            plans_search: String::new(),
            plan_at: None,
            plan_gesture: None,
            plan_act: Default::default(),
            projects_search: String::new(),
            sessions_filter: Filter::default(),
            person_filter: None,
            selected: None,
            selected_file: None,
            asides: (0, Vec::new()),
            aside_sent: BTreeMap::new(),
            show_aside: false,
            inspector_collapsed: false,
            menu_view: crate::menu::MenuView::default(),
            undo: crate::undo::Undo::Nothing,
            team_copy_busy: BTreeSet::new(),
            team_copy_said: BTreeMap::new(),
            move_list: crate::moves::MoveList::default(),
            link_picker: None,
            link_sent: BTreeMap::new(),
            link_failed: None,
            tray: Tray::default(),
            reduce_motion: false,
            notification_access: Default::default(),
            start_at_login: StartAtLogin::default(),
            account: Account::default(),
            files: Files::default(),
            update: AppUpdate::default(),
            onboarding_step: OnboardingStep::SignIn,
            onboarding_return: false,
            local_only_chosen: false,
            ob_demo_phase: DemoPhase::Working,
            ob_show_cli: false,
            workspace_filter: WorkspaceFilter::All,
            team_menu_open: false,
            agents_now_collapsed: false,
            agent_team_sizes: BTreeMap::new(),
            me: MeLink::Down,
            invite_asking: false,
            repo_manage_error: None,
            file_move_error: None,
            confirm_delete_project: None,
            delete_project_busy: false,
            delete_project_error: None,
            settings_tab: SettingsTab::General,
            settings_repo: None,
            repo_settings: BTreeMap::new(),
            theme_choice: ThemeChoice::System,
            add_repo: AddRepoState::default(),
            create_team: CreateTeamState::default(),
            people: None,
            new_file: NewFileState::default(),
            new_plan: NewPlanState::default(),
            new_project: NewProjectState::default(),
            launch_models: BTreeMap::new(),
            launch_choices: BTreeMap::new(),
            launch_model_typed: BTreeMap::new(),
            approving_tool: None,
            approve_error: None,
            stops: Load::Idle,
            ledger: Load::Idle,
            loop_busy: BTreeMap::new(),
            loop_error: None,
            review_busy: None,
            review_error: None,
            grade_busy: None,
            grade_error: None,
            machine_settings: Load::Idle,
            settings_save_busy: false,
            settings_save_error: None,
            notifying_stops: BTreeSet::new(),
            limit_notified: BTreeSet::new(),
            pending: BTreeMap::new(),
            unsent: Vec::new(),
            next_generation: 1,
            now: Millis::ZERO,
            web_plans: BTreeMap::new(),
            last_poll: Millis::ZERO,
            last_account_read: Millis::ZERO,
        }
    }

    /// Every row of every board that has data.
    pub fn rows(&self) -> Vec<Row> {
        rows_for(
            self.boards.values().filter_map(Load::data),
            self.offset,
            &self.project_names(),
            self.account.signed_in().map(|me| me.person.name.as_str()),
            self.session_links(),
        )
    }

    /// The person said this session's work went on in another one: nothing is started for it.
    fn went_on_elsewhere(&self, session: &SessionId) -> bool {
        self.session_links().is_some_and(|l| {
            l.links
                .iter()
                .any(|l| l.current && &l.from.session == session)
        })
    }

    /// The team id of a repository, whether tracked locally or discovered from a signed-in team.
    pub fn repo_team(&self, repository: &RepositoryId) -> Option<TeamId> {
        if let Some(local) = self.repositories.data().and_then(|r| {
            r.repositories
                .iter()
                .find(|x| &x.repository.id == repository)
        }) {
            return local.team.clone();
        }
        self.account.signed_in().and_then(|me| {
            me.teams
                .iter()
                .find(|t| t.repositories.iter().any(|r| &r.id == repository))
                .map(|t| t.id.clone())
        })
    }

    pub(crate) fn plan_project(&self, id: &ProjectId) -> Option<&api::project::LocalProjectView> {
        self.files
            .views_in(&self.workspace_filter)
            .find(|v| &v.project.id == id)
    }

    /// The selected team id, if the workspace filter targets a specific team.
    pub fn active_team_id(&self) -> Option<&TeamId> {
        match &self.workspace_filter {
            WorkspaceFilter::Team(id) => Some(id),
            WorkspaceFilter::All | WorkspaceFilter::LocalOnly => None,
        }
    }

    /// Rows scoped to the active workspace filter.
    pub fn filtered_rows(&self) -> Vec<Row> {
        let all = self.rows();
        match &self.workspace_filter {
            WorkspaceFilter::All => all,
            WorkspaceFilter::Team(team) => all
                .into_iter()
                .filter(|r| self.repo_team(&r.repository).as_ref() == Some(team))
                .collect(),
            WorkspaceFilter::LocalOnly => all
                .into_iter()
                .filter(|r| self.repo_team(&r.repository).is_none())
                .collect(),
        }
    }

    /// Remote/cloud/teammate provenance labels (`"Cloud"` or `"@teammate"`) for every session.
    pub fn session_provenances(&self) -> BTreeMap<SessionId, String> {
        let local_repos: std::collections::BTreeSet<&RepositoryId> = self
            .repositories
            .data()
            .map(|list| {
                list.repositories
                    .iter()
                    .map(|lr| &lr.repository.id)
                    .collect()
            })
            .unwrap_or_default();
        let my_name = self.account.signed_in().map(|me| me.person.name.as_str());
        let mut out = BTreeMap::new();
        for r in self.rows() {
            let label = match &r.session_view.person {
                Some(p) if my_name.is_some_and(|me| !p.name.is_empty() && p.name != me) => {
                    Some(format!("@{}", p.name))
                }
                _ if !local_repos.contains(&r.repository) => Some("Cloud".to_owned()),
                _ => None,
            };
            if let Some(l) = label {
                out.insert(r.session, l);
            }
        }
        out
    }

    /// The name of each repository's project, from the core's list of projects.
    pub fn project_names(&self) -> ProjectNames {
        self.files.names()
    }

    /// What project files need decided, in one sentence, when something does: Now and the menu
    /// show it.
    pub fn files_need(&self) -> Option<String> {
        self.files
            .needs_in(&self.workspace_filter)
            .into_iter()
            .find(|n| n.kind.decides())
            .map(|n| n.text)
    }

    /// The project of a repository, as the core's list of projects says.
    pub fn project_of(&self, repository: &RepositoryId) -> Option<ProjectId> {
        self.files
            .views()
            .iter()
            .find(|v| v.repositories.iter().any(|r| &r.id == repository))
            .map(|v| v.project.id.clone())
    }

    /// Where Back goes from a session opened now: the list it was opened from. A session opened
    /// from a project or from Plans goes back there, not to Sessions.
    fn work_return(&self) -> Section {
        match &self.screen {
            Screen::Section(s @ (Section::History | Section::Plans | Section::Files)) => *s,
            Screen::Work(w) => w.return_to,
            Screen::People(back) => *back,
            _ => Section::Now,
        }
    }

    /// What needs the person: the count of Sessions' Needs you group with no pill or person
    /// filter (sessions, plans to approve and project files). The number beside Sessions in
    /// the left panel and beside the menu bar icon.
    pub fn needs_you(&self) -> u32 {
        let (sessions, files) = self.needs_you_parts();
        sessions + files
    }

    /// [`Self::needs_you`] split into sessions (with plans to approve) and project files.
    pub fn needs_you_parts(&self) -> (u32, u32) {
        let rows = self.filtered_rows();
        self.session_entries(&rows)
            .iter()
            .filter(|e| e.group == crate::now::Group::NeedsYou)
            .fold((0, 0), |(s, f), e| {
                if e.row.is_some() {
                    (s + 1, f)
                } else {
                    (s, f + 1)
                }
            })
    }

    /// The tool views, as the core sent them.
    pub fn tool_views(&self) -> &[ToolView] {
        self.tools.data().map_or(&[], |t| t.tools.as_slice())
    }

    /// The folder of a repository, as the core sent it; `None` when the core doesn't know it
    /// (it sends `""`).
    pub fn folder(&self, repository: &RepositoryId) -> Option<&str> {
        self.repositories.data().and_then(|r| {
            r.repositories
                .iter()
                .find(|l| &l.repository.id == repository)
                .map(|l| l.folder.as_str())
                .filter(|f| !f.is_empty())
        })
    }

    /// Requests waiting for an answer.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// The line at the top of the window: the core is away, or it said that something the person
    /// asked for takes long ([`Msg::Working`]).
    pub fn banner(&self) -> Option<String> {
        self.connection.banner(self.offset).or_else(|| {
            self.pending.values().any(|p| p.takes_long).then(|| {
                "rondun is still working on what you asked for. If your computer asks whether \
                 rondun may read a folder, answer that first."
                    .into()
            })
        })
    }

    pub(crate) fn ask(
        &mut self,
        out: &mut Vec<Out>,
        target: Target,
        route: &str,
        values: &[&str],
        body: Option<serde_json::Value>,
    ) -> u64 {
        self.ask_query(out, target, route, values, "", body)
    }

    /// [`Self::ask`] with a query (`deleted=true`), already encoded; `""` for none.
    pub(crate) fn ask_query(
        &mut self,
        out: &mut Vec<Out>,
        target: Target,
        route: &str,
        values: &[&str],
        query: &str,
        body: Option<serde_json::Value>,
    ) -> u64 {
        let id = self.next_generation;
        self.next_generation += 1;
        let r = routes::route(route).expect("a route of the contract");
        let pending = Pending {
            target,
            takes_long: false,
        };
        self.pending.insert(id, pending);
        let mut path = routes::fill(r.path, values);
        if !query.is_empty() {
            path = format!("{path}?{query}");
        }
        let ask = Ask {
            id,
            method: r.method,
            path,
            body,
        };
        if !self.connection.may_write() {
            self.unsent.push(ask.clone());
        }
        out.push(Out::Ask(ask));
        id
    }

    /// Sends what was asked while the core was away, under the same generation, so nothing
    /// waits forever for an answer to a request that never left. A request that a newer one
    /// for the same thing replaced is dropped.
    fn send_unsent(&mut self, out: &mut Vec<Out>) {
        for ask in std::mem::take(&mut self.unsent) {
            let Some(asked) = self.pending.get(&ask.id) else {
                continue;
            };
            let mut newer = self.pending.range(ask.id + 1..);
            if newer.any(|(_, p)| p.target == asked.target) {
                self.pending.remove(&ask.id);
            } else {
                out.push(Out::Ask(ask));
            }
        }
    }

    /// A generation from the one counter, for an ask that isn't a socket request.
    fn generation(&mut self) -> u64 {
        let g = self.next_generation;
        self.next_generation += 1;
        g
    }

    /// Reads this computer's sign-in again, unless a change is in flight.
    pub fn read_account(&mut self, out: &mut Vec<Out>) {
        let g = self.generation();
        if self.account.read(g) {
            out.push(Out::ReadAccount { generation: g });
        }
    }

    /// The person's feed says one of their teams changed: the account is read again
    /// ([`Account::wake`]).
    fn wake_account(&mut self, out: &mut Vec<Out>) {
        let g = self.generation();
        if self.account.wake(g) {
            out.push(Out::ReadAccount { generation: g });
        }
    }

    /// Reads the sign-in again in the background, unless anything about it is in flight
    /// ([`Account::recheck`]).
    fn recheck_account(&mut self, out: &mut Vec<Out>) {
        let g = self.generation();
        if self.account.recheck(g) {
            out.push(Out::ReadAccount { generation: g });
        }
    }

    fn read_tools(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(out, Target::Tools, "local_tools", &[], None);
        self.tools = std::mem::take(&mut self.tools).request(g, now);
    }

    pub(crate) fn read_repositories(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(out, Target::Repositories, "local_repositories", &[], None);
        self.repositories = std::mem::take(&mut self.repositories).request(g, now);
    }

    pub(crate) fn read_projects(&mut self, out: &mut Vec<Out>, now: Millis) -> u64 {
        let g = self.ask(out, Target::Projects, "local_projects", &[], None);
        self.files.changed_since_read = false;
        self.files.projects = std::mem::take(&mut self.files.projects).request(g, now);
        g
    }

    fn read_team_links(&mut self, out: &mut Vec<Out>) {
        if let Some(project) = self.files.open.clone()
            && let Some(team) = self.files.project(&project).and_then(|v| v.team.clone())
            && self.files.github.write.is_none()
        {
            self.files.github.read = Some(self.ask(
                out,
                Target::TeamProjects(project),
                "projects",
                &[team.as_str()],
                None,
            ));
        }
    }

    fn read_files(&mut self, out: &mut Vec<Out>, project: ProjectId, now: Millis) -> u64 {
        let g = self.ask(
            out,
            Target::ProjectFiles(project.clone()),
            "local_project_files",
            &[project.as_str()],
            None,
        );
        let load = self.files.lists.remove(&project).unwrap_or_default();
        self.files.lists.insert(project, load.request(g, now));
        g
    }

    fn read_versions(&mut self, out: &mut Vec<Out>, now: Millis) -> u64 {
        let Some((project, file)) = self
            .files
            .history
            .as_ref()
            .map(|h| (h.project.clone(), h.file.clone()))
        else {
            return 0;
        };
        let g = self.ask(
            out,
            Target::FileVersions(file.clone()),
            "local_project_file_versions",
            &[project.as_str(), file.as_str()],
            None,
        );
        if let Some(h) = self.files.history.as_mut() {
            h.versions = std::mem::take(&mut h.versions).request(g, now);
        }
        // What "Delete old versions" stands on: the team server's newest version.
        self.read_server_versions(out, now);
        g
    }

    fn read_content(&mut self, out: &mut Vec<Out>, now: Millis) -> u64 {
        let Some((project, file)) = self
            .files
            .history
            .as_ref()
            .map(|h| (h.project.clone(), h.file.clone()))
        else {
            return 0;
        };
        let g = self.ask(
            out,
            Target::FileContent(file.clone()),
            "local_project_file_content",
            &[project.as_str(), file.as_str()],
            None,
        );
        if let Some(h) = self.files.history.as_mut() {
            h.content = std::mem::take(&mut h.content).request(g, now);
        }
        g
    }

    /// The team of the opened project, when it is a team's.
    fn open_team(&self) -> Option<(ProjectId, TeamId)> {
        let p = self.files.open.clone()?;
        let team = self.files.project(&p)?.team.clone()?;
        Some((p, team))
    }

    /// Reads the opened team project's deleted files from the team server, page by page.
    fn read_deleted(&mut self, out: &mut Vec<Out>, now: Millis) -> u64 {
        let Some((project, team)) = self.open_team() else {
            return 0;
        };
        let g = self.ask_query(
            out,
            Target::DeletedFiles(project.clone()),
            "project_files",
            &[team.as_str(), project.as_str()],
            "deleted=true",
            None,
        );
        let space = &mut self.files.space;
        space.pages = None;
        space.deleted = std::mem::take(&mut space.deleted).request(g, now);
        g
    }

    /// Reads the open file of a team project as the team server has it.
    fn read_server_versions(&mut self, out: &mut Vec<Out>, now: Millis) -> u64 {
        let Some((project, team)) = self.open_team() else {
            return 0;
        };
        let Some(file) = self
            .files
            .history
            .as_ref()
            .filter(|h| h.project == project)
            .map(|h| h.file.clone())
        else {
            return 0;
        };
        let g = self.ask(
            out,
            Target::ServerVersions(file.clone()),
            "project_file_versions",
            &[team.as_str(), project.as_str(), file.as_str()],
            None,
        );
        let load = match self.files.space.versions.take() {
            Some((f, l)) if f == file => l,
            _ => Load::Idle,
        };
        self.files.space.versions = Some((file, load.request(g, now)));
        g
    }

    /// Sends what the person said yes to.
    fn send_free_space(&mut self, out: &mut Vec<Out>) {
        let (Some((project, team)), true) = (
            self.files.open.clone().map(|p| {
                (
                    p.clone(),
                    self.files.project(&p).and_then(|v| v.team.clone()),
                )
            }),
            self.connection.may_write(),
        ) else {
            return;
        };
        let crate::free_space::Step::Asking(ask) = &self.files.space.step else {
            return;
        };
        let target = Target::FreeSpace(project.clone());
        let g = match (ask.clone(), team) {
            (crate::free_space::Ask::Delete { files, .. }, _) => {
                let body = api::project::LocalFilesDelete {
                    files: files
                        .into_iter()
                        .map(|(file, _, seen)| api::project::LocalFileDeleteOne { file, seen })
                        .collect(),
                };
                self.ask(
                    out,
                    target,
                    "local_project_files_delete",
                    &[project.as_str()],
                    Some(serde_json::to_value(body).expect("JSON")),
                )
            }
            (
                crate::free_space::Ask::Purge {
                    file, seen_version, ..
                },
                Some(team),
            ) => self.ask(
                out,
                target,
                "project_file_purge",
                &[team.as_str(), project.as_str(), file.as_str()],
                Some(serde_json::json!({ "seen_version": seen_version })),
            ),
            (crate::free_space::Ask::PurgeVersions { file, version, .. }, Some(team)) => self.ask(
                out,
                target,
                "project_file_purge_versions",
                &[team.as_str(), project.as_str(), file.as_str()],
                Some(serde_json::json!({ "seen_version": version })),
            ),
            (crate::free_space::Ask::Empty { seen_seq, .. }, Some(team)) => self.ask(
                out,
                target,
                "project_empty_deleted",
                &[team.as_str(), project.as_str()],
                Some(serde_json::json!({ "seen_seq": seen_seq })),
            ),
            _ => return,
        };
        self.files.space.sent(g);
    }

    /// The projects whose file lists the screens need: Files' and the open work's.
    fn wanted_lists(&self) -> Vec<ProjectId> {
        let mut want = self.files.wanted_lists();
        if let Screen::Work(w) = &self.screen
            && let Some(p) = self.repo_of(&w.session).and_then(|r| self.project_of(&r))
            && !want.contains(&p)
        {
            want.push(p);
        }
        want
    }

    /// Reads the file lists that are wanted and not already on their way.
    fn read_wanted_lists(&mut self, out: &mut Vec<Out>, now: Millis) {
        for p in self.wanted_lists() {
            if !self.files.lists.get(&p).is_some_and(Load::is_waiting) {
                self.read_files(out, p, now);
            }
        }
    }

    fn board_team(&self, repository: &RepositoryId) -> String {
        if let Some(local) = self.repositories.data().and_then(|r| {
            r.repositories
                .iter()
                .find(|x| &x.repository.id == repository)
        }) {
            if local.repository.home.known() == Some(rules::repository::Home::Machine) {
                return LOCAL_TEAM.to_owned();
            }
            if let Some(t) = &local.team {
                return t.as_str().to_owned();
            }
        }
        self.repo_team(repository)
            .map_or_else(|| LOCAL_TEAM.to_owned(), |t| t.as_str().to_owned())
    }

    /// Every repository whose board should be polled: local repos plus remote team/cloud repos
    /// not yet cloned on this machine.
    fn all_board_repositories(&self) -> Vec<RepositoryId> {
        let mut ids: Vec<RepositoryId> = self
            .repositories
            .data()
            .map(|r| {
                r.repositories
                    .iter()
                    .map(|l| l.repository.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let local_pairs: std::collections::BTreeSet<(Option<TeamId>, String)> = self
            .repositories
            .data()
            .map(|r| {
                r.repositories
                    .iter()
                    .map(|l| (l.team.clone(), l.repository.name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(me) = self.account.signed_in() {
            for t in &me.teams {
                for r in &t.repositories {
                    if !ids.contains(&r.id)
                        && !local_pairs.contains(&(Some(t.id.clone()), r.name.clone()))
                    {
                        ids.push(r.id.clone());
                    }
                }
            }
        }
        ids
    }

    fn sync_boards(&mut self, out: &mut Vec<Out>, now: Millis) {
        let ids = self.all_board_repositories();
        self.boards.retain(|k, _| ids.contains(k));
        self.refresh_agent_team_sizes(out, &ids, now);
        for r in ids {
            if !self.boards.get(&r).is_some_and(Load::is_waiting) {
                self.read_board(out, r, now);
            }
        }
    }

    fn read_board(&mut self, out: &mut Vec<Out>, repository: RepositoryId, now: Millis) {
        let team = self.board_team(&repository);
        let g = self.ask(
            out,
            Target::Board(repository.clone()),
            "board",
            &[team.as_str(), repository.as_str()],
            None,
        );
        let load = self.boards.remove(&repository).unwrap_or_default();
        self.boards.insert(repository, load.request(g, now));
    }

    fn read_takeover(&mut self, out: &mut Vec<Out>, repository: &RepositoryId, id: &TakeoverId) {
        let team = self.board_team(repository);
        self.ask(
            out,
            Target::TakeoverRead(id.clone()),
            "takeover_read",
            &[team.as_str(), repository.as_str(), id.as_str()],
            None,
        );
    }

    pub(crate) fn read_sessions_summary(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(
            out,
            Target::SessionsSummary,
            "local_sessions_summary",
            &[],
            None,
        );
        self.sessions_summary = std::mem::take(&mut self.sessions_summary).request(g, now);
    }

    pub(crate) fn read_plans(&mut self, out: &mut Vec<Out>, now: Millis) -> u64 {
        let g = self.ask(out, Target::Plans, "local_plans", &[], None);
        self.plans = std::mem::take(&mut self.plans).request(g, now);
        g
    }

    pub(crate) fn read_stops(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(out, Target::Stops, "local_stops", &[], None);
        self.stops = std::mem::take(&mut self.stops).request(g, now);
        if !self.ledger.is_waiting() {
            self.read_ledger(out, now);
        }
    }

    fn read_ledger(&mut self, out: &mut Vec<Out>, now: Millis) -> u64 {
        let g = self.ask(out, Target::Ledger, "local_ledger", &[], None);
        self.ledger = std::mem::take(&mut self.ledger).request(g, now);
        g
    }

    /// Saves the machine settings with one change, against the version this app last read.
    fn save_settings(
        &mut self,
        out: &mut Vec<Out>,
        change: impl FnOnce(&mut MachineSettingsChange),
    ) {
        if self.connection.may_write() && !self.settings_save_busy {
            let (seen_version, team_features, share_counts) = match self.machine_settings.data() {
                Some(s) => (
                    s.version,
                    s.team_features.known().unwrap_or(TeamFeatures::Off),
                    s.share_counts.known().unwrap_or(ShareCounts::Off),
                ),
                None => (0, TeamFeatures::Off, ShareCounts::Off),
            };
            self.settings_save_busy = true;
            self.settings_save_error = None;
            let mut body = MachineSettingsChange {
                seen_version,
                continue_with: self.continue_with_setting().into(),
                team_features: team_features.into(),
                share_counts: share_counts.into(),
                new_repositories: None,
                link_questions: None,
            };
            change(&mut body);
            self.ask(
                out,
                Target::MachineSettingsChange,
                "local_settings_change",
                &[],
                Some(serde_json::to_value(body).expect("JSON")),
            );
        }
    }

    /// One loop action at a time per session; busy until the core's answer and the read after.
    fn loop_act(&mut self, out: &mut Vec<Out>, session: SessionId, route: &str) {
        if !self.connection.may_write() || self.loop_busy.contains_key(&session) {
            return;
        }
        self.loop_error = None;
        self.loop_busy.insert(session.clone(), None);
        self.ask(
            out,
            Target::LoopAct(session.clone()),
            route,
            &[session.as_str()],
            None,
        );
    }

    /// The loop watch the core reports for a session, if any.
    pub fn loop_of(&self, session: &SessionId) -> Option<&api::views::LoopView> {
        self.ledger
            .data()
            .and_then(|l| l.loops.iter().find(|w| &w.session == session))
    }

    fn read_machine_settings(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(out, Target::MachineSettings, "local_settings", &[], None);
        self.machine_settings = std::mem::take(&mut self.machine_settings).request(g, now);
    }

    /// Whether the one-click Continue is offered: not in a pilot's baseline week, where stops
    /// are still counted and notified.
    pub fn offers_continue(&self) -> bool {
        self.machine_settings
            .data()
            .and_then(|s| s.pilot_phase.known())
            .is_none_or(|p| p.offers_continue())
    }

    /// The machine's configured default handover provider (`Ask` until loaded).
    pub fn continue_with_setting(&self) -> ContinueWith {
        self.machine_settings
            .data()
            .and_then(|s| s.continue_with.known())
            .unwrap_or(ContinueWith::Ask)
    }

    /// Whether rondun asks where stopped work went on; `None` from a core without the setting.
    pub fn link_questions(&self) -> Option<bool> {
        let word = self.machine_settings.data()?.link_questions.as_ref()?;
        Some(word.known().unwrap_or_default().asks())
    }

    /// The open stop for `session`, if the core currently tracks one.
    pub fn open_stop_for(&self, session: &SessionId) -> Option<&StopView> {
        self.stops.data().and_then(|list| {
            list.stops
                .iter()
                .find(|s| &s.session == session && s.state.known() == Some(StopState::Open))
        })
    }

    /// Best target provider to suggest or preselect for handing over a session whose current
    /// provider is `current`. Prefers `machine_settings.continue_with` when connected and
    /// distinct from `current`, else the first connected/waiting other provider.
    pub fn default_continue_tool(&self, current: Option<Agent>) -> Option<Agent> {
        let is_ready = |a: Agent| {
            self.tool_views().iter().any(|t| {
                t.tool.known() == Some(a)
                    && matches!(
                        t.connection.known(),
                        Some(ConnectionWord::Connected | ConnectionWord::WaitingFirstEvent)
                    )
            })
        };
        if let Some(pref) = self.continue_with_setting().agent()
            && Some(pref) != current
            && is_ready(pref)
        {
            return Some(pref);
        }
        let mut ready: Vec<Agent> = self
            .tool_views()
            .iter()
            .filter_map(|t| {
                let a = t.tool.known().filter(|a| a.can_launch())?;
                let ok = matches!(
                    t.connection.known(),
                    Some(ConnectionWord::Connected | ConnectionWord::WaitingFirstEvent)
                );
                (ok && Some(a) != current).then_some(a)
            })
            .collect();
        ready.sort_by_key(|a| a.label());
        ready.into_iter().next()
    }

    /// Calls `f` with each open session view of `session`: the session screen's, and the one
    /// selected on Sessions.
    fn each_work(&mut self, session: &SessionId, mut f: impl FnMut(&mut WorkScreen)) {
        if let Screen::Work(w) = &mut self.screen
            && &w.session == session
        {
            f(w);
        }
        if let Some(w) = &mut self.selected
            && &w.session == session
        {
            f(w);
        }
    }

    pub(crate) fn read_session_plan(
        &mut self,
        out: &mut Vec<Out>,
        session: &SessionId,
        now: Millis,
    ) {
        let g = self.ask(
            out,
            Target::SessionPlan(session.clone()),
            "local_session_plan",
            &[session.as_str()],
            None,
        );
        self.each_work(session, |w| {
            w.plan = std::mem::take(&mut w.plan).request(g, now);
        });
    }

    pub(crate) fn read_session_workspace(
        &mut self,
        out: &mut Vec<Out>,
        session: &SessionId,
        now: Millis,
    ) {
        let g = self.ask(
            out,
            Target::SessionWorkspace(session.clone()),
            "local_session_workspace",
            &[session.as_str()],
            None,
        );
        self.each_work(session, |w| {
            w.workspace = std::mem::take(&mut w.workspace).request(g, now);
        });
    }

    /// Reads the open session's plan and workspace again: both change while the session works.
    /// A read that is on its way isn't asked twice.
    pub(crate) fn read_open_work(&mut self, out: &mut Vec<Out>, now: Millis) {
        let mut open: Vec<(SessionId, bool, bool)> = Vec::new();
        if let Screen::Work(w) = &self.screen {
            open.push((
                w.session.clone(),
                !w.plan.is_waiting(),
                !w.workspace.is_waiting(),
            ));
        }
        if self.screen == Screen::Section(Section::Now)
            && let Some(w) = &self.selected
        {
            open.push((
                w.session.clone(),
                !w.plan.is_waiting(),
                !w.workspace.is_waiting(),
            ));
        }
        open.dedup_by(|a, b| a.0 == b.0);
        for (session, plan, workspace) in open {
            if plan {
                self.read_session_plan(out, &session, now);
            }
            if workspace {
                self.read_session_workspace(out, &session, now);
            }
        }
    }

    /// Looks for repositories in the usual folders. The system may be asking the person about one
    /// of them: a search under way goes on, also when the dialog was closed in between.
    fn scan_repositories(&mut self, out: &mut Vec<Out>, now: Millis) {
        if self.add_repo.scanned.is_waiting() {
            return;
        }
        let g = self.ask(
            out,
            Target::RepositoriesScan,
            "local_repositories_scan",
            &[],
            None,
        );
        self.add_repo.scanned = std::mem::take(&mut self.add_repo.scanned).request(g, now);
    }

    fn read_repo_settings(&mut self, out: &mut Vec<Out>, repo: &RepositoryId, now: Millis) {
        let Some(local) = self
            .repositories
            .data()
            .and_then(|r| r.repositories.iter().find(|l| &l.repository.id == repo))
        else {
            return;
        };
        let Some(team) = local.team.as_ref() else {
            return;
        };
        if team.as_str() == LOCAL_TEAM {
            return;
        }
        let team = team.as_str().to_owned();
        let remote = crate::props::web_id_of(local).clone();
        let g = self.ask(
            out,
            Target::RepoSettings(repo.clone()),
            "settings",
            &[team.as_str(), remote.as_str()],
            None,
        );
        let load = self.repo_settings.remove(repo).unwrap_or_default();
        self.repo_settings
            .insert(repo.clone(), load.request(g, now));
    }

    /// Live per-project `(active_writing, active_reading, active_sessions)` counts.
    pub fn project_activity(&self) -> BTreeMap<ProjectId, (u32, u32, u32)> {
        let mut counts: BTreeMap<ProjectId, (u32, u32, u32)> = BTreeMap::new();
        let all_rows = self.rows();
        let active_ids: std::collections::BTreeSet<SessionId> = all_rows
            .iter()
            .filter(|r| r.group != crate::now::Group::Ended)
            .map(|r| r.session.clone())
            .collect();
        for r in &all_rows {
            if matches!(
                r.group,
                crate::now::Group::Working | crate::now::Group::NeedsYou
            ) && let Some(pid) = self.project_of(&r.repository)
            {
                counts.entry(pid).or_default().2 += 1;
            }
        }
        if let Some(summary) = self.sessions_summary.data() {
            for s in &summary.sessions {
                if !active_ids.is_empty() && !active_ids.contains(&s.session) {
                    continue;
                }
                for p in &s.writing_projects {
                    counts.entry(p.id.clone()).or_default().0 += 1;
                }
                for p in &s.reading_projects {
                    counts.entry(p.id.clone()).or_default().1 += 1;
                }
            }
        }
        counts
    }

    /// Repositories on this machine not yet linked into `project`, for 1-click linking from the
    /// Project → Repositories tab.
    pub fn linkable_repositories_for(
        &self,
        project: &ProjectId,
    ) -> Vec<crate::files::LinkableRepoProps> {
        let mut by_repo: BTreeMap<&RepositoryId, (&ProjectId, &str)> = BTreeMap::new();
        for v in self.files.views() {
            for r in &v.repositories {
                by_repo.insert(&r.id, (&v.project.id, v.project.name.as_str()));
            }
        }
        let mut out: Vec<crate::files::LinkableRepoProps> = self
            .repositories
            .data()
            .map(|list| {
                list.repositories
                    .iter()
                    .filter(|lr| {
                        by_repo
                            .get(&lr.repository.id)
                            .is_none_or(|(pid, _)| *pid != project)
                    })
                    .map(|lr| {
                        let current = by_repo.get(&lr.repository.id).copied();
                        crate::files::LinkableRepoProps {
                            id: lr.repository.id.as_str().to_owned(),
                            name: lr.repository.name.clone(),
                            folder: lr.folder.clone(),
                            is_git: lr.is_git,
                            current_project_id: current.map(|(pid, _)| pid.as_str().to_owned()),
                            current_project_name: current.map(|(_, name)| name.to_owned()),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Unlinked repos first, then alphabetical by name.
        out.sort_by(|a, b| {
            (a.current_project_id.is_some(), a.name.as_str())
                .cmp(&(b.current_project_id.is_some(), b.name.as_str()))
        });
        out
    }

    /// Repositories on this machine not yet paired with any project.
    pub fn unlinked_repositories(&self) -> Vec<crate::files::UnlinkedRepoProps> {
        let paired: std::collections::BTreeSet<&RepositoryId> = self
            .files
            .views()
            .iter()
            .flat_map(|v| v.repositories.iter().map(|r| &r.id))
            .collect();
        self.repositories
            .data()
            .map(|r| {
                r.repositories
                    .iter()
                    .filter(|l| !paired.contains(&l.repository.id))
                    .map(|l| crate::files::UnlinkedRepoProps {
                        id: l.repository.id.as_str().to_owned(),
                        name: l.repository.name.clone(),
                        folder: l.folder.clone(),
                        is_git: l.is_git,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The active team's name for headers and the menu bar popover.
    pub fn active_team_name(&self) -> Option<String> {
        match &self.workspace_filter {
            WorkspaceFilter::LocalOnly => return Some("Local only".into()),
            WorkspaceFilter::Team(id) => {
                if let Some(me) = self.account.signed_in()
                    && let Some(t) = me.teams.iter().find(|t| &t.id == id)
                {
                    return Some(t.name.clone());
                }
            }
            WorkspaceFilter::All => {}
        }
        let me = self.account.signed_in()?;
        me.teams
            .iter()
            .find(|t| t.is_personal)
            .or_else(|| me.teams.first())
            .map(|t| t.name.clone())
    }

    /// Per-session compact plan badges (`"done/total"`) for the macOS menu bar popover.
    pub fn plan_badges(&self) -> BTreeMap<SessionId, String> {
        let mut out = BTreeMap::new();
        if let Some(summary) = self.sessions_summary.data() {
            for s in &summary.sessions {
                if let Some(p) = &s.plan {
                    let total = p.done + p.in_progress + p.pending;
                    if total > 0 {
                        out.insert(s.session.clone(), format!("{}/{total}", p.done));
                    }
                }
            }
        }
        out
    }

    /// Default coding provider for starting a new plan: prefers the first connected provider.
    pub fn default_plan_provider(&self) -> Agent {
        let ready = |a: Agent| {
            self.tool_views().iter().any(|t| {
                t.tool.known() == Some(a)
                    && matches!(
                        t.connection.known(),
                        Some(ConnectionWord::Connected | ConnectionWord::WaitingFirstEvent)
                    )
            })
        };
        for a in [
            Agent::ClaudeCode,
            Agent::Codex,
            Agent::Antigravity,
            Agent::Cursor,
        ] {
            if ready(a) {
                return a;
            }
        }
        Agent::ClaudeCode
    }

    /// Connected coding providers for launching plans (falls back to all four providers if none
    /// have reported yet so the user can always pick one).
    pub fn plan_start_providers(&self) -> Vec<(String, String)> {
        let mut connected: Vec<(String, String)> = self
            .tool_views()
            .iter()
            .filter_map(|t| {
                let a = t.tool.known().filter(|a| a.can_launch())?;
                let ready = matches!(
                    t.connection.known(),
                    Some(ConnectionWord::Connected | ConnectionWord::WaitingFirstEvent)
                );
                ready.then(|| (a.as_str().to_owned(), a.label().to_owned()))
            })
            .collect();
        if connected.is_empty() {
            connected = Agent::LAUNCHABLE
                .iter()
                .map(|a| (a.as_str().to_owned(), a.label().to_owned()))
                .collect();
        }
        connected.sort_by(|a, b| a.1.cmp(&b.1));
        connected
    }

    /// Working directory where a coding provider should launch for `project`: its first linked
    /// repository's local checkout, falling back to the project's shared files folder.
    pub fn launch_folder_for_project(&self, project: &ProjectId) -> Option<String> {
        let v = self.files.project(project)?;
        for repo in &v.repositories {
            if let Some(dir) = self.folder(&repo.id) {
                return Some(dir.to_owned());
            }
        }
        for repo in &v.repository_details {
            if let Some(dir) = repo.checkouts.first()
                && !dir.is_empty()
            {
                return Some(dir.clone());
            }
        }
        (!v.folder.is_empty()).then(|| v.folder.clone())
    }

    /// Starts `provider` on a saved plan file in `project`. CLI providers open Terminal with the
    /// launch command; Antigravity copies the prompt, opens the repo folder, and notifies.
    fn launch_plan_in_provider(
        &self,
        out: &mut Vec<Out>,
        project: &ProjectId,
        rel_path: &str,
        provider: Agent,
        work: PlanWork,
    ) {
        let Some(v) = self.files.project(project) else {
            return;
        };
        let work_folder = self
            .launch_folder_for_project(project)
            .unwrap_or_else(|| v.folder.clone());
        let is_git_launch = work_folder != v.folder
            && (v
                .repository_details
                .iter()
                .any(|r| r.is_git && r.checkouts.iter().any(|c| c == &work_folder))
                || self.repositories.data().is_some_and(|list| {
                    list.repositories
                        .iter()
                        .any(|r| r.is_git && r.folder == work_folder)
                }));
        let project_leaf = v
            .folder
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty());
        let plan_full = match (is_git_launch, project_leaf) {
            (true, Some(leaf)) => crate::files::full_path(
                &work_folder,
                &format!(".rondun/files/{leaf}/{}", rel_path.trim_start_matches('/')),
            ),
            _ => crate::files::full_path(&v.folder, rel_path),
        };
        let chosen = self.launch_args(provider);
        let waits = self.plan_waits(project, rel_path);
        let command =
            plan_start_command_for(provider, &work_folder, &plan_full, work, waits, &chosen);
        match command {
            Some(command) => {
                out.push(Out::OpenTerminal {
                    folder: work_folder,
                    command,
                });
            }
            None => {
                let prompt = plan_start_prompt_for(&plan_full, work, waits);
                out.push(Out::Copy(prompt));
                if !work_folder.is_empty() {
                    out.push(Out::OpenPath(work_folder));
                }
                out.push(Out::Notify {
                    title: format!("Plan ready for {}", provider.label()),
                    body: format!(
                        "Start prompt copied for {rel_path}. Paste it into {} to begin.",
                        provider.label()
                    ),
                    tag: crate::notifications::START_PLAN_TAG.into(),
                    action: None,
                });
            }
        }
    }

    /// Provider status strip entries for the macOS menu bar popover.
    pub fn menu_providers(&self) -> Vec<crate::menu::MenuProvider> {
        let mut out: Vec<crate::menu::MenuProvider> = self
            .tool_views()
            .iter()
            .map(|t| crate::menu::MenuProvider {
                word: t.tool.as_str().to_owned(),
                name: crate::now::agent_name(&t.tool),
                connected: matches!(
                    t.connection.known(),
                    Some(ConnectionWord::Connected | ConnectionWord::WaitingFirstEvent)
                ),
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// Asks the core for something by its route; for the model's other files.
    pub(crate) fn ask_route(
        &mut self,
        out: &mut Vec<Out>,
        target: Target,
        route: &str,
        body: Option<serde_json::Value>,
    ) -> u64 {
        self.ask(out, target, route, &[], body)
    }

    /// The one update function.
    pub fn update(&mut self, msg: Msg) -> Vec<Out> {
        let workspace = self.workspace_filter.clone();
        let linking_at = self.link_picker.is_some().then(|| self.place());
        let failed_at = self.link_failed.is_some().then(|| self.looks_at());
        let place = self.place();
        let mut out = self.update_one(msg);
        if workspace != self.workspace_filter {
            self.plans_search.clear();
            self.projects_search.clear();
        }
        self.keep_selection(&mut out);
        // Navigation can also come from the system menu while a picker is open.
        if self.screen != Screen::Section(Section::Files) || self.files.open.is_none() {
            self.files.close_repo_picker();
            self.files.from_plans = None;
        }
        if linking_at.is_some_and(|at| at != self.place()) {
            self.link_picker = None;
        }
        self.keep_plan_gesture();
        // Nobody points at a line of a screen that is gone.
        if place != self.place() {
            let now = self.now;
            self.step_undo(&mut out, UndoEvent::Point(false), now);
        }
        // Why a link failed is said until the person looks at something else.
        if failed_at.is_some_and(|at| at != self.looks_at()) {
            self.link_failed = None;
        }
        if self.add_repo.open
            && let Some(project) = &self.add_repo.project
            && (self.screen != Screen::Section(Section::Files)
                || self.files.open.as_ref() != Some(project)
                || self.files.project(project).is_none())
        {
            self.add_repo.open = false;
        }
        out
    }

    /// The place, and the session selected in Sessions.
    fn looks_at(&self) -> (Place, Option<SessionId>) {
        let selected = self.selected.as_ref().map(|w| w.session.clone());
        (self.place(), selected)
    }

    /// The kind of screen that shows, and the session of a session's own screen.
    fn place(&self) -> Place {
        let (section, session) = match &self.screen {
            Screen::Section(s) => (Some(*s), None),
            Screen::Work(w) => (None, Some(w.session.clone())),
            _ => (None, None),
        };
        (std::mem::discriminant(&self.screen), section, session)
    }

    pub(crate) fn update_one(&mut self, msg: Msg) -> Vec<Out> {
        let mut out = Vec::new();
        match msg {
            Msg::Connected {
                core_version,
                compatible,
                now,
            } => {
                self.now = now;
                if !compatible {
                    self.connection = Connection::TooOld { core_version };
                    return out;
                }
                if self.update.core_is_stale(&core_version) {
                    out.push(Out::RestartCore);
                }
                self.connection = Connection::Connected {
                    core_version,
                    since: now,
                };
                // Everything is read again: the core may have changed while we were away.
                self.read_tools(&mut out, now);
                self.read_repositories(&mut out, now);
                self.read_projects(&mut out, now);
                self.read_sessions_summary(&mut out, now);
                if !self.plans.is_waiting() {
                    self.read_plans(&mut out, now);
                }
                self.read_machine_settings(&mut out, now);
                self.read_files_settings(&mut out, now);
                self.read_transfers(&mut out, now);
                self.read_stops(&mut out, now);
                // What failed with the old connection says nothing about the links read now.
                self.link_failed = None;
                if let Some(p) = &mut self.link_picker {
                    p.failed = None;
                }
                self.read_link_choices(&mut out, now);
                // A list or history asked while the core was away was never answered.
                let lists: Vec<ProjectId> = self.files.lists.keys().cloned().collect();
                for p in lists {
                    self.read_files(&mut out, p, now);
                }
                if self.files.history.is_some() {
                    self.read_versions(&mut out, now);
                    self.read_content(&mut out, now);
                }
                let repos: Vec<RepositoryId> = self.boards.keys().cloned().collect();
                for r in repos {
                    self.read_board(&mut out, r, now);
                }
                self.read_open_work(&mut out, now);
                if matches!(self.screen, Screen::People(_)) {
                    self.read_members(&mut out, now);
                }
                self.send_unsent(&mut out);
                self.last_poll = now;
            }
            Msg::WebPlans(p, enable, id) => self.web_toggle(&mut out, p, enable, id),
            Msg::WebOpened(p, opened) => self.web_opened(&p, opened),
            Msg::Disconnected { now } => {
                self.web_plans.clear();
                self.now = now;
                // The feed comes through the core.
                self.me = MeLink::Down;
                if !matches!(self.connection, Connection::Lost { .. }) {
                    self.connection = Connection::Lost { since: now };
                }
                // Requests on the old connection will never be answered: fail them, so no
                // button stays busy forever and nothing reports success.
                let pending = std::mem::take(&mut self.pending);
                for (id, Pending { target, .. }) in pending {
                    self.settle(&mut out, id, target, Err((Failure::lost(), None)), now);
                }
                self.unsent.clear();
            }
            Msg::Answer {
                id,
                status,
                body,
                now,
            } => {
                self.now = now;
                if let Some(Pending { target, .. }) = self.pending.remove(&id) {
                    // A write of the People screen keeps how long a `rate_limited` answer says
                    // to wait: the core passes the server's body on, never its headers.
                    let retry_after = (status == 429)
                        .then(|| {
                            body.get("retry_after_ms")
                                .and_then(serde_json::Value::as_i64)
                        })
                        .flatten()
                        .map(Millis);
                    let result = if (200..300).contains(&status) {
                        Ok(body)
                    } else {
                        Err(failure(status, body))
                    };
                    match (target, result) {
                        (Target::PeopleWrite(team), Err((failure, current))) => {
                            let answer = crate::people::Answer::Refused {
                                failure,
                                retry_after,
                                current: match current {
                                    Some(Current::Invitation(i)) => Some(Box::new(i)),
                                    _ => None,
                                },
                            };
                            self.people_answered(&mut out, id, &team, answer, now);
                        }
                        (target, result) => self.settle(&mut out, id, target, result, now),
                    }
                }
            }
            Msg::Working { id, now } => {
                self.now = now;
                if let Some(asked) = self.pending.get_mut(&id) {
                    asked.takes_long = true;
                }
            }
            Msg::Event {
                repository,
                kind,
                entity,
                now,
            } => {
                self.now = now;
                if kind.known() == Some(FeedKind::Takeover)
                    && let Screen::Work(w) = &self.screen
                    && w.cont.takeover().is_some_and(|t| t.as_str() == entity)
                {
                    let id = TakeoverId::new(entity.clone());
                    self.read_takeover(&mut out, &repository, &id);
                }
                if kind.known() == Some(FeedKind::Settings) {
                    self.read_tools(&mut out, now);
                }
                // An event of the open session's repository may have moved its plan.
                let of_open_work = match (&self.screen, &self.selected) {
                    (Screen::Work(w), _) => {
                        self.repo_of(&w.session).is_none_or(|r| r == repository)
                    }
                    (Screen::Section(Section::Now), Some(w)) => {
                        self.repo_of(&w.session).is_none_or(|r| r == repository)
                    }
                    _ => false,
                };
                self.read_board(&mut out, repository, now);
                if !self.sessions_summary.is_waiting() {
                    self.read_sessions_summary(&mut out, now);
                    if !self.plans.is_waiting() {
                        self.read_plans(&mut out, now);
                    }
                }
                if !self.stops.is_waiting() {
                    self.read_stops(&mut out, now);
                }
                if of_open_work {
                    self.read_open_work(&mut out, now);
                }
            }
            Msg::Tick { now } => {
                self.now = now;
                self.update_out(&mut out, |u| u.tick(now));
                self.step_undo(&mut out, UndoEvent::Tick, now);
                self.notify_limit_resets(&mut out, now);
                self.people_tick(&mut out, now);
                // The account doesn't go through the core, so this doesn't wait for it.
                if self.account.has_token()
                    && !(self.last_account_read + Millis(ACCOUNT_READ_EVERY_MS)).is_after(now)
                {
                    self.recheck_account(&mut out);
                }
                if self.connection.may_write()
                    && !(self.last_poll + Millis(POLL_EVERY_MS)).is_after(now)
                {
                    self.last_poll = now;
                    let repos: Vec<RepositoryId> = self.boards.keys().cloned().collect();
                    for r in repos {
                        if !self.boards[&r].is_waiting() {
                            self.read_board(&mut out, r, now);
                        }
                    }
                    if !self.tools.is_waiting() {
                        self.read_tools(&mut out, now);
                    }
                    // A repository can appear after connecting (a hook in a new folder); its
                    // answer reads the boards of new ones.
                    if !self.repositories.is_waiting() {
                        self.read_repositories(&mut out, now);
                    }
                    // Its answer reads the file lists that are wanted.
                    if !self.files.projects.is_waiting() {
                        self.read_projects(&mut out, now);
                    }
                    if !self.sessions_summary.is_waiting() {
                        self.read_sessions_summary(&mut out, now);
                        if !self.plans.is_waiting() {
                            self.read_plans(&mut out, now);
                        }
                    }
                    if !self.stops.is_waiting() {
                        self.read_stops(&mut out, now);
                    }
                    for p in self.web_plans.keys().cloned().collect::<Vec<_>>() {
                        self.web_poll(&mut out, &p, true);
                    }
                    self.poll_transfers(&mut out, now);
                    self.read_open_work(&mut out, now);
                    if let Screen::Work(w) = &self.screen
                        && let Continue::Waiting { takeover, .. } = &w.cont
                    {
                        let (repo, id) = (self.repo_of(&w.session), takeover.id.clone());
                        if let Some(repo) = repo {
                            self.read_takeover(&mut out, &repo, &id);
                        }
                    }
                }
            }
            Msg::WindowActivated { now } => {
                self.now = now;
                self.recheck_account(&mut out);
            }
            Msg::MeReady { now } => {
                self.now = now;
                self.me = MeLink::Live;
                // Whatever changed while the stream was closed is read now.
                self.wake_account(&mut out);
                self.wake_people(&mut out, None, now);
            }
            Msg::MeTeam { team, now } => {
                self.now = now;
                self.wake_account(&mut out);
                self.wake_people(&mut out, Some(&team), now);
            }
            Msg::MeDown { now } => {
                self.now = now;
                self.me = MeLink::Down;
            }
            Msg::LookForTools { now } => {
                // "Look again" in the first steps reads the tools and stays there; anywhere
                // else it shows Providers.
                if self.screen != Screen::Welcome {
                    self.onboarding_return = false;
                    self.screen = Screen::Section(Section::Tools);
                }
                self.read_tools(&mut out, now);
            }
            Msg::Show { section, now } => {
                self.team_menu_open = false;
                self.onboarding_return = false;
                self.people = None;
                self.screen = Screen::Section(section);
                if section == Section::Tools && !self.tools.is_waiting() {
                    self.read_tools(&mut out, now);
                }
                if section == Section::Plans && !self.plans.is_waiting() {
                    self.read_plans(&mut out, now);
                }
                if matches!(section, Section::Tools | Section::Settings) {
                    // A sign-in made with the command shows when Providers or Settings opens.
                    self.read_account(&mut out);
                }
                if section == Section::Settings && !self.machine_settings.is_waiting() {
                    self.read_machine_settings(&mut out, now);
                }
                if section == Section::Settings {
                    self.read_files_settings(&mut out, now);
                }
                if section == Section::Settings {
                    self.settings_repo = None;
                }
                if section == Section::Files {
                    self.read_transfers(&mut out, now);
                    // The tab shows every project; a project opened before is closed.
                    self.files.select_project(None);
                    self.files.history = None;
                    self.files.search.clear();
                    if !self.files.projects.is_waiting() {
                        self.read_projects(&mut out, now);
                    }
                } else if let Some(h) = self.files.history.as_mut() {
                    h.full_screen = false;
                }
            }
            Msg::Connect { tool, now } => {
                self.onboarding_return = self.screen == Screen::Welcome;
                self.open_review(&mut out, tool, SetupChange::Connect, None, now);
            }
            Msg::Disconnect { tool, now } => {
                self.onboarding_return = self.screen == Screen::Welcome;
                self.open_review(&mut out, tool, SetupChange::Disconnect, None, now);
            }
            Msg::SetScope { folder, now } => {
                let open = match &self.screen {
                    Screen::Review(r) => r
                        .preview()
                        .and_then(|p| Some((p.tool.known()?, p.change.known()?))),
                    _ => None,
                };
                if let Some((tool, change)) = open {
                    self.open_review(&mut out, tool, change, folder, now);
                }
            }
            Msg::Apply { now: _ } => {
                if let Screen::Review(r) = &self.screen
                    && r.may_apply()
                    && self.connection.may_write()
                {
                    let p = r.preview().expect("a preview to apply").clone();
                    let body = SetupApply {
                        change: p.change.known().unwrap_or(SetupChange::Connect).into(),
                        folder: p.folder.clone(),
                        seen_sha256: p.file_sha256.clone(),
                    };
                    let g = self.ask(
                        &mut out,
                        Target::Apply,
                        "local_tool_apply",
                        &[p.tool.as_str()],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                    self.move_review(ReviewMove::Apply { generation: g });
                }
            }
            Msg::CancelReview => {
                if self.onboarding_return {
                    self.onboarding_return = false;
                    self.screen = Screen::Welcome;
                } else {
                    self.screen = Screen::Section(Section::Tools);
                }
            }
            Msg::OpenWork { session } => {
                let return_to = self.work_return();
                let sid = session.clone();
                self.screen = Screen::Work(WorkScreen {
                    session,
                    cont: Continue::Closed,
                    tab: WorkTab::Plan,
                    return_to,
                    plan: Load::Idle,
                    workspace: Load::Idle,
                });
                let now = self.now;
                self.read_wanted_lists(&mut out, now);
                self.read_session_plan(&mut out, &sid, now);
                self.read_session_workspace(&mut out, &sid, now);
            }
            // The person linked it to the session its work went on in: an old notification only
            // shows it.
            Msg::OpenWorkHandover { session } | Msg::QuickContinue { session, .. }
                if self.went_on_elsewhere(&session) =>
            {
                return self.update_one(Msg::OpenWork { session });
            }
            Msg::OpenWorkHandover { session } => {
                let return_to = self.work_return();
                let current = self
                    .rows()
                    .into_iter()
                    .find(|r| r.session == session)
                    .and_then(|r| r.excluded_provider(self.now));
                let preselected = self.default_continue_tool(current);
                let sid = session.clone();
                self.screen = Screen::Work(WorkScreen {
                    session,
                    cont: Continue::Picking { tool: preselected },
                    tab: WorkTab::Handover,
                    return_to,
                    plan: Load::Idle,
                    workspace: Load::Idle,
                });
                let now = self.now;
                self.read_wanted_lists(&mut out, now);
                self.read_session_plan(&mut out, &sid, now);
                self.read_session_workspace(&mut out, &sid, now);
            }
            Msg::SetWorkTab(tab) => {
                let preselected = if tab == WorkTab::Handover {
                    if let Screen::Work(w) = &self.screen {
                        let current = self
                            .rows()
                            .into_iter()
                            .find(|r| r.session == w.session)
                            .and_then(|r| r.excluded_provider(self.now));
                        self.default_continue_tool(current)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Screen::Work(w) = &mut self.screen {
                    w.tab = tab;
                    if tab == WorkTab::Handover
                        && matches!(w.cont, Continue::Closed | Continue::Cancelled { .. })
                    {
                        w.cont = Continue::Picking { tool: preselected };
                    }
                }
            }
            Msg::Back => {
                if self.screen == Screen::Section(Section::Files) && self.files.open.is_some() {
                    self.files.select_project(None);
                    self.files.history = None;
                    self.files.search.clear();
                    return out;
                }
                self.screen = Screen::Section(match &self.screen {
                    Screen::Review(_) | Screen::FirstSteps { .. } => Section::Tools,
                    Screen::Work(w) => w.return_to,
                    Screen::People(back) => {
                        let back = *back;
                        self.people = None;
                        back
                    }
                    _ => Section::Now,
                });
            }
            Msg::OpenContinue => {
                let preselected = if let Screen::Work(w) = &self.screen {
                    let current = self
                        .rows()
                        .into_iter()
                        .find(|r| r.session == w.session)
                        .and_then(|r| r.excluded_provider(self.now));
                    self.default_continue_tool(current)
                } else {
                    None
                };
                if let Screen::Work(w) = &mut self.screen {
                    w.tab = WorkTab::Handover;
                }
                self.move_continue(ContinueMove::Open);
                if let Some(tool) = preselected
                    && let Screen::Work(w) = &self.screen
                    && matches!(w.cont, Continue::Picking { tool: None })
                {
                    self.move_continue(ContinueMove::Pick(tool));
                }
            }
            Msg::PickTool(tool) => self.move_continue(ContinueMove::Pick(tool)),
            Msg::Continue { takeover, now: _ } => self.start_continue(&mut out, takeover),
            // The baseline week offers no one-click Continue, even from an old button.
            Msg::StartLocalContinue { .. } | Msg::QuickContinue { .. }
                if !self.offers_continue() => {}
            Msg::StartLocalContinue { now } => {
                self.now = now;
                self.start_local_continue(&mut out, None, now);
            }
            Msg::QuickContinue { session, tool, now } => {
                self.now = now;
                let already_open = matches!(&self.screen, Screen::Work(w) if w.session == session);
                if !already_open {
                    let return_to = self.work_return();
                    let current = self
                        .rows()
                        .into_iter()
                        .find(|r| r.session == session)
                        .and_then(|r| r.excluded_provider(self.now));
                    let preselected = tool.or_else(|| self.default_continue_tool(current));
                    let sid = session.clone();
                    self.screen = Screen::Work(WorkScreen {
                        session,
                        cont: Continue::Picking { tool: preselected },
                        tab: WorkTab::Handover,
                        return_to,
                        plan: Load::Idle,
                        workspace: Load::Idle,
                    });
                    self.read_wanted_lists(&mut out, now);
                    self.read_session_plan(&mut out, &sid, now);
                    self.read_session_workspace(&mut out, &sid, now);
                } else if let Screen::Work(w) = &mut self.screen {
                    w.tab = WorkTab::Handover;
                    if let Some(t) = tool {
                        w.cont = Continue::Picking { tool: Some(t) };
                    }
                }
                if let Some(t) = tool {
                    self.start_local_continue(&mut out, Some(t), now);
                }
            }
            Msg::AskReview { session, tool, now } => {
                self.now = now;
                if self.connection.may_write() && self.review_busy.is_none() {
                    self.review_error = None;
                    self.review_busy = Some(session.clone());
                    let body = LocalReviewStart {
                        session: session.clone(),
                        with: tool.into(),
                    };
                    self.ask(
                        &mut out,
                        Target::ReviewStart(session),
                        "local_review_start",
                        &[],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                }
            }
            Msg::TerminalOpened => {
                self.move_continue(ContinueMove::TerminalOpened);
            }
            Msg::SetShareCounts { on, now } => {
                self.now = now;
                if self.machine_settings.data().is_none() {
                    return out;
                }
                let share = if on {
                    ShareCounts::On
                } else {
                    ShareCounts::Off
                };
                self.save_settings(&mut out, |s| s.share_counts = share.into());
            }
            Msg::SetContinueWith { choice, now } => {
                self.now = now;
                self.save_settings(&mut out, |s| s.continue_with = choice.into());
            }
            Msg::DismissStop { stop, now } => {
                self.now = now;
                if self.connection.may_write() {
                    self.ask(
                        &mut out,
                        Target::StopDrop(stop.clone()),
                        "local_stop_drop",
                        &[stop.as_str()],
                        None,
                    );
                }
            }
            Msg::PauseAndSave { session, now } => {
                self.now = now;
                self.loop_act(&mut out, session, "local_session_pause_and_save");
            }
            Msg::DismissLoop { session, now } => {
                self.now = now;
                self.loop_act(&mut out, session, "local_loop_dismiss");
            }
            Msg::GradeRestatement {
                takeover,
                grade,
                now,
            } => {
                self.now = now;
                if self.connection.may_write() && self.grade_busy.is_none() {
                    self.grade_error = None;
                    self.grade_busy = Some((takeover.clone(), None));
                    self.ask(
                        &mut out,
                        Target::Grade(takeover.clone()),
                        "local_takeover_grade",
                        &[takeover.as_str()],
                        Some(serde_json::json!({ "grade": grade.as_str() })),
                    );
                }
            }
            Msg::ReportToOwner => out.push(Out::OpenUrl(crate::saved::REPORT_MAIL.into())),
            Msg::OpenTerminal => {
                if let Screen::Work(w) = &self.screen {
                    match &w.cont {
                        Continue::Waiting { tool, takeover, .. } => {
                            let folder = self
                                .repo_of(&w.session)
                                .and_then(|r| self.folder(&r).map(str::to_owned))
                                .unwrap_or_else(|| "~".into());
                            out.push(Out::OpenTerminal {
                                folder,
                                command: continue_command(
                                    &takeover.item,
                                    *tool,
                                    &self.launch_choice(*tool),
                                ),
                            });
                            self.move_continue(ContinueMove::TerminalOpened);
                        }
                        Continue::Launched { script, folder, .. } => {
                            out.push(Out::OpenTerminal {
                                folder: folder.clone(),
                                command: launch_script_command(script),
                            });
                            self.move_continue(ContinueMove::TerminalOpened);
                        }
                        _ => {}
                    }
                }
            }
            Msg::CancelContinue { now: _ } => {
                if let Screen::Work(w) = &self.screen {
                    match &w.cont {
                        Continue::Picking { .. }
                        | Continue::Launched { .. }
                        | Continue::Failed { .. } => {
                            self.move_continue(ContinueMove::Close);
                        }
                        Continue::Waiting { takeover, .. } => {
                            if let Some(repo) = self.repo_of(&w.session) {
                                let team = self.board_team(&repo);
                                let id = takeover.id.clone();
                                let g = self.ask(
                                    &mut out,
                                    Target::Cancel,
                                    "takeover_cancel",
                                    &[team.as_str(), repo.as_str(), id.as_str()],
                                    None,
                                );
                                self.move_continue(ContinueMove::Cancel { generation: g });
                            }
                        }
                        _ => {}
                    }
                }
            }
            Msg::Copy(text) => out.push(Out::Copy(text)),
            Msg::SetOrder(order) => self.order = order,
            Msg::SetSessionsFilter(f) => self.sessions_filter = f,
            Msg::FilterPerson(p) => {
                self.person_filter = p;
                self.screen = Screen::Section(Section::Now);
            }
            Msg::SelectSession(session) => self.select_session(&mut out, session),
            Msg::SelectCard(id) => self.select_card(&mut out, id),
            Msg::PutAside {
                card,
                subject,
                mark,
                title,
                until,
                now,
            } => {
                self.now = now;
                self.put_aside(&mut out, (card, subject, mark), title, until, now);
            }
            Msg::BringBack { card, subject, now } => {
                self.now = now;
                self.bring_back(&mut out, card, subject);
            }
            Msg::ShowAside(on) => self.show_aside = on,
            Msg::OpenLinks { session, now } => {
                self.now = now;
                self.open_links(&mut out, session, now);
            }
            Msg::CloseLinks => self.link_picker = None,
            Msg::SetLinkSearch(text) => self.search_links(text),
            Msg::PickLink(pick) => self.pick_link(pick),
            Msg::StepLink { down } => self.step_link(down),
            Msg::PickLinkPlan(file) => {
                if let Some(p) = &mut self.link_picker {
                    p.plan = Some(file);
                }
            }
            Msg::SendLink => self.send_picked_link(&mut out),
            Msg::DecideLink { on, decision } => self.decide_link(&mut out, on, decision),
            Msg::DismissLinks(session) => self.dismiss_links(&mut out, &session),
            Msg::HoldShare { project, team, now } => {
                self.now = now;
                self.hold_share(&mut out, project, team, now);
            }
            Msg::HoldResolve {
                project,
                copy,
                answer,
                now,
            } => {
                self.now = now;
                self.hold_resolve(&mut out, project, copy, answer, now);
            }
            Msg::HoldTeamCopy {
                repository,
                answer,
                team,
                now,
            } => {
                self.now = now;
                self.hold_team_copy(&mut out, repository, answer, team, now);
            }
            Msg::SetNewRepositories { choice, now } => {
                self.now = now;
                if self.account.signed_in().is_some() && self.machine_settings.data().is_some() {
                    self.save_settings(&mut out, |s| s.new_repositories = Some(choice.into()));
                }
            }
            Msg::SetLinkQuestions { on, now } => {
                self.now = now;
                // An older core has no such setting and refuses a change that names it.
                if self.link_questions().is_some() {
                    let choice = if on {
                        LinkQuestions::On
                    } else {
                        LinkQuestions::Off
                    };
                    self.save_settings(&mut out, |s| s.link_questions = Some(choice.into()));
                }
            }
            Msg::OpenMoveList => {
                self.team_menu_open = false;
                self.open_move_list();
            }
            Msg::CloseMoveList => self.move_list.open = false,
            Msg::SetMoveTeam(team) => self.set_move_team(team),
            Msg::ToggleMoveRepo(repository) => self.toggle_move_repo(repository),
            Msg::SetMoveHistory(history) => {
                if self.move_list.sent.is_none() {
                    self.move_list.history = history;
                }
            }
            Msg::HoldMove { now } => {
                self.now = now;
                self.hold_move(&mut out, now);
            }
            Msg::Undo { now } => {
                self.now = now;
                self.step_undo(&mut out, UndoEvent::Undo, now);
            }
            Msg::PointUndoLine { on, now } => {
                self.now = now;
                self.step_undo(&mut out, UndoEvent::Point(on), now);
            }
            Msg::CloseUndoLine { now } => {
                self.now = now;
                self.step_undo(&mut out, UndoEvent::Close, now);
            }
            Msg::OpenPlanMenu { plan, now } => self.open_plan_menu(plan, now),
            Msg::OpenPlanPicker { plan, pick, now } => {
                self.open_plan_picker(&mut out, plan, pick, now)
            }
            Msg::StepPlanGesture { down } => self.step_plan_gesture(down),
            Msg::SetPlanPickSearch(text) => self.search_plan_picker(text),
            Msg::PickPerson { open } => self.pick_person(open),
            Msg::PickPlanWho(who) => self.pick_who(who),
            Msg::SetPlanPickWhat(what) => self.pick_what(what),
            Msg::ChangePlan { plan, ask, now } => {
                self.now = now;
                self.change_plan(&mut out, plan, ask, now);
            }
            Msg::SessionsKey { key, typing, now } => {
                self.now = now;
                self.sessions_key(&mut out, key, typing, now);
            }
            Msg::TrayChanged(tray) => self.tray = tray,
            Msg::ReduceMotion(on) => self.reduce_motion = on,
            Msg::NotificationAccess(answer) => self.notification_access.answer(answer),
            Msg::UpdatesReach {
                reach,
                version,
                now,
            } => self.update_out(&mut out, |u| u.set_reach(reach, version, now)),
            Msg::CommandVersion(version) => {
                self.update.set_command(version);
                self.restart_core_if_stale(&mut out);
            }
            Msg::CheckForUpdates { now } => self.update_out(&mut out, |u| u.check(now)),
            Msg::UpdateNow => self.update_out(&mut out, AppUpdate::update),
            Msg::UpdateChecked { generation, answer } => self.update.checked(generation, answer),
            Msg::UpdateStep { generation, step } => self.update.step(generation, step),
            Msg::UpdateEnded { generation, end } => {
                self.update_out(&mut out, |u| u.ended(generation, end));
                self.restart_core_if_stale(&mut out);
            }
            Msg::RelaunchFailed(why) => self.update.relaunch_failed(why),
            Msg::AskStartAtLogin(to) => {
                let (next, write) = std::mem::take(&mut self.start_at_login).ask(to);
                self.start_at_login = next;
                if write {
                    out.push(Out::SetStartAtLogin(to));
                }
            }
            Msg::StartAtLoginRead { on, write_error } => {
                self.start_at_login =
                    std::mem::take(&mut self.start_at_login).read(on, write_error);
            }
            Msg::FilesChanged { project, now } => {
                self.now = now;
                if self.files.projects.is_waiting() {
                    self.files.changed_since_read = true;
                } else {
                    self.read_projects(&mut out, now);
                }
                if self.files.lists.contains_key(&project) {
                    self.read_files(&mut out, project.clone(), now);
                }
                if self
                    .files
                    .history
                    .as_ref()
                    .is_some_and(|h| h.project == project)
                {
                    // The open file's text changes with its history: read both.
                    self.read_versions(&mut out, now);
                    self.read_content(&mut out, now);
                }
                // A plan is a project file: the list of plans and the open session's plan
                // may have changed with it.
                if !self.plans.is_waiting() {
                    self.read_plans(&mut out, now);
                }
                self.read_open_work(&mut out, now);
            }
            Msg::OpenProject { project, now } => {
                self.screen = Screen::Section(Section::Files);
                self.files.history = None;
                self.files.from_plans = None;
                if self.files.open.as_ref() != Some(&project) {
                    self.files.tab = if self.project_has_plan(&project, None) {
                        crate::files::ProjectTab::Plans
                    } else {
                        crate::files::ProjectTab::Docs
                    };
                    self.files.space = crate::free_space::Space::of(project.clone());
                    if self.files.view_mode == FilesViewMode::Deleted {
                        self.files.view_mode = FilesViewMode::Tree;
                    }
                }
                self.files.select_project(Some(project.clone()));
                self.read_team_links(&mut out);
                self.file_move_error = None;
                self.confirm_delete_project = None;
                self.delete_project_error = None;
                self.read_files(&mut out, project, now);
            }
            Msg::OpenFileHistory { project, file, now } => {
                self.files.browser.completed = false;
                if !self
                    .files
                    .history
                    .as_ref()
                    .is_some_and(|h| h.project == project && h.file == file)
                {
                    self.files.history = Some(FileHistory {
                        project,
                        file,
                        versions: Load::Idle,
                        content: Load::Idle,
                        tab: InspectorTab::Content,
                        format: ContentFormat::Rendered,
                        full_screen: false,
                        restore: Act::Idle,
                    });
                    self.read_versions(&mut out, now);
                    self.read_content(&mut out, now);
                }
            }
            Msg::OpenPlanFile { project, file, now } => {
                self.files.tab = if self.project_has_plan(&project, Some(&file)) {
                    crate::files::ProjectTab::Plans
                } else {
                    crate::files::ProjectTab::Docs
                };
                self.files.browser.completed = false;
                let from_plans = self.screen == Screen::Section(Section::Plans);
                self.screen = Screen::Section(Section::Files);
                self.files.select_project(Some(project.clone()));
                if from_plans {
                    self.files.from_plans = Some(file.clone());
                }
                self.plan_at = Some(file.clone());
                self.read_team_links(&mut out);
                self.file_move_error = None;
                self.confirm_delete_project = None;
                self.delete_project_error = None;
                self.read_files(&mut out, project.clone(), now);
                self.files.history = Some(FileHistory {
                    project,
                    file,
                    versions: Load::Idle,
                    content: Load::Idle,
                    tab: InspectorTab::Content,
                    format: ContentFormat::Rendered,
                    full_screen: false,
                    restore: Act::Idle,
                });
                self.read_versions(&mut out, now);
                self.read_content(&mut out, now);
            }
            Msg::OpenFileFullScreen { project, file, now } => {
                if let Some(h) = self
                    .files
                    .history
                    .as_mut()
                    .filter(|h| h.project == project && h.file == file)
                {
                    h.full_screen = true;
                } else {
                    self.files.history = Some(FileHistory {
                        project,
                        file,
                        versions: Load::Idle,
                        content: Load::Idle,
                        tab: InspectorTab::Content,
                        format: ContentFormat::Rendered,
                        full_screen: true,
                        restore: Act::Idle,
                    });
                    self.read_versions(&mut out, now);
                    self.read_content(&mut out, now);
                }
            }
            Msg::SetFileFullScreen(full) => {
                if let Some(h) = self.files.history.as_mut() {
                    h.full_screen = full;
                }
            }
            Msg::SetInspectorTab(tab) => {
                if let Some(h) = self.files.history.as_mut() {
                    h.tab = tab;
                }
            }
            Msg::SetContentFormat(format) => {
                if let Some(h) = self.files.history.as_mut() {
                    h.format = format;
                }
            }
            Msg::ApproveTool { tool, now: _ } => {
                if self.connection.may_write() && self.approving_tool.is_none() {
                    self.approving_tool = Some(tool);
                    if self.approve_error.as_ref().is_some_and(|(a, _)| *a == tool) {
                        self.approve_error = None;
                    }
                    self.ask(
                        &mut out,
                        Target::ApproveTool(tool),
                        "local_tool_approve",
                        &[tool.as_str()],
                        None,
                    );
                }
            }
            Msg::FolderDecision {
                project,
                choice,
                now: _,
            } => {
                let seen = self.files.project(&project).and_then(|v| {
                    crate::files::folder_choices(v)
                        .iter()
                        .any(|(c, _)| *c == choice)
                        .then_some(v.folder_state.known())
                        .flatten()
                });
                if let Some(seen) = seen {
                    let body = FolderDecision {
                        decision: choice.into(),
                        seen: seen.into(),
                    };
                    self.press(
                        &mut out,
                        project,
                        Button::Folder,
                        ProjectAsk::Folder(choice),
                        "local_project_folder",
                        serde_json::to_value(body).expect("JSON"),
                    );
                }
            }
            Msg::SetFollow {
                project,
                follow,
                now: _,
            } => {
                if self.files.project(&project).is_some() {
                    let body = FollowSet {
                        follow: follow.into(),
                    };
                    self.press(
                        &mut out,
                        project,
                        Button::Follow,
                        ProjectAsk::Follow(follow),
                        "local_project_follow",
                        serde_json::to_value(body).expect("JSON"),
                    );
                }
            }
            Msg::RestoreVersion {
                project,
                file,
                n,
                now: _,
            } => {
                let seen = self.files.history.as_ref().and_then(|h| {
                    (h.file == file && h.project == project && !h.restore.busy()).then(|| {
                        h.versions
                            .data()
                            .map(|d| d.file.seen.clone())
                            .unwrap_or_else(|| {
                                self.files
                                    .files(&project)
                                    .iter()
                                    .find(|f| f.id == file)
                                    .and_then(|f| f.seen.clone())
                            })
                    })
                });
                if let Some(seen) = seen
                    && self.connection.may_write()
                {
                    let body = LocalFileRestore { n, seen };
                    let g = self.ask(
                        &mut out,
                        Target::Restore(file.clone()),
                        "local_project_file_restore",
                        &[project.as_str(), file.as_str()],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                    if let Some(h) = self.files.history.as_mut() {
                        h.restore = std::mem::take(&mut h.restore).step(ActMove::Send {
                            ask: n,
                            generation: g,
                        });
                    }
                }
            }
            Msg::OpenPath(path) => out.push(Out::OpenPath(path)),
            Msg::RevealPath(path) => out.push(Out::RevealPath(path)),
            Msg::AskSignIn => {
                let g = self.generation();
                if self.account.sign_in(g) {
                    out.push(Out::SignIn { attempt: g });
                }
            }
            Msg::CancelSignIn => {
                let g = self.generation();
                if let Some(attempt) = self.account.cancel(g) {
                    out.push(Out::StopSignIn { attempt });
                    out.push(Out::ReadAccount { generation: g });
                }
            }
            Msg::AskSignOut => {
                self.web_plans.clear();
                let g = self.generation();
                if self.account.sign_out(g) {
                    out.push(Out::SignOut { generation: g });
                }
            }
            Msg::SignInCode { attempt, code, url } => {
                if let Some(url) = self.account.code(attempt, Code { code, url }) {
                    out.push(Out::OpenUrl(url));
                }
            }
            Msg::AccountRead {
                generation,
                read,
                failed,
            } => {
                let was_signed_in = self.account.signed_in().is_some();
                self.account.answered(generation, read, failed);
                if self.account.signed_in().is_none() {
                    self.agent_team_sizes.clear();
                }
                self.last_account_read = self.now;
                if self.account.read_again() {
                    self.recheck_account(&mut out);
                }
                // The filter names a team of the sign-in. After a sign-out, or once the person
                // is no longer in that team, it would hide every row under a header that names
                // no team: show everything again.
                if let WorkspaceFilter::Team(team) = &self.workspace_filter
                    && self.account.lacks_team(team)
                {
                    self.workspace_filter = WorkspaceFilter::All;
                }
                if self
                    .people
                    .as_ref()
                    .is_some_and(|p| self.account.lacks_team(&p.team))
                {
                    self.people = None;
                    if let Screen::People(back) = self.screen {
                        self.screen = Screen::Section(back);
                    }
                }
                if self.account.signed_in().is_some() {
                    if self.connection.may_write() {
                        let now = self.now;
                        self.sync_boards(&mut out, now);
                    }
                    if !was_signed_in
                        && self.screen == Screen::Welcome
                        && self.onboarding_step == OnboardingStep::SignIn
                    {
                        self.onboarding_step = OnboardingStep::Providers;
                        let now = self.now;
                        self.read_tools(&mut out, now);
                    }
                }
            }
            Msg::OpenUrl(url) => out.push(Out::OpenUrl(url)),
            Msg::SetOnboardingStep { step, now } => {
                self.onboarding_step = step;
                if step == OnboardingStep::Providers && !self.tools.is_waiting() {
                    self.read_tools(&mut out, now);
                }
            }
            Msg::ChooseLocalOnly => {
                self.local_only_chosen = true;
                self.onboarding_step = OnboardingStep::Providers;
            }
            Msg::FinishOnboarding { now } => {
                self.local_only_chosen = true;
                self.onboarding_return = false;
                self.screen = Screen::Section(Section::Now);
                if !self.files.projects.is_waiting() {
                    self.read_projects(&mut out, now);
                }
                if !self.repositories.is_waiting() {
                    self.read_repositories(&mut out, now);
                }
            }
            Msg::SetDemoPhase(phase) => self.ob_demo_phase = phase,
            Msg::ToggleOnboardingCli => self.ob_show_cli = !self.ob_show_cli,
            Msg::SetFileOrder(order) => {
                if self.files.tab == crate::files::ProjectTab::Plans {
                    self.files.browser.plans = Some(order);
                } else {
                    self.files.browser.documents = order;
                }
            }
            Msg::ShowPlanOrder => self.files.browser.plans = None,
            Msg::BackToPlans { now } => {
                self.plan_at = self.files.from_plans.take().or(self.plan_at.take());
                let section = Section::Plans;
                out.extend(self.update_one(Msg::Show { section, now }));
            }
            Msg::PlanAt(file) => self.plan_at = Some(file),
            Msg::StepPlan { down, now } => self.step_plan(down, now),
            Msg::TogglePlanFiles => {
                self.files.browser.reveal_plans = !self.files.browser.reveal_plans;
                if !self.files.browser.reveal_plans && !self.files.space.busy() {
                    self.files.space.selected.clear();
                }
            }
            Msg::ToggleCompletedSteps => {
                self.files.browser.completed = !self.files.browser.completed
            }
            Msg::SetProjectTab(tab) => {
                if tab == crate::files::ProjectTab::Plans && !self.plans.is_waiting() {
                    self.read_plans(&mut out, self.now);
                }
                self.files.tab = tab;
                self.files.close_repo_picker();
                if tab == crate::files::ProjectTab::Repositories {
                    self.read_team_links(&mut out);
                }
            }
            Msg::SetRepoPicker(None) => self.files.close_repo_picker(),
            Msg::SetRepoPicker(Some(tab)) => {
                if self.screen == Screen::Section(Section::Files)
                    && self.files.open.is_some()
                    && !self.new_project.open
                    && !self.add_repo.open
                    && !self.new_plan.open
                {
                    self.files.repo_picker = Some(tab);
                }
            }
            Msg::SetRepoQuery(query) => self.files.repo_query = query,
            Msg::ToggleProjectOptions => self.files.project_options = !self.files.project_options,
            Msg::SetGithubAddress(value) => {
                if self.files.github.write.is_none() {
                    self.files.github.address = value;
                    self.files.github.current = None;
                    self.files.github.error = None;
                }
            }
            Msg::LinkGithub => {
                if self.screen == Screen::Section(Section::Files)
                    && self.files.repo_picker == Some(crate::files::RepoPicker::Github)
                    && self.connection.may_write()
                    && self.files.github.write.is_none()
                    && let Some(project) = self.files.open.clone()
                    && let Some(team) = self.files.project(&project).and_then(|v| v.team.clone())
                {
                    if let Some(target) = crate::files::github_target(&self.files.github.address) {
                        let body = RepositoryProjectSet {
                            project: project.clone(),
                            name: None,
                            seen: self.files.github.current.take().map(|p| p.id),
                        };
                        self.files.github.error = None;
                        self.files.github.read = None;
                        self.files.github.write = Some(self.ask(
                            &mut out,
                            Target::GithubLink(project),
                            "repository_project_set",
                            &[team.as_str(), &target],
                            Some(serde_json::to_value(body).expect("JSON")),
                        ));
                    } else {
                        self.files.github.error =
                            Some("Enter owner/repository or a GitHub repository URL.".into());
                    }
                }
            }
            Msg::SetPlansOrder(order) => self.plans_order = order,
            Msg::SetFilesViewMode(mode) => {
                self.files.view_mode = mode;
                if mode == FilesViewMode::Deleted && !self.files.space.deleted.is_waiting() {
                    self.read_deleted(&mut out, self.now);
                }
            }
            Msg::ToggleFileSelected(file) => {
                let sel = &mut self.files.space.selected;
                if !sel.remove(&file) {
                    sel.insert(file);
                }
            }
            Msg::ClearFileSelection => {
                if !self.files.space.busy() {
                    self.files.space.selected.clear();
                }
            }
            Msg::AskDeleteSelected => {
                if let Some(p) = self.files.open.clone() {
                    let files: Vec<&api::project::LocalFileView> = self
                        .files
                        .files(&p)
                        .iter()
                        .filter(|f| {
                            self.files.space.selected.contains(&f.id)
                                && (self.files.browser.reveal_plans
                                    || !self.project_has_plan(&p, Some(&f.id)))
                                && crate::free_space::deletable(f)
                        })
                        .collect();
                    let what = crate::free_space::plural(files.len(), "selected file");
                    if let Some(ask) = crate::free_space::delete_ask(what, &files) {
                        self.files.space.ask(ask);
                    }
                }
            }
            Msg::AskDeleteFolder(folder) => {
                if let Some(p) = self.files.open.clone() {
                    let files = crate::free_space::in_folder(self.files.files(&p), &folder);
                    if !self.files.browser.reveal_plans
                        && files.iter().any(|f| self.project_has_plan(&p, Some(&f.id)))
                    {
                        return out;
                    }
                    let what = format!("the folder {}", folder.trim_end_matches('/'));
                    if let Some(ask) = crate::free_space::delete_ask(what, &files) {
                        self.files.space.ask(ask);
                    }
                }
            }
            Msg::AskPurgeFile(file) => {
                let ask = self.files.space.deleted.data().and_then(|d| {
                    d.files
                        .iter()
                        .find(|f| f.id == file)
                        .map(|f| crate::free_space::Ask::Purge {
                            file: f.id.clone(),
                            path: f.path.clone(),
                            seen_version: f.version,
                        })
                });
                if let Some(ask) = ask {
                    self.files.space.ask(ask);
                }
            }
            Msg::AskEmptyDeleted => {
                let ask = self
                    .files
                    .space
                    .deleted
                    .data()
                    .filter(|d| !d.files.is_empty())
                    .map(|d| crate::free_space::Ask::Empty {
                        files: d.files.len(),
                        seen_seq: d.project.seq,
                    });
                if let Some(ask) = ask {
                    self.files.space.ask(ask);
                }
            }
            Msg::AskPurgeVersions => {
                let open = self.files.history.as_ref().map(|h| h.file.clone());
                let ask = self
                    .files
                    .space
                    .versions
                    .as_ref()
                    .filter(|(f, _)| Some(f) == open.as_ref())
                    .and_then(|(_, l)| l.data())
                    .map(|v| crate::free_space::Ask::PurgeVersions {
                        file: v.file.id.clone(),
                        path: v.file.path.clone(),
                        version: v.file.version,
                    });
                if let Some(ask) = ask {
                    self.files.space.ask(ask);
                }
            }
            Msg::ConfirmFreeSpace => self.send_free_space(&mut out),
            Msg::CancelFreeSpace => self.files.space.cancel(),
            Msg::ToggleDir(dir) => {
                if !self.files.collapsed_dirs.remove(&dir) {
                    self.files.collapsed_dirs.insert(dir);
                }
            }
            Msg::SetFileSearch(q) => self.files.search = q,
            Msg::OpenNewFile => {
                self.new_file = NewFileState {
                    open: true,
                    path: "notes/".into(),
                    content: String::new(),
                    busy: false,
                    error: None,
                };
            }
            Msg::CloseNewFile => self.new_file.open = false,
            Msg::SetNewFilePath(p) => self.new_file.path = p,
            Msg::SetNewFileContent(c) => self.new_file.content = c,
            Msg::CreateNewFile { now: _ } => {
                let path = self.new_file.path.trim().to_owned();
                if path.is_empty() || path.ends_with('/') {
                    self.new_file.error = Some("Enter a file path such as notes/brief.md.".into());
                } else if let Some(project) = self.files.open.clone()
                    && self.connection.may_write()
                    && !self.new_file.busy
                {
                    self.new_file.busy = true;
                    self.new_file.error = None;
                    let body = LocalFileCreate {
                        path,
                        content: self.new_file.content.clone(),
                    };
                    self.ask(
                        &mut out,
                        Target::ProjectFileCreate(project.clone()),
                        "local_project_file_create",
                        &[project.as_str()],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                }
            }
            Msg::OpenNewPlan { .. } | Msg::CreateNewPlan { .. }
                if self.add_repo.open
                    || self.new_project.open
                    || self.files.repo_picker.is_some() =>
            {
                return out;
            }
            Msg::OpenNewPlan {
                project,
                title,
                now,
            } => {
                self.now = now;
                self.team_menu_open = false;
                let chosen_project = project
                    .into_iter()
                    .chain(self.files.open.clone())
                    .find(|id| self.plan_project(id).is_some())
                    .or_else(|| {
                        self.files
                            .views_in(&self.workspace_filter)
                            .next()
                            .map(|v| v.project.id.clone())
                    });
                self.new_plan = NewPlanState {
                    projects_open: false,
                    settings_open: false,
                    open: true,
                    project: chosen_project,
                    title: title.unwrap_or_default(),
                    steps: String::new(),
                    shared: false,
                    provider: self.default_plan_provider(),
                    date: crate::clock::iso_date(now, self.offset),
                    busy: false,
                    error: None,
                };
            }
            Msg::CloseNewPlan => self.new_plan.open = false,
            Msg::TogglePlanProjects => {
                self.new_plan.projects_open = !self.new_plan.projects_open;
                self.new_plan.settings_open = false;
            }
            Msg::TogglePlanSettings => {
                self.new_plan.settings_open = !self.new_plan.settings_open;
                self.new_plan.projects_open = false;
            }
            Msg::SetNewPlanProject(p) => {
                let Some(view) = self.plan_project(&p) else {
                    return out;
                };
                let is_team = view.home.known() != Some(rules::repository::Home::Machine);
                self.new_plan.projects_open = false;
                self.new_plan.project = Some(p);
                if !is_team {
                    self.new_plan.shared = false;
                }
                self.new_plan.error = None;
            }
            Msg::SetNewPlanTitle(t) => {
                self.new_plan.title = t;
                self.new_plan.error = None;
            }
            Msg::SetNewPlanSteps(s) => self.new_plan.steps = s,
            Msg::SetNewPlanShared(shared) => self.new_plan.shared = shared,
            Msg::SetNewPlanProvider(provider) => self.new_plan.provider = provider,
            Msg::CreateNewPlan { launch, now } => {
                if !self.new_plan.open {
                    return out;
                }
                self.now = now;
                let title = self.new_plan.title.trim().to_owned();
                let Some(view) = self
                    .new_plan
                    .project
                    .as_ref()
                    .and_then(|id| self.plan_project(id))
                else {
                    self.new_plan.error = Some("Choose a project in this workspace.".into());
                    return out;
                };
                let project = view.project.id.clone();
                let is_team = view.home.known() != Some(rules::repository::Home::Machine);
                if title.is_empty() {
                    self.new_plan.error = Some("Give this plan a title.".into());
                } else if self.connection.may_write() && !self.new_plan.busy {
                    self.new_plan.busy = true;
                    self.new_plan.error = None;
                    let date = if self.new_plan.date.is_empty() {
                        crate::clock::iso_date(now, self.offset)
                    } else {
                        self.new_plan.date.clone()
                    };
                    let shared = is_team && self.new_plan.shared;
                    let path = plan_file_path(&date, &title, shared);
                    let work = match self.new_plan.steps.trim().is_empty() {
                        true => PlanWork::Draft,
                        false => PlanWork::Steps,
                    };
                    let content = format_plan_markdown(&title, &self.new_plan.steps);
                    let launch_provider = launch.then_some(self.new_plan.provider);
                    let body = LocalFileCreate { path, content };
                    self.ask(
                        &mut out,
                        Target::ProjectPlanCreate {
                            project: project.clone(),
                            launch_provider,
                            work,
                        },
                        "local_project_file_create",
                        &[project.as_str()],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                }
            }
            Msg::StartPlanWithProvider {
                project,
                file_path,
                provider,
            } => {
                // "Start anyway" stands in the menu of a plan.
                self.plan_gesture = None;
                let work = self.plan_work(&project, &file_path);
                self.launch_plan_in_provider(&mut out, &project, &file_path, provider, work);
            }
            Msg::ReadLaunchModels(tool) => {
                if rules::launch::models(tool).is_empty()
                    && !self.launch_models.get(&tool).is_some_and(Load::is_waiting)
                {
                    let generation = self.generation();
                    let list = self.launch_models.entry(tool).or_default();
                    *list = std::mem::take(list).request(generation, self.now);
                    out.push(Out::ReadLaunchModels { tool, generation });
                }
            }
            Msg::LaunchModelsRead {
                tool,
                generation,
                result,
            } => {
                let list = self.launch_models.entry(tool).or_default();
                *list = std::mem::take(list).answer(generation, result, self.now);
            }
            Msg::SetLaunchModel { tool, model } => self.set_launch_model(tool, model),
            Msg::TypeLaunchModel { tool, text } => self.type_launch_model(tool, text),
            Msg::SetLaunchEffort { tool, effort } => self.set_launch_effort(tool, effort),
            Msg::SetHistorySearch(q) => self.history_search = q,
            Msg::SetPlansSearch(q) => self.plans_search = q,
            Msg::SetProjectsSearch(q) => self.projects_search = q,
            Msg::ToggleInspector => self.inspector_collapsed = !self.inspector_collapsed,
            Msg::ChangeMenuView(change) => {
                let known = self.known_places();
                self.menu_view.change(change, known.as_ref());
                out.push(Out::SaveMenuView(self.menu_view.text()));
            }
            Msg::ToggleAgentsNow => self.agents_now_collapsed = !self.agents_now_collapsed,
            Msg::ToggleTeamMenu => {
                self.team_menu_open = !self.team_menu_open;
                self.invite_asking = false;
            }
            Msg::CloseTeamMenu => self.team_menu_open = false,
            Msg::DismissOverlay => {
                if self.team_menu_open {
                    self.team_menu_open = false;
                } else if self.link_picker.is_some() {
                    self.link_picker = None;
                } else if self.plan_gesture.is_some() {
                    self.plan_gesture = None;
                } else if self.add_repo.open {
                    self.add_repo.open = false;
                } else if self.new_project.open {
                    self.new_project.open = false;
                } else if self.new_plan.open {
                    self.new_plan.open = false;
                } else if self.new_file.open {
                    self.new_file.open = false;
                } else if self.create_team.open {
                    self.create_team.open = false;
                } else if self.files.repo_picker.is_some() {
                    self.files.close_repo_picker();
                } else if self.confirm_delete_project.is_some() {
                    self.confirm_delete_project = None;
                } else if let Some(h) = self.files.history.as_mut()
                    && h.full_screen
                {
                    h.full_screen = false;
                } else if self.files.from_plans.is_some()
                    && self.files.tab == crate::files::ProjectTab::Plans
                {
                    let now = self.now;
                    out.extend(self.update_one(Msg::BackToPlans { now }));
                }
            }
            Msg::SelectTeam(team) => {
                self.workspace_filter = match team {
                    Some(id) => WorkspaceFilter::Team(id),
                    None => WorkspaceFilter::All,
                };
                self.team_menu_open = false;
                self.follow_people_workspace(&mut out);
            }
            Msg::SelectLocalWorkspace => {
                self.workspace_filter = WorkspaceFilter::LocalOnly;
                self.follow_people_workspace(&mut out);
                self.team_menu_open = false;
            }
            Msg::MoveRepoProject {
                repo,
                from_project,
                to_project,
                now: _,
            } => {
                if self.screen == Screen::Section(Section::Files)
                    && self.files.open.as_ref() == Some(&from_project)
                    && self.connection.may_write()
                {
                    self.repo_manage_error = None;
                    let body = RepositoryProjectSet {
                        project: to_project,
                        name: None,
                        seen: Some(from_project),
                    };
                    self.ask(
                        &mut out,
                        Target::RepoManage,
                        "local_repository_project",
                        &[repo.as_str()],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                }
            }
            Msg::LinkExistingRepo {
                repo,
                from_project,
                to_project,
                now: _,
            } => {
                if self.screen == Screen::Section(Section::Files)
                    && self.files.open.as_ref() == Some(&to_project)
                    && self.connection.may_write()
                {
                    self.repo_manage_error = None;
                    self.files.close_repo_picker();
                    let body = RepositoryProjectSet {
                        project: to_project,
                        name: None,
                        seen: from_project,
                    };
                    self.ask(
                        &mut out,
                        Target::RepoManage,
                        "local_repository_project",
                        &[repo.as_str()],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                }
            }
            Msg::MoveProjectFile {
                from_project,
                file,
                to_project,
                now: _,
            } => {
                if self.connection.may_write() {
                    self.file_move_error = None;
                    let body = LocalFileMove {
                        target_project: to_project.clone(),
                    };
                    self.ask(
                        &mut out,
                        Target::ProjectFileMove {
                            from_project: from_project.clone(),
                            target_project: to_project,
                        },
                        "local_project_file_move",
                        &[from_project.as_str(), file.as_str()],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                }
            }
            Msg::AskDeleteProject(project) => {
                self.confirm_delete_project = Some(project);
                self.delete_project_error = None;
            }
            Msg::CancelDeleteProject => {
                self.confirm_delete_project = None;
                self.delete_project_error = None;
            }
            Msg::ConfirmDeleteProject { project, now: _ } => {
                if self.connection.may_write() && !self.delete_project_busy {
                    self.delete_project_busy = true;
                    self.delete_project_error = None;
                    self.ask(
                        &mut out,
                        Target::ProjectDelete(project.clone()),
                        "local_project_delete",
                        &[project.as_str()],
                        None,
                    );
                }
            }
            Msg::UnlinkRepoProject { repo, now: _ } => {
                if self.connection.may_write() {
                    self.repo_manage_error = None;
                    self.ask(
                        &mut out,
                        Target::RepoManage,
                        "local_repository_project_remove",
                        &[repo.as_str()],
                        None,
                    );
                }
            }
            Msg::JoinRepoTeam { repo, team, now: _ } => {
                if self.connection.may_write() {
                    self.repo_manage_error = None;
                    let body = LocalRepositoryJoin {
                        team,
                        share_project: true,
                    };
                    self.ask(
                        &mut out,
                        Target::RepoManage,
                        "local_repository_join",
                        &[repo.as_str()],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                }
            }
            Msg::LeaveRepoTeam { repo, now: _ } => {
                if self.connection.may_write() {
                    self.repo_manage_error = None;
                    self.ask(
                        &mut out,
                        Target::RepoManage,
                        "local_repository_leave",
                        &[repo.as_str()],
                        None,
                    );
                }
            }
            Msg::OpenPeople { team, now } => self.open_people(&mut out, team, now),
            Msg::OpenInvite { team, now } => {
                self.open_people(&mut out, team, now);
                if let Some(p) = self.people.as_mut() {
                    p.inviting = true;
                }
            }
            Msg::ToggleInviteForm => {
                if let Some(p) = self.people.as_mut()
                    && !p.busy()
                {
                    p.inviting = !p.inviting;
                }
            }
            Msg::AskInviteTeam => self.invite_asking = self.team_menu_open,
            Msg::SetPeopleEmail(email) => {
                if let Some(p) = self.people.as_mut() {
                    p.set_email(email);
                }
            }
            Msg::SetPeopleRole(role) => {
                if let Some(p) = self.people.as_mut() {
                    p.set_role(role);
                }
            }
            Msg::InviteByEmail { id, now } => {
                let w = self
                    .people
                    .as_mut()
                    .and_then(|p| p.invite_by_email(id, now));
                self.send_people(&mut out, w);
            }
            Msg::CreateInvitationLink { id, now } => {
                let w = self.people.as_mut().and_then(|p| p.create_link(id, now));
                self.send_people(&mut out, w);
            }
            Msg::ResendInvitation { invitation, now } => {
                let w = self
                    .people
                    .as_mut()
                    .and_then(|p| p.resend(&invitation, now));
                self.send_people(&mut out, w);
            }
            Msg::RevokeInvitation { invitation, now } => {
                let w = self
                    .people
                    .as_mut()
                    .and_then(|p| p.revoke(&invitation, now));
                self.send_people(&mut out, w);
            }
            Msg::OpenCreateTeam => {
                self.team_menu_open = false;
                self.create_team = CreateTeamState {
                    open: true,
                    name: String::new(),
                    busy: false,
                    error: None,
                };
            }
            Msg::CloseCreateTeam => self.create_team.open = false,
            Msg::SetCreateTeamName(name) => self.create_team.name = name,
            Msg::CreateTeam { now: _ } => {
                let name = self.create_team.name.trim().to_owned();
                if name.is_empty() {
                    self.create_team.error = Some("Enter a team name.".into());
                } else if self.connection.may_write() && !self.create_team.busy {
                    self.create_team.busy = true;
                    self.create_team.error = None;
                    let body = TeamCreate { name };
                    self.ask(
                        &mut out,
                        Target::TeamCreate,
                        "local_team_create",
                        &[],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                }
            }
            Msg::OpenNewProject => {
                // A project that is still being made has its own id: its answer isn't about a new
                // dialog.
                if self.add_repo.open
                    || self.files.repo_picker.is_some()
                    || (self.new_project.open && self.new_project.busy)
                    || self.new_plan.open
                {
                    return out;
                }
                self.team_menu_open = false;
                self.new_project = NewProjectState {
                    open: true,
                    team: self.active_team_id().cloned(),
                    ..Default::default()
                };
            }
            Msg::CloseNewProject => {
                if !self.add_repo.open {
                    self.new_project.open = false;
                }
            }
            Msg::ClearNewProjectFolder => self.new_project.folder = None,
            Msg::SetNewProjectName(name) => {
                self.new_project.name = name;
                self.new_project.error = None;
            }
            Msg::SetNewProjectQuery(query) => self.new_project.query = query,
            Msg::SetNewProjectFilter(filter) => self.new_project.filter = filter,
            Msg::SetNewProjectTeam(team) => self.new_project.team = team,
            Msg::ToggleNewProjectRepo(repo) => {
                if let Some(pos) = self
                    .new_project
                    .selected_repos
                    .iter()
                    .position(|r| r == &repo)
                {
                    self.new_project.selected_repos.remove(pos);
                } else {
                    self.new_project.selected_repos.push(repo);
                }
                self.new_project.error = None;
            }
            Msg::TrackFolderForNewProject { now } => {
                if !self.new_project.open
                    || self.new_project.busy
                    || self.add_repo.open
                    || self.add_repo.busy
                {
                    return out;
                }
                self.add_repo = AddRepoState {
                    open: true,
                    folder: self.new_project.folder.clone().unwrap_or_default(),
                    scanned: std::mem::take(&mut self.add_repo.scanned),
                    ..Default::default()
                };
                self.scan_repositories(&mut out, now);
            }
            Msg::SubmitNewProject { project_id, now: _ } => {
                if !self.new_project.open || self.add_repo.open {
                    return out;
                }
                let raw = self.new_project.name.trim();
                if raw.is_empty() {
                    self.new_project.error = Some("Give this project a name.".into());
                } else if let Err(error) = rules::project::check_name(raw) {
                    self.new_project.error = Some(error.message);
                } else if self.new_project.selected_repos.is_empty()
                    && self.new_project.folder.is_none()
                {
                    self.new_project.error = Some("Choose a repository or folder.".into());
                } else if self.connection.may_write() && !self.new_project.busy {
                    let name = raw.to_owned();
                    let mut pairs: Vec<(RepositoryId, Option<ProjectId>)> = self
                        .new_project
                        .selected_repos
                        .iter()
                        .map(|r| (r.clone(), self.project_of(r)))
                        .collect();
                    let share_team = self.new_project.team.clone();
                    self.new_project.busy = true;
                    self.new_project.error = None;
                    // Use the draft's own id even when another project has the same name, and the
                    // same one when it is sent again.
                    let project_id = self.new_project.id.get_or_insert(project_id).clone();
                    if let Some(folder) = self.new_project.folder.clone() {
                        let body = LocalRepositoryAdd {
                            folder,
                            team: None,
                            project: Some(project_id.clone()),
                            project_name: Some(name),
                        };
                        self.ask(
                            &mut out,
                            Target::ProjectCreate {
                                project: project_id,
                                remaining_repos: pairs,
                                share_team,
                            },
                            "local_repository_add",
                            &[],
                            Some(serde_json::to_value(body).expect("JSON")),
                        );
                    } else {
                        let (first_repo, first_seen) = pairs.remove(0);
                        let body = RepositoryProjectSet {
                            project: project_id.clone(),
                            name: Some(name),
                            seen: first_seen,
                        };
                        self.ask(
                            &mut out,
                            Target::ProjectCreate {
                                project: project_id,
                                remaining_repos: pairs,
                                share_team,
                            },
                            "local_repository_project",
                            &[first_repo.as_str()],
                            Some(serde_json::to_value(body).expect("JSON")),
                        );
                    }
                }
            }
            Msg::OpenSettingsRepositories { now } => {
                self.screen = Screen::Section(Section::Settings);
                self.settings_tab = SettingsTab::Repositories;
                self.settings_repo = None;
                self.read_repositories(&mut out, now);
                self.read_projects(&mut out, now);
            }
            Msg::OpenAddRepoForProject { project, now } => {
                if self.screen != Screen::Section(Section::Files)
                    || self.files.open.as_ref() != Some(&project)
                    || self.files.project(&project).is_none()
                    || self.new_plan.open
                    || self.new_project.open
                    || self.add_repo.busy
                    || self.add_repo.open
                {
                    return out;
                }
                self.files.close_repo_picker();
                self.team_menu_open = false;
                self.add_repo = AddRepoState {
                    open: true,
                    project: Some(project),
                    scanned: std::mem::take(&mut self.add_repo.scanned),
                    ..Default::default()
                };
                self.scan_repositories(&mut out, now);
            }
            Msg::ScanRepositories { now } => self.scan_repositories(&mut out, now),
            Msg::CloseAddRepo => self.add_repo.open = false,
            Msg::PickFolder => {
                if self.add_repo.open {
                    out.push(Out::PickFolder);
                }
            }
            Msg::FolderPicked(None) => {}
            Msg::PresenceAct {
                project,
                file,
                action,
                now,
            } => {
                self.now = now;
                self.presence_act(&mut out, project, file, action);
            }
            Msg::SetFetchUpTo { bytes, now } => {
                self.now = now;
                self.set_fetch_up_to(&mut out, bytes);
            }
            Msg::PickProjectFile => out.push(Out::PickFile),
            Msg::ProjectFilePicked(Some(path)) => self.put_files(&mut out, vec![path]),
            Msg::ProjectFilePicked(None) => {}
            Msg::PutProjectFiles { paths, now } => {
                self.now = now;
                self.put_files(&mut out, paths);
            }
            Msg::FolderPicked(Some(folder)) | Msg::SetAddRepoFolder(folder) => {
                if self.add_repo.open && !self.add_repo.busy {
                    self.add_repo.folder = folder;
                    self.add_repo.error = None;
                }
            }
            Msg::SubmitAddRepo { now: _ } => {
                if !self.add_repo.open || self.add_repo.busy {
                    return out;
                }
                let folder = self.add_repo.folder.trim().to_owned();
                if folder.is_empty() {
                    self.add_repo.error = Some("Choose a folder or repository first.".into());
                } else if self.new_project.open {
                    // Known checkouts use the normal selection and move warning.
                    let tracked = self.repositories.data().and_then(|list| {
                        list.repositories
                            .iter()
                            .find(|r| r.folder == folder || r.checkouts.contains(&folder))
                    });
                    if let Some(repo) = tracked {
                        if !self
                            .new_project
                            .selected_repos
                            .contains(&repo.repository.id)
                        {
                            self.new_project
                                .selected_repos
                                .push(repo.repository.id.clone());
                        }
                        self.new_project.folder = None;
                    } else {
                        self.new_project.folder = Some(folder);
                    }
                    self.new_project.error = None;
                    self.add_repo.open = false;
                } else if let Some(project) = self.add_repo.project.clone()
                    && self.screen == Screen::Section(Section::Files)
                    && self.files.open.as_ref() == Some(&project)
                    && let Some(view) = self.files.project(&project)
                    && self.connection.may_write()
                {
                    let body = LocalRepositoryAdd {
                        folder,
                        team: view.team.clone(),
                        project: Some(project),
                        project_name: None,
                    };
                    self.add_repo.busy = true;
                    self.add_repo.error = None;
                    self.ask(
                        &mut out,
                        Target::RepositoryAdd,
                        "local_repository_add",
                        &[],
                        Some(serde_json::to_value(body).expect("JSON")),
                    );
                }
            }
            Msg::SetSettingsTab { tab, .. } => {
                if self.settings_tab != tab {
                    self.settings_repo = None;
                }
                self.settings_tab = tab;
                if tab == SettingsTab::Account {
                    self.read_account(&mut out);
                }
            }
            Msg::ToggleRepoAdvanced { repo, now } => {
                if self.settings_repo.as_ref() == Some(&repo) {
                    self.settings_repo = None;
                } else {
                    self.settings_repo = Some(repo.clone());
                    if !self.repo_settings.get(&repo).is_some_and(Load::is_waiting) {
                        self.read_repo_settings(&mut out, &repo, now);
                    }
                }
            }
            Msg::SetTheme(choice) => {
                self.theme_choice = choice;
                out.push(Out::SetTheme(choice));
            }
        }
        out
    }

    /// A project's button was pressed: send it unless that button is busy or writes are off.
    /// Sends [Share with <team>] once its time to undo it is over. Only the undo calls it, so
    /// every share is held first.
    pub(crate) fn share_project(&mut self, out: &mut Vec<Out>, project: ProjectId, team: TeamId) {
        let body = ProjectShare { team: team.clone() };
        self.press(
            out,
            project,
            Button::Share,
            ProjectAsk::Share(team),
            "local_project_share",
            serde_json::to_value(body).expect("JSON"),
        );
    }

    /// Sends a held answer to the two versions of a file, if the copy is still there.
    pub(crate) fn resolve_copy(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        copy: ProjectFileId,
        path: String,
        answer: rules::project_file::CopyAnswer,
    ) {
        if self.files.project(&project).is_none() {
            return;
        }
        let body = api::project::LocalFileResolve {
            answer: api::Word(answer),
        };
        self.press_at(
            out,
            project.clone(),
            Button::Resolve,
            ProjectAsk::Resolve {
                copy: copy.clone(),
                path,
                answer,
            },
            "local_project_file_resolve",
            &[project.as_str(), copy.as_str()],
            serde_json::to_value(body).expect("JSON"),
        );
    }

    fn press(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        button: Button,
        ask: ProjectAsk,
        route: &str,
        body: serde_json::Value,
    ) {
        let values = [project.as_str().to_owned()];
        let values: Vec<&str> = values.iter().map(String::as_str).collect();
        self.press_at(out, project.clone(), button, ask, route, &values, body);
    }

    /// [`Self::press`] on a route with more in its path than the project.
    #[allow(clippy::too_many_arguments)]
    fn press_at(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        button: Button,
        ask: ProjectAsk,
        route: &str,
        values: &[&str],
        body: serde_json::Value,
    ) {
        let key = (project.clone(), button);
        if !self.connection.may_write() || self.files.acts.get(&key).is_some_and(Act::busy) {
            return;
        }
        let g = self.ask(
            out,
            Target::ProjectAct(project.clone(), button),
            route,
            values,
            Some(body),
        );
        let act = self.files.acts.remove(&key).unwrap_or_default();
        self.files
            .acts
            .insert(key, act.step(ActMove::Send { ask, generation: g }));
    }

    /// Moves the update and turns what it asks for into the app's effects.
    fn update_out(
        &mut self,
        out: &mut Vec<Out>,
        mv: impl FnOnce(&mut AppUpdate) -> Option<UpdateOut>,
    ) {
        out.extend(mv(&mut self.update).map(|o| match o {
            UpdateOut::Check { generation } => Out::CheckForUpdates { generation },
            UpdateOut::Run { generation } => Out::RunUpdate { generation },
            UpdateOut::Relaunch => Out::Relaunch,
        }));
    }

    /// Asks for the core to start again when the one that answers is older than the installed
    /// command.
    fn restart_core_if_stale(&mut self, out: &mut Vec<Out>) {
        if let Connection::Connected { core_version, .. } = &self.connection
            && self.update.core_is_stale(core_version)
        {
            out.push(Out::RestartCore);
        }
    }

    pub(crate) fn repo_of(&self, session: &SessionId) -> Option<RepositoryId> {
        self.boards
            .iter()
            .find(|(_, l)| {
                l.data()
                    .is_some_and(|b| b.sessions.iter().any(|s| &s.id == session))
            })
            .map(|(r, _)| r.clone())
    }

    fn open_review(
        &mut self,
        out: &mut Vec<Out>,
        tool: Agent,
        change: SetupChange,
        folder: Folder,
        _now: Millis,
    ) {
        let body = SetupPreviewRequest {
            change: change.into(),
            folder: folder.clone(),
        };
        let g = self.ask(
            out,
            Target::Preview,
            "local_tool_preview",
            &[tool.as_str()],
            Some(serde_json::to_value(body).expect("JSON")),
        );
        self.screen = Screen::Review(Review::Closed);
        self.move_review(ReviewMove::Open {
            tool,
            change,
            folder,
            generation: g,
        });
    }

    fn move_review(&mut self, mv: ReviewMove) {
        if let Screen::Review(r) = &mut self.screen {
            *r = std::mem::take(r).step(mv);
        }
    }

    pub(crate) fn move_continue(&mut self, mv: ContinueMove) {
        if let Screen::Work(w) = &mut self.screen {
            w.cont = std::mem::take(&mut w.cont).step(mv);
            if w.tab == WorkTab::Handover
                && matches!(
                    w.cont,
                    Continue::Closed
                        | Continue::Cancelled { .. }
                        | Continue::Continued { .. }
                        | Continue::ContinuedLocal { .. }
                )
            {
                w.tab = WorkTab::Plan;
            }
        }
    }

    fn start_continue(&mut self, out: &mut Vec<Out>, takeover: TakeoverId) {
        let Screen::Work(w) = &self.screen else {
            return;
        };
        if !matches!(w.cont, Continue::Picking { tool: Some(_) }) || !self.connection.may_write() {
            return;
        }
        let session = w.session.clone();
        let Some(row) = self.rows().into_iter().find(|r| r.session == session) else {
            return;
        };
        let Some(item) = row.item.clone() else { return };
        let reason = match (
            row.session_view.word.known(),
            row.session_view
                .pause_reason
                .as_ref()
                .and_then(OpenWord::known),
        ) {
            (Some(SessionWord::Stopped), Some(PauseReason::RateLimit | PauseReason::Billing)) => {
                TakeoverReason::Limit
            }
            (Some(SessionWord::Quiet), _) => TakeoverReason::Expired,
            _ => TakeoverReason::Person,
        };
        let body = TakeoverOffer {
            item,
            reason: reason.into(),
        };
        let team = self.board_team(&row.repository);
        let g = self.ask(
            out,
            Target::Offer,
            "takeover_offer",
            &[team.as_str(), row.repository.as_str(), takeover.as_str()],
            Some(serde_json::to_value(body).expect("JSON")),
        );
        self.move_continue(ContinueMove::Start {
            takeover,
            generation: g,
        });
    }

    fn start_local_continue(
        &mut self,
        out: &mut Vec<Out>,
        explicit_tool: Option<Agent>,
        _now: Millis,
    ) {
        let Screen::Work(w) = &self.screen else {
            return;
        };
        if !self.connection.may_write() || w.cont.busy() {
            return;
        }
        let Some(tool) = explicit_tool.or_else(|| w.cont.tool()) else {
            return;
        };
        let session = w.session.clone();
        if self.went_on_elsewhere(&session) {
            return;
        }
        let choice = self.launch_choice(tool);
        let (model, effort) = (choice.model, choice.effort.map(api::Word));
        let req = match self.open_stop_for(&session) {
            Some(stop) => ContinueStart::Stop {
                stop: stop.id.clone(),
                with: tool.into(),
                model,
                effort,
            },
            None => ContinueStart::Session {
                session,
                with: tool.into(),
                model,
                effort,
            },
        };
        let g = self.ask(
            out,
            Target::ContinueStart,
            "local_continue_start",
            &[],
            Some(serde_json::to_value(req).expect("JSON")),
        );
        self.move_continue(ContinueMove::StartLocal {
            tool,
            generation: g,
        });
    }

    /// An answer (or a lost request) reaches what asked for it.
    fn settle(
        &mut self,
        out: &mut Vec<Out>,
        id: u64,
        target: Target,
        result: Result<serde_json::Value, (Failure, Option<Current>)>,
        now: Millis,
    ) {
        match target {
            Target::WebPlans(p, sent) => self.web_answer(out, p, id, sent, now, parse(result).ok()),
            Target::Media(t) => self.media_settled(out, id, t, result, now),
            Target::Tools => {
                let r = parse::<ToolsAnswer>(result).map_err(|(f, _)| f);
                self.tools = std::mem::take(&mut self.tools).answer(id, r, now);
            }
            Target::Repositories => {
                let r = parse::<RepositoriesAnswer>(result).map_err(|(f, _)| f);
                let ok = r.is_ok();
                self.repositories = std::mem::take(&mut self.repositories).answer(id, r, now);
                if ok && self.repositories.generation() == id {
                    self.sync_boards(out, now);
                }
            }
            Target::Board(repo) => {
                let r = parse::<Board>(result).map_err(|(f, _)| f);
                let load = self.boards.remove(&repo).unwrap_or_default();
                let load = load.answer(id, r, now);
                let continued_at = if load.generation() == id
                    && let Some(board) = load.data()
                    && let Screen::Work(w) = &self.screen
                    && matches!(
                        w.cont,
                        Continue::Launched { .. } | Continue::StartingLocal { .. }
                    )
                    && board.sessions.iter().any(|s| {
                        s.id == w.session
                            && (s.word.known() == Some(SessionWord::TakenOver)
                                || (s.agent.known() == w.cont.tool()
                                    && matches!(
                                        s.word.known(),
                                        Some(SessionWord::Working | SessionWord::Waiting)
                                    )))
                    }) {
                    Some(board.server_time)
                } else {
                    None
                };
                self.boards.insert(repo, load);
                if let Some(at) = continued_at {
                    self.move_continue(ContinueMove::SessionContinued { at });
                }
            }
            Target::Preview => {
                let r = parse::<One<SetupPreviewView>>(result)
                    .map(|o| o.view)
                    .map_err(refused);
                self.move_review(ReviewMove::Preview {
                    generation: id,
                    result: r,
                });
            }
            Target::Apply => {
                let r = parse::<One<ToolView>>(result)
                    .map(|o| o.view)
                    .map_err(refused);
                self.move_review(ReviewMove::Applied {
                    generation: id,
                    result: r,
                });
                if let Screen::Review(Review::Done { tool, change }) = &self.screen {
                    // The change is on disk: leave the review, and read the providers again.
                    if self.onboarding_return {
                        self.onboarding_return = false;
                        self.screen = Screen::Welcome;
                        self.onboarding_step = OnboardingStep::Providers;
                    } else {
                        self.screen = match (change, tool.tool.known()) {
                            (SetupChange::Connect, Some(t)) => Screen::FirstSteps { tool: t },
                            _ => Screen::Section(Section::Tools),
                        };
                    }
                    self.read_tools(out, now);
                }
            }
            Target::Offer => {
                let r = parse::<One<TakeoverView>>(result)
                    .map(|o| o.view)
                    .map_err(refused);
                self.move_continue(ContinueMove::Offered {
                    generation: id,
                    result: r,
                });
            }
            Target::Cancel => {
                let r = parse::<One<TakeoverView>>(result)
                    .map(|o| o.view)
                    .map_err(refused);
                self.move_continue(ContinueMove::CancelAnswered {
                    generation: id,
                    result: r,
                });
            }
            Target::TakeoverRead(_) => {
                if let Ok(o) = parse::<One<TakeoverView>>(result) {
                    self.move_continue(ContinueMove::Read {
                        takeover: o.view,
                        server_time: o.server_time,
                    });
                }
            }
            Target::Projects => {
                let r = parse::<One<LocalProjects>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                let ok = r.is_ok();
                self.files.projects = std::mem::take(&mut self.files.projects).answer(id, r, now);
                if self.files.projects.generation() != id {
                    return;
                }
                if self.files.changed_since_read {
                    self.read_projects(out, now);
                }
                // The read every busy button waits for, if it was asked after its answer.
                for act in self.files.acts.values_mut() {
                    *act = std::mem::take(act).step(ActMove::Read { generation: id });
                }
                if ok {
                    let ids: Vec<ProjectId> = self
                        .files
                        .views()
                        .iter()
                        .map(|v| v.project.id.clone())
                        .collect();
                    self.files.lists.retain(|k, _| ids.contains(k));
                    self.files.acts.retain(|(k, _), _| ids.contains(k));
                    if self.files.open.as_ref().is_some_and(|o| !ids.contains(o)) {
                        self.files.select_project(None);
                        self.files.history = None;
                    }
                    self.read_wanted_lists(out, now);
                }
            }
            Target::ProjectFiles(project) => {
                let r = parse::<One<LocalProjectFiles>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                if let Some(load) = self.files.lists.remove(&project) {
                    let load = load.answer(id, r, now);
                    // The read an answer to two versions waits for.
                    if load.generation() == id
                        && let Some(act) =
                            self.files.acts.remove(&(project.clone(), Button::Resolve))
                    {
                        self.files.acts.insert(
                            (project.clone(), Button::Resolve),
                            act.step(ActMove::Read { generation: id }),
                        );
                    }
                    if load.generation() == id
                        && self.files.space.project.as_ref() == Some(&project)
                    {
                        self.files.space.read(id);
                    }
                    self.files.lists.insert(project, load);
                }
            }
            Target::FileVersions(file) => {
                let r = parse::<One<LocalFileVersions>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                if let Some(h) = self.files.history.as_mut().filter(|h| h.file == file) {
                    h.versions = std::mem::take(&mut h.versions).answer(id, r, now);
                    if h.versions.generation() == id {
                        h.restore =
                            std::mem::take(&mut h.restore).step(ActMove::Read { generation: id });
                    }
                }
            }
            Target::DeletedFiles(project) => {
                if self.files.space.project.as_ref() != Some(&project) {
                    return;
                }
                match parse::<One<api::project::ProjectFiles>>(result) {
                    Ok(o) => {
                        let page = crate::free_space::DeletedFiles {
                            project: o.view.project,
                            files: o.view.files,
                        };
                        if let Some(after) = self.files.space.page(id, page, o.view.more, now) {
                            // The next page: the pages read so far wait for it.
                            if let Some((p, team)) = self.open_team() {
                                let query = format!(
                                    "deleted=true&after_path={}",
                                    crate::free_space::query_encode(&after)
                                );
                                let g = self.ask_query(
                                    out,
                                    Target::DeletedFiles(p.clone()),
                                    "project_files",
                                    &[team.as_str(), p.as_str()],
                                    &query,
                                    None,
                                );
                                self.files.space.next_page(g, now);
                            }
                        } else if self.files.space.deleted.generation() == id {
                            self.files.space.read(id);
                        }
                    }
                    Err((f, _)) => {
                        let space = &mut self.files.space;
                        if space.deleted.generation() == id {
                            space.pages = None;
                            space.deleted =
                                std::mem::take(&mut space.deleted).answer(id, Err(f), now);
                            space.read(id);
                        }
                    }
                }
            }
            Target::ServerVersions(file) => {
                let r = parse::<One<api::project::ProjectFileVersions>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                if let Some((f, load)) = self.files.space.versions.take() {
                    let current = f == file && load.generation() == id;
                    let load = if current {
                        load.answer(id, r, now)
                    } else {
                        load
                    };
                    self.files.space.versions = Some((f, load));
                    if current {
                        self.files.space.read(id);
                    }
                }
            }
            Target::FreeSpace(project) => {
                if self.files.space.project.as_ref() != Some(&project) {
                    return;
                }
                let may = self.connection.may_write();
                let Some(ask) = self.files.space.answered(id, result, 0) else {
                    return;
                };
                if !may {
                    return;
                }
                // Read again what it changed; what is said waits for that read.
                self.read_projects(out, now);
                let read = match ask {
                    crate::free_space::Ask::Delete { .. } => {
                        self.read_files(out, project.clone(), now)
                    }
                    crate::free_space::Ask::PurgeVersions { .. } => {
                        self.read_content(out, now);
                        self.read_versions(out, now);
                        self.files
                            .space
                            .versions
                            .as_ref()
                            .map_or(0, |(_, l)| l.generation())
                    }
                    crate::free_space::Ask::Purge { .. } | crate::free_space::Ask::Empty { .. } => {
                        if self.files.lists.contains_key(&project) {
                            self.read_files(out, project.clone(), now);
                        }
                        self.read_deleted(out, now)
                    }
                };
                self.files.space.reading(read);
            }
            Target::FileContent(file) => {
                let r = parse::<One<LocalFileContent>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                if let Some(h) = self.files.history.as_mut().filter(|h| h.file == file) {
                    h.content = std::mem::take(&mut h.content).answer(id, r, now);
                }
            }
            Target::ApproveTool(tool) => {
                if self.approving_tool == Some(tool) {
                    self.approving_tool = None;
                }
                match parse::<One<ToolView>>(result) {
                    Ok(_) => {
                        self.approve_error = None;
                        if self.connection.may_write() {
                            self.read_tools(out, now);
                        }
                    }
                    Err((f, _)) => {
                        self.approve_error = Some((tool, f.message));
                    }
                }
            }
            Target::ProjectAct(project, button) => {
                let r = result.map(|_| ()).map_err(|(f, _)| f);
                // The core's new state is read again; the button stays busy until it is shown.
                // An answer to two versions waits for the project's files: the card is made
                // from them.
                let read = if self.connection.may_write() {
                    let g = self.read_projects(out, now);
                    let listed = self.files.lists.contains_key(&project);
                    if listed || button == Button::Resolve {
                        let f = self.read_files(out, project.clone(), now);
                        if button == Button::Resolve { f } else { g }
                    } else {
                        g
                    }
                } else {
                    0
                };
                if let Some(act) = self.files.acts.remove(&(project.clone(), button)) {
                    let act = act.step(ActMove::Answered {
                        generation: id,
                        result: r,
                        read,
                    });
                    // Nothing can be read with the core away: say what happened now.
                    let act = if read == 0 {
                        act.step(ActMove::Read { generation: 0 })
                    } else {
                        act
                    };
                    self.files.acts.insert((project, button), act);
                }
            }
            Target::Restore(file) => {
                let r = result.map(|_| ()).map_err(|(f, _)| f);
                let open = self.files.history.as_ref().is_some_and(|h| h.file == file);
                if !open {
                    return;
                }
                let read = if self.connection.may_write() {
                    let project = self.files.history.as_ref().map(|h| h.project.clone());
                    if let Some(p) = project.filter(|p| self.files.lists.contains_key(p)) {
                        self.read_files(out, p, now);
                    }
                    self.read_content(out, now);
                    self.read_versions(out, now)
                } else {
                    0
                };
                if let Some(h) = self.files.history.as_mut() {
                    let act = std::mem::take(&mut h.restore).step(ActMove::Answered {
                        generation: id,
                        result: r,
                        read,
                    });
                    h.restore = if read == 0 {
                        act.step(ActMove::Read { generation: 0 })
                    } else {
                        act
                    };
                }
            }
            Target::Plans => {
                let r = parse::<api::local::LocalPlans>(result).map_err(|(f, _)| f);
                self.plans = std::mem::take(&mut self.plans).answer(id, r, now);
                self.plans_were_read(out, id, now);
            }
            Target::PlanOrder => {
                let r = result.map_err(|(f, _)| f);
                self.plan_order_answered(out, id, r, now);
            }
            Target::PlanPeople => {
                let r = parse::<api::requests::MembersAnswer>(result).map_err(|(f, _)| f);
                self.plan_people_answered(id, r, now);
            }
            Target::SessionsSummary => {
                let r = parse::<LocalSessionsSummary>(result).map_err(|(f, _)| f);
                if let Ok(summary) = &r {
                    self.listed_asides(id, &summary.asides);
                }
                self.sessions_summary =
                    std::mem::take(&mut self.sessions_summary).answer(id, r, now);
            }
            Target::SessionPlan(session) => {
                let r = parse::<One<LocalSessionPlan>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                self.each_work(&session, |w| {
                    w.plan = std::mem::take(&mut w.plan).answer(id, r.clone(), now);
                });
            }
            Target::SessionWorkspace(session) => {
                let r = parse::<One<LocalSessionWorkspace>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                self.each_work(&session, |w| {
                    w.workspace = std::mem::take(&mut w.workspace).answer(id, r.clone(), now);
                });
            }
            Target::RepositoriesScan => {
                let r = parse::<ScanRepositoriesAnswer>(result).map_err(|(f, _)| f);
                self.add_repo.scanned =
                    std::mem::take(&mut self.add_repo.scanned).answer(id, r, now);
            }
            Target::RepositoryAdd => {
                self.add_repo.busy = false;
                match parse::<One<LocalRepository>>(result) {
                    Ok(_) => {
                        self.add_repo = AddRepoState {
                            scanned: std::mem::take(&mut self.add_repo.scanned),
                            ..Default::default()
                        };
                        self.read_repositories(out, now);
                        self.read_projects(out, now);
                    }
                    Err((f, _)) => {
                        self.add_repo.error = Some(f.message);
                    }
                }
            }
            Target::TeamCreate => {
                self.create_team.busy = false;
                match parse::<One<TeamView>>(result) {
                    Ok(one) => {
                        self.workspace_filter = WorkspaceFilter::Team(one.view.id);
                        self.create_team.open = false;
                        self.create_team.name.clear();
                        self.create_team.error = None;
                        self.read_account(out);
                    }
                    Err((f, _)) => {
                        self.create_team.error = Some(f.message);
                    }
                }
            }
            Target::ProjectFileCreate(project) => {
                self.new_file.busy = false;
                match parse::<One<api::project::LocalFileView>>(result) {
                    Ok(one) => {
                        self.new_file.open = false;
                        self.new_file.path.clear();
                        self.new_file.content.clear();
                        self.new_file.error = None;
                        self.read_files(out, project.clone(), now);
                        self.read_projects(out, now);
                        self.files.history = Some(FileHistory {
                            project,
                            file: one.view.id,
                            versions: Load::Idle,
                            content: Load::Idle,
                            tab: InspectorTab::Content,
                            format: ContentFormat::Rendered,
                            full_screen: false,
                            restore: Act::Idle,
                        });
                        self.read_versions(out, now);
                        self.read_content(out, now);
                    }
                    Err((f, _)) => {
                        self.new_file.error = Some(f.message);
                    }
                }
            }
            Target::ProjectPlanCreate {
                project,
                launch_provider,
                work,
            } => {
                self.new_plan.busy = false;
                match parse::<One<api::project::LocalFileView>>(result) {
                    Ok(one) => {
                        let rel_path = one.view.path.clone();
                        self.new_plan.open = false;
                        self.new_plan.title.clear();
                        self.new_plan.steps.clear();
                        self.new_plan.error = None;
                        self.screen = Screen::Section(Section::Files);
                        self.files.select_project(Some(project.clone()));
                        self.files.tab = crate::files::ProjectTab::Plans;
                        self.read_plans(out, now);
                        self.read_files(out, project.clone(), now);
                        self.read_projects(out, now);
                        self.files.history = Some(FileHistory {
                            project: project.clone(),
                            file: one.view.id,
                            versions: Load::Idle,
                            content: Load::Idle,
                            tab: InspectorTab::Content,
                            format: ContentFormat::Rendered,
                            full_screen: false,
                            restore: Act::Idle,
                        });
                        self.read_versions(out, now);
                        self.read_content(out, now);
                        if let Some(provider) = launch_provider {
                            self.launch_plan_in_provider(out, &project, &rel_path, provider, work);
                        }
                    }
                    Err((f, _)) => {
                        self.new_plan.error = Some(f.message);
                    }
                }
            }
            Target::ProjectFileMove {
                from_project,
                target_project,
            } => match parse::<One<api::project::LocalFileView>>(result) {
                Ok(one) => {
                    self.file_move_error = None;
                    self.files.select_project(Some(target_project.clone()));
                    self.files.tab = crate::files::ProjectTab::Docs;
                    self.read_projects(out, now);
                    self.read_files(out, from_project, now);
                    self.read_files(out, target_project.clone(), now);
                    self.files.history = Some(FileHistory {
                        project: target_project,
                        file: one.view.id,
                        versions: Load::Idle,
                        content: Load::Idle,
                        tab: InspectorTab::Content,
                        format: ContentFormat::Rendered,
                        full_screen: false,
                        restore: Act::Idle,
                    });
                    self.read_versions(out, now);
                    self.read_content(out, now);
                }
                Err((f, _)) => {
                    self.file_move_error = Some(f.message);
                }
            },
            Target::ProjectCreate {
                project,
                remaining_repos,
                share_team,
            } => {
                // Another dialog may be open by now: it isn't about this project.
                let is_open = self.new_project.id.as_ref() == Some(&project);
                if is_open {
                    self.new_project.busy = false;
                }
                match parse::<serde_json::Value>(result) {
                    Ok(made) => {
                        for (repo, seen) in remaining_repos {
                            let body = RepositoryProjectSet {
                                project: project.clone(),
                                name: None,
                                seen,
                            };
                            self.ask(
                                out,
                                Target::RepoManage,
                                "local_repository_project",
                                &[repo.as_str()],
                                Some(serde_json::to_value(body).expect("JSON")),
                            );
                        }
                        // Shared like every other share: held for the undo, then sent.
                        if let Some(team) = share_team {
                            let name = made["project"]["name"]
                                .as_str()
                                .map_or_else(|| self.new_project.name.clone(), str::to_owned);
                            self.hold_share_named(out, project.clone(), &name, team, now);
                        }
                        if is_open {
                            self.new_project = NewProjectState::default();
                        }
                        self.screen = Screen::Section(Section::Files);
                        self.files.select_project(Some(project.clone()));
                        self.files.tab = crate::files::ProjectTab::Docs;
                        self.read_projects(out, now);
                        self.read_repositories(out, now);
                        self.read_files(out, project, now);
                    }
                    Err((f, _)) => {
                        if is_open {
                            self.new_project.error = Some(f.message);
                        }
                    }
                }
            }
            Target::ProjectDelete(project) => {
                self.delete_project_busy = false;
                match parse::<serde_json::Value>(result) {
                    Ok(_) => {
                        self.confirm_delete_project = None;
                        self.delete_project_error = None;
                        if self.files.open.as_ref() == Some(&project) {
                            self.files.select_project(None);
                            self.files.history = None;
                            self.files.search.clear();
                        }
                        self.read_projects(out, now);
                        self.read_repositories(out, now);
                        self.read_sessions_summary(out, now);
                        if !self.plans.is_waiting() {
                            self.read_plans(out, now);
                        }
                    }
                    Err((f, _)) => {
                        self.delete_project_error = Some(f.message);
                    }
                }
            }
            Target::RepoSettings(repo) => {
                let r = parse::<One<SettingsView>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                let load = self.repo_settings.remove(&repo).unwrap_or_default();
                self.repo_settings.insert(repo, load.answer(id, r, now));
            }
            Target::TeamProjects(project) => {
                if self.files.github.read == Some(id) {
                    self.files.github.read = None;
                    if let Ok(answer) = parse::<One<api::project::Projects>>(result) {
                        self.files.github.remote =
                            answer.view.projects.into_iter().find(|p| p.id == project);
                    }
                }
            }
            Target::GithubLink(project) => {
                if self.files.github.write == Some(id) {
                    self.files.github.write = None;
                    match parse::<One<api::project::RepositoryProject>>(result) {
                        Ok(answer) if answer.view.project.id == project => {
                            self.files.github.address.clear();
                            if self.files.repo_picker == Some(crate::files::RepoPicker::Github) {
                                self.files.close_repo_picker();
                            }
                            self.files.github.remote = Some(answer.view.project);
                        }
                        Ok(answer) => {
                            let other = answer.view.project;
                            self.files.github.current = Some(api::project::ProjectRef {
                                id: other.id,
                                name: other.name,
                            });
                        }
                        Err((failure, _)) => self.files.github.error = Some(failure.message),
                    }
                }
            }
            Target::RepoManage => match parse::<serde_json::Value>(result) {
                Ok(_) => {
                    self.repo_manage_error = None;
                    self.read_repositories(out, now);
                    self.read_projects(out, now);
                    self.read_sessions_summary(out, now);
                    if !self.plans.is_waiting() {
                        self.read_plans(out, now);
                    }
                }
                Err((f, _)) => {
                    self.repo_manage_error = Some(f.message);
                }
            },
            Target::Stops => {
                let r = parse::<LocalStops>(result).map_err(|(f, _)| f);
                self.stops = std::mem::take(&mut self.stops).answer(id, r, now);
                if self.stops.generation() == id {
                    let continued_at = self.stops.data().and_then(|list| {
                        let Screen::Work(w) = &self.screen else {
                            return None;
                        };
                        if !matches!(
                            w.cont,
                            Continue::Launched { .. } | Continue::StartingLocal { .. }
                        ) {
                            return None;
                        }
                        list.stops
                            .iter()
                            .find(|s| {
                                s.session == w.session
                                    && s.state.known() == Some(StopState::Continued)
                            })
                            .map(|s| s.ended_at.unwrap_or(list.server_time))
                    });
                    if let Some(at) = continued_at {
                        self.move_continue(ContinueMove::SessionContinued { at });
                    }
                    self.notify_stops(out);
                }
            }
            Target::StopNotified(stop_id) => {
                self.notifying_stops.remove(&stop_id);
                if let Ok(one) = parse::<One<StopView>>(result)
                    && let Some(stops) = self.stops.data_mut()
                    && let Some(existing) = stops.stops.iter_mut().find(|s| s.id == stop_id)
                {
                    *existing = one.view;
                }
            }
            Target::Ledger => {
                let r = parse::<LocalLedger>(result).map_err(|(f, _)| f);
                self.ledger = std::mem::take(&mut self.ledger).answer(id, r, now);
                // A move is shown once a read asked after its answer arrives.
                self.loop_busy
                    .retain(|_, after| after.is_none_or(|g| g > id));
                if self
                    .grade_busy
                    .as_ref()
                    .is_some_and(|(_, after)| after.is_some_and(|g| g <= id))
                {
                    self.grade_busy = None;
                }
            }
            Target::Grade(takeover) => match parse::<serde_json::Value>(result) {
                Ok(_) if self.connection.may_write() => {
                    let g = self.read_ledger(out, now);
                    self.grade_busy = Some((takeover, Some(g)));
                }
                Ok(_) => self.grade_busy = None,
                Err((f, _)) => {
                    self.grade_busy = None;
                    self.grade_error = Some(f.message);
                    if self.connection.may_write() {
                        self.read_ledger(out, now);
                    }
                }
            },
            Target::LoopAct(session) => match parse::<serde_json::Value>(result) {
                Ok(_) if self.connection.may_write() => {
                    let g = self.read_ledger(out, now);
                    self.loop_busy.insert(session.clone(), Some(g));
                    if let Some(repo) = self.repo_of(&session) {
                        self.read_board(out, repo, now);
                    }
                }
                Ok(_) => {
                    self.loop_busy.remove(&session);
                }
                Err((f, _)) => {
                    // A refusal (409: the watch moved) shows what the core has now.
                    self.loop_busy.remove(&session);
                    self.loop_error = Some((session, f.message));
                    if self.connection.may_write() {
                        self.read_ledger(out, now);
                    }
                }
            },
            Target::CardAside => {
                self.aside_sent.remove(&id);
                if let Ok(list) = parse::<api::local::LocalAsides>(result) {
                    self.listed_asides(id, &list.asides);
                }
            }
            Target::LinkChoices(session) => {
                let r = parse::<One<api::local::LinkChoices>>(result).map_err(|(f, _)| f);
                self.link_choices_answered(id, &session, r, now);
            }
            Target::LinkDecide => {
                let r = parse::<One<api::local::SessionLinks>>(result).map_err(|(f, _)| f);
                self.link_answered(out, id, r, now);
            }
            Target::TeamCopy(repository) => {
                let r = result.map_err(|(f, _)| f);
                self.team_copy_answered(out, repository, r, now);
            }
            Target::JoinAll => {
                let r = parse::<api::local::LocalJoinAllAnswer>(result).map_err(|(f, _)| f);
                self.move_answered(out, id, r, now);
            }
            Target::AgentMembers(team) => {
                if let Some(size) = self.agent_team_sizes.get_mut(&team) {
                    let count = parse::<api::requests::MembersAnswer>(result)
                        .map(|answer| answer.members.len())
                        .map_err(|(failure, _)| failure);
                    *size = std::mem::take(size).answer(id, count, now);
                }
            }
            Target::Members(team) => {
                let r = parse::<api::requests::MembersAnswer>(result).map_err(|(f, _)| f);
                self.members_answered(out, id, &team, r, now);
            }
            Target::PeopleWrite(team) => {
                let answer = match result {
                    Ok(body) => crate::people::Answer::Done(body),
                    Err((failure, current)) => crate::people::Answer::Refused {
                        failure,
                        retry_after: None,
                        current: match current {
                            Some(Current::Invitation(i)) => Some(Box::new(i)),
                            _ => None,
                        },
                    },
                };
                self.people_answered(out, id, &team, answer, now);
            }
            Target::StopDrop(_) => {
                if result.is_ok() && self.connection.may_write() {
                    self.read_stops(out, now);
                }
            }
            Target::MachineSettings => {
                let r = parse::<MachineSettings>(result).map_err(|(f, _)| f);
                self.machine_settings =
                    std::mem::take(&mut self.machine_settings).answer(id, r, now);
                if self.machine_settings.generation() == id {
                    self.notify_stops(out);
                }
            }
            Target::MachineSettingsChange => {
                self.settings_save_busy = false;
                let asked = self.link_questions();
                match parse::<MachineSettings>(result) {
                    Ok(saved) => {
                        self.settings_save_error = None;
                        self.machine_settings = Load::Shown(crate::load::Shown {
                            data: saved,
                            at: now,
                            generation: id,
                        });
                    }
                    Err((f, current)) => {
                        if let Some(Current::MachineSettings(fresh)) = current {
                            self.machine_settings = Load::Shown(crate::load::Shown {
                                data: fresh,
                                at: now,
                                generation: id,
                            });
                        }
                        self.settings_save_error = Some(f.message);
                    }
                }
                // The core sends its questions, or none, with the summary.
                if self.link_questions() != asked && self.connection.may_write() {
                    self.read_sessions_summary(out, now);
                }
            }
            Target::ReviewStart(session) => {
                self.review_busy = None;
                match parse::<LocalReviewStarted>(result) {
                    Ok(started) => out.push(Out::OpenTerminal {
                        folder: started.folder,
                        command: started.command,
                    }),
                    Err((f, _)) => self.review_error = Some((session, f.message)),
                }
            }
            Target::ContinueStart => match parse::<ContinueStarted>(result) {
                Ok(started) => {
                    let folder = started.folder.clone();
                    let command = launch_script_command(&started.script);
                    self.move_continue(ContinueMove::LocalStarted {
                        generation: id,
                        result: Ok(started),
                    });
                    out.push(Out::OpenTerminal { folder, command });
                    if self.connection.may_write() {
                        self.read_stops(out, now);
                        if let Screen::Work(w) = &self.screen
                            && let Some(repo) = self.repo_of(&w.session)
                        {
                            self.read_board(out, repo, now);
                        }
                    }
                }
                Err(err) => {
                    self.move_continue(ContinueMove::LocalStarted {
                        generation: id,
                        result: Err(refused(err)),
                    });
                }
            },
        }
    }

    /// Emits one system notification per open unnotified stop reported by the core, then records
    /// `notified_at` in the core via `local_stop_notified` so restarts never notify twice.
    fn notify_stops(&mut self, out: &mut Vec<Out>) {
        if self.machine_settings.is_waiting() {
            return;
        }
        let Some(stops) = self.stops.data().map(|l| l.stops.clone()) else {
            return;
        };
        let pref = self.continue_with_setting();
        let all_rows = self.rows();
        let names = self.project_names();
        for stop in stops {
            let Some(state) = stop.state.known() else {
                continue;
            };
            if !should_notify(state, stop.notified_at.map(Into::into)) {
                continue;
            }
            if !self.notifying_stops.insert(stop.id.clone()) {
                continue;
            }
            let agent = crate::now::agent_name(&stop.agent);
            let place = names
                .get(&stop.repository)
                .cloned()
                .or_else(|| {
                    all_rows
                        .iter()
                        .find(|r| r.session == stop.session)
                        .map(|r| r.project.clone())
                })
                .or_else(|| {
                    self.repositories.data().and_then(|list| {
                        list.repositories
                            .iter()
                            .find(|r| r.repository.id == stop.repository)
                            .map(|r| r.repository.name.clone())
                    })
                })
                .unwrap_or_else(|| "your project".into());
            let at = hh_mm(stop.stopped_at.into(), self.offset);
            let (title, body) = match stop.kind.known() {
                Some(StopKind::Limit) => (
                    format!("{agent} stopped at its usage limit"),
                    format!("{agent} stopped at its usage limit at {at} in {place}."),
                ),
                Some(StopKind::Billing) => (
                    format!("{agent} stopped for billing"),
                    format!("{agent} stopped for billing at {at} in {place}."),
                ),
                Some(StopKind::Error) => (
                    format!("{agent} stopped with an error"),
                    format!("{agent} stopped with an error at {at} in {place}."),
                ),
                Some(StopKind::LeaseRanOut) => (
                    format!("{agent} went quiet"),
                    format!("{agent} went quiet at {at} in {place}."),
                ),
                None => (
                    format!("{agent} stopped"),
                    format!("{agent} stopped at {at} in {place}."),
                ),
            };
            let action = match pref.agent() {
                _ if !self.offers_continue() => None,
                Some(target) if Some(target) != stop.agent.known() => Some((
                    format!("continue:{}", target.as_str()),
                    format!("Continue in {}", target.label()),
                )),
                _ => Some(("continue:ask".into(), "Continue…".into())),
            };
            out.push(Out::Notify {
                title,
                body,
                tag: crate::notifications::session_tag(&stop.session),
                action,
            });
            if self.connection.may_write() {
                self.ask(
                    out,
                    Target::StopNotified(stop.id.clone()),
                    "local_stop_notified",
                    &[stop.id.as_str()],
                    None,
                );
            }
        }
    }
}

fn refused(e: (Failure, Option<Current>)) -> Refused {
    Refused {
        failure: e.0,
        current: e.1,
    }
}

// Built once per answer and taken apart at once; boxing it would buy nothing.
#[allow(clippy::result_large_err)]
fn parse<T: DeserializeOwned>(
    result: Result<serde_json::Value, (Failure, Option<Current>)>,
) -> Result<T, (Failure, Option<Current>)> {
    let body = result?;
    serde_json::from_value(body).map_err(|e| {
        (
            Failure {
                message: format!("The core's answer couldn't be read: {e}."),
                code: None,
                status: 200,
            },
            None,
        )
    })
}

fn failure(status: u16, body: serde_json::Value) -> (Failure, Option<Current>) {
    match serde_json::from_value::<ErrorBody>(body) {
        Ok(e) => (
            Failure {
                message: e.error.message,
                code: Some(e.error.code.as_str().to_owned()),
                status,
            },
            e.current,
        ),
        Err(_) => (
            Failure {
                message: format!("The core answered {status}."),
                code: None,
                status,
            },
            None,
        ),
    }
}

/// The state of the three first steps of a tool, read from the core's data each time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstSteps {
    /// The hooks are in the file.
    pub written: bool,
    /// The first event arrived.
    pub first_event: bool,
    /// A session of this tool is on a board.
    pub first_turn: bool,
}

impl AppModel {
    /// The first steps of `tool`, from what the core says now.
    pub fn first_steps(&self, tool: Agent) -> FirstSteps {
        let word = self
            .tool_views()
            .iter()
            .find(|t| t.tool.known() == Some(tool))
            .and_then(|t| t.connection.known());
        FirstSteps {
            written: word.is_some_and(|w| w != ConnectionWord::NotConnected),
            first_event: word == Some(ConnectionWord::Connected),
            first_turn: self
                .rows()
                .iter()
                .any(|r| r.session_view.agent.known() == Some(tool)),
        }
    }

    /// Whether to show the first-open screen at start: the core says no tool is connected and
    /// no work exists. Decided from the core's data; the app keeps no file.
    pub fn is_first_open(&self) -> bool {
        self.tools.data().is_some_and(|t| {
            t.tools
                .iter()
                .all(|t| t.connection.known() == Some(ConnectionWord::NotConnected))
        }) && self.rows().is_empty()
    }

    /// Ask for notification permission once per run; the app calls this at start.
    pub fn ask_notifications(&mut self, out: &mut Vec<Out>) {
        if self.notification_access.ask() {
            out.push(Out::AskNotifications);
        }
    }

    /// Go to the first-open screen if it applies; the app calls this once the first answers
    /// are in.
    pub fn welcome_if_first_open(&mut self) {
        if self.is_first_open() && self.screen == Screen::Section(Section::Now) {
            self.onboarding_step = if self.account.signed_in().is_some() {
                OnboardingStep::Providers
            } else {
                OnboardingStep::SignIn
            };
            self.screen = Screen::Welcome;
        }
    }
}

/// The server time of an answer, if it carries one.
pub fn server_time(body: &serde_json::Value) -> Option<Time> {
    body.get("server_time")
        .and_then(serde_json::Value::as_i64)
        .map(Time)
}

mod media;
mod people;
pub use media::MediaTarget;

#[cfg(test)]
mod tests;
