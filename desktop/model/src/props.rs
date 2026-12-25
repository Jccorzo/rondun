//! What each view is given (props) and what it gives back (actions), built from [`AppModel`] at
//! a moment. Views draw props as they are: every word, count and tone is decided here or by the
//! core, never in a view.

use std::collections::BTreeMap;

use hot_ui::{HotAction, HotValue};
use rules::ClosedList;
use rules::Millis;
use rules::project_file::PlanStep;
use rules::session::Agent;
use rules::setup::{ConnectionWord, DiffSide, SetupChange};

use crate::account::{AccountProps, TeamItemProps};
use crate::app::{
    AppModel, DemoPhase, Msg, NewProjectRepoFilter, OnboardingStep, Screen, Section, SettingsTab,
    ThemeChoice,
};
use crate::clock::{hh_mm, when};
use crate::connection::Connection;
use crate::files::{FilesViewMode, NeedKind};
use crate::load::{Load, Look};
use crate::now::{Group, Order, Row, history_rows, now_rows};
use crate::plans::PlanFile;
use crate::review::{Review, apply_label};
use crate::style::{StateStyle, Tone};
use crate::work::{
    Continue, DOES_NOT_GET, GETS, WorkTab, continue_command, launch_script_command,
    manual_continue_command,
};

/// Everything a view can ask for.
#[derive(Clone, Debug, PartialEq, HotAction)]
pub enum Action {
    ShowNow,
    ShowHistory,
    SetHistorySearch(String),
    SetPlansSearch(String),
    SetProjectsSearch(String),
    /// Every plan of the workspace, from every provider.
    ShowPlans,
    SetPlansOrder(crate::plans::PlansOrder),
    ShowTools,
    ShowSettings,
    LookForTools,
    /// A provider's word, such as `claude-code`.
    Connect(String),
    Disconnect(String),
    /// `None`: every folder; else one folder.
    SetScope(Option<String>),
    Apply,
    CancelReview,
    Copy(String),
    /// A session id.
    OpenWork(String),
    /// Open Session Detail directly on the Handover tab.
    OpenWorkHandover(String),
    SetWorkTab(WorkTab),
    Back,
    OpenContinue,
    PickTool(String),
    StartContinue,
    /// One-click fenced handover from Session Detail (`POST /v0/local/continue/start`).
    StartLocalContinue,
    /// One-click fenced handover from a Hero callout card or Sessions row.
    QuickContinue {
        session: String,
        tool: Option<String>,
    },
    /// "Ask <provider> to review": a session id and the provider's word.
    AskReview {
        session: String,
        tool: String,
    },
    /// "Pause and save" on a session's loop warning.
    PauseAndSave(String),
    /// "Dismiss" on a session's loop warning.
    DismissLoop(String),
    /// Save the machine's default handover provider in Settings → General.
    SetContinueWith(String),
    /// Turn "Share counts with rondun's owner" on or off (pilot only).
    SetShareCounts(bool),
    /// Turn the questions about where stopped work went on, on or off.
    SetLinkQuestions(bool),
    /// The answer to the restatement question: the takeover and the grade's word.
    GradeRestatement(String, String),
    /// "Report this to rondun's owner" (pilot only).
    ReportToOwner,
    OpenTerminal,
    CancelContinue,
    SetOrder(Order),
    /// A pill filter of Sessions.
    SetSessionsFilter(crate::now::Filter),
    /// Sessions shows only this person's sessions; `None`: everyone's.
    FilterPerson(Option<crate::now::Whose>),
    /// A session chosen on Sessions (its id): it shows beside the list.
    SelectSession(String),
    /// Start at login: on (`true`) or off.
    SetStartAtLogin(bool),
    ShowFiles,
    /// A project's id.
    OpenProject(String),
    /// A project's id and a file's id (single click: open in the side inspector).
    OpenFileHistory(String, String),
    /// A project's id and a file's id (double click: open in the full-screen reader).
    OpenPlanFile(String, String),
    OpenFileFullScreen(String, String),
    /// Toggle full-screen mode for the currently selected file.
    SetFileFullScreen(bool),
    /// Switch between Content and Versions in the File Inspector.
    SetInspectorTab(crate::files::InspectorTab),
    /// Switch between styled Markdown preview and raw source text.
    SetContentFormat(crate::files::ContentFormat),
    /// Approve a provider's hooks directly (e.g. Codex trust).
    ApproveTool(String),
    /// A project's id and the choice's word (`put_back`, `delete_them`).
    FolderDecision(String, String),
    /// A project's id; kept on this machine (`true`) or not.
    SetFollow(String, bool),
    /// [Share with <team>] on a card of Sessions or on Projects (the project's id and the team's
    /// id): held until the time to undo it is over.
    HoldShare(String, String),
    /// An answer to the two versions of a file on a card of Sessions (the project's id, the
    /// copy's id, the answer's word): held until the time to undo it is over.
    HoldResolve {
        project: String,
        copy: String,
        answer: String,
    },
    /// An answer about a team's copy of a repository (the repository's id, the answer's word,
    /// and for `team` the team's id): held until the time to undo it is over.
    HoldTeamCopy {
        repo: String,
        answer: String,
        team: Option<String>,
    },
    /// Where new repositories go (`rules::settings::NewRepositories`'s word).
    SetNewRepositories(String),
    /// "Move to a team": the one list.
    OpenMoveList,
    CloseMoveList,
    /// A team's id.
    SetMoveTeam(String),
    /// A repository's id: ticked or not.
    ToggleMoveRepo(String),
    /// `rules::moves::MoveHistory`'s word.
    SetMoveHistory(String),
    /// [Move to <team>]: held until the time to undo it is over.
    HoldMove,
    /// A card chosen on Sessions, by its id.
    SelectCard(String),
    /// The quiet button of a card: the card's word, its subject, the mark of its subject now,
    /// its title, and until when (a stopped card waits until its usage limit resets).
    PutAside {
        card: String,
        subject: String,
        mark: String,
        title: String,
        until: Option<i64>,
    },
    /// [Bring back] on a card put aside: the card's word and its subject.
    BringBack {
        card: String,
        subject: String,
    },
    /// "Show" or "Hide" the cards put aside.
    ShowAside(bool),
    /// The picker that links a session, by its id, to another one.
    OpenLinks(String),
    CloseLinks,
    /// What is typed in the picker's search.
    SetLinkSearch(String),
    /// A session chosen in the picker: the work went on there, or came from there, after this
    /// stop.
    PickLink {
        went_on: bool,
        other: String,
        stopped_at: i64,
    },
    /// An arrow key in the picker: the choice below the chosen one, or above it.
    StepLink {
        down: bool,
    },
    /// The plan that goes with the link: its file's id.
    PickLinkPlan(String),
    /// [Link sessions] in the picker.
    SendLink,
    /// What the person said about a pair of sessions (`rules::session_link::LinkState`'s word),
    /// on the session `on`.
    DecideLink {
        on: String,
        from: String,
        to: String,
        stopped_at: i64,
        /// Set for an earlier stop, which the session worked past.
        back_at: Option<i64>,
        decision: String,
    },
    /// [Dismiss] on the question where a session's work went on.
    DismissLinks(String),
    /// [Undo] on the line at the bottom of a screen.
    Undo,
    /// The person points at that line, or it has the focus: it stays. `false`: no longer.
    PointUndoLine(bool),
    /// The close mark of that line.
    CloseUndoLine,
    /// "…" on a plan (the project's id, the file's id): opens its menu, or closes it.
    OpenPlanMenu {
        project: String,
        file: String,
    },
    /// "Add a wait…" and "Make it part of…" in the menu of a plan.
    OpenPlanPicker {
        project: String,
        file: String,
        pick: crate::plans::PickFor,
    },
    /// Up and Down in the menu or the picker of a plan.
    StepPlanGesture {
        down: bool,
    },
    SetPlanPickSearch(String),
    /// "Something a person does…" in the picker; `false`: Back.
    PickPerson {
        open: bool,
    },
    /// Who does it: the id of a person of the team, `None` for the reader.
    PickPlanWho(Option<String>),
    SetPlanPickWhat(String),
    /// One change of the lines about order in a plan's file.
    ChangePlan {
        project: String,
        file: String,
        ask: crate::plans::PlanAsk,
    },
    /// A key on Sessions; `typing`: a text field has the focus.
    SessionsKey {
        key: crate::sessions::SessionsKey,
        typing: bool,
    },
    /// A project's id, a file's id and the version's number.
    RestoreVersion(String, String, i64),
    /// Opens a folder or a file with the system's own program.
    OpenPath(String),
    /// Shows a file in the system's file manager.
    RevealPath(String),
    /// Account: sign this computer in, cancel that, or sign it out.
    SignIn,
    CancelSignIn,
    SignOut,
    /// Opens a web page (the sign-in's approval page or web dashboard).
    OpenUrl(String),
    /// Looks for a newer version of rondun.
    CheckForUpdates,
    /// Updates rondun to the version that is ready.
    Update,
    /// Onboarding.
    SetOnboardingStep(OnboardingStep),
    ChooseLocalOnly,
    FinishOnboarding,
    SetDemoPhase(DemoPhase),
    ToggleOnboardingCli,
    SetFileOrder(crate::files::FileOrder),
    /// "Order" in the tab of a project's plans.
    ShowPlanOrder,
    /// "← Plans" over a plan opened from there: back to its row.
    BackToPlans,
    /// A plan's file: its row has the focus now, or gets it.
    PlanAt(String),
    /// An arrow key in a list of plans: the row below, or above.
    StepPlan {
        down: bool,
    },
    TogglePlanFiles,
    ToggleCompletedSteps,
    SetProjectTab(crate::files::ProjectTab),
    /// Freeing a project's space: tick a file (its id), clear the ticks, and the buttons that
    /// ask first (a folder's path, a deleted file's id), then yes or cancel.
    ToggleFileSelected(String),
    ClearFileSelection,
    AskDeleteSelected,
    AskDeleteFolder(String),
    AskPurgeFile(String),
    AskEmptyDeleted,
    AskPurgeVersions,
    ConfirmFreeSpace,
    CancelFreeSpace,
    /// Project file tree, search & create file.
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
    CreateNewFile,
    /// Start a new plan modal & launching saved plans in a coding provider.
    OpenNewPlan(Option<String>, Option<String>),
    CloseNewPlan,
    TogglePlanProjects,
    TogglePlanSettings,
    SetNewPlanProject(String),
    SetNewPlanTitle(String),
    SetNewPlanSteps(String),
    SetNewPlanShared(bool),
    SetNewPlanProvider(String),
    CreateNewPlan(bool),
    WebPlans(String, bool),
    StartPlanWithProvider {
        project: String,
        file_path: String,
        provider: String,
    },
    ReadLaunchModels(String),
    /// The model a provider is started with; `None` is the provider's own setting.
    SetLaunchModel {
        tool: String,
        model: Option<String>,
    },
    /// What is typed in a provider's model field.
    TypeLaunchModel {
        tool: String,
        text: String,
    },
    /// The effort a provider is started with; `None` is the provider's own setting.
    SetLaunchEffort {
        tool: String,
        effort: Option<String>,
    },
    /// Workspace / team switcher & native create team.
    ToggleTeamMenu,
    ToggleInspector,
    ToggleAgentsNow,
    CloseTeamMenu,
    DismissOverlay,
    SelectTeam(Option<String>),
    SelectLocalWorkspace,
    /// Repository management actions from Project → Repositories tab.
    MoveRepoProject {
        repo: String,
        from_project: String,
        to_project: String,
    },
    LinkExistingRepo {
        repo: String,
        from_project: Option<String>,
        to_project: String,
    },
    UnlinkRepoProject(String),
    JoinRepoTeam {
        repo: String,
        team: String,
    },
    LeaveRepoTeam(String),
    MoveProjectFile {
        from_project: String,
        file: String,
        to_project: String,
    },
    AskDeleteProject(String),
    CancelDeleteProject,
    ConfirmDeleteProject(String),
    OpenCreateTeam,
    CloseCreateTeam,
    SetCreateTeamName(String),
    CreateTeam,
    /// Native New Project modal.
    OpenNewProject,
    CloseNewProject,
    SetNewProjectName(String),
    SetNewProjectQuery(String),
    SetNewProjectFilter(NewProjectRepoFilter),
    SetNewProjectTeam(Option<String>),
    ToggleNewProjectRepo(String),
    SubmitNewProject,
    TrackFolderForNewProject,
    OpenSettingsRepositories,
    /// Add repo / folder picker modal.
    OpenAddRepoForProject(String),
    ScanRepositories,
    CloseAddRepo,
    PickFolder,
    /// Get, Free or Cancel of a big file: project id, file id, and the action's word.
    PresenceAct(String, String, String),
    /// "Auto-download project files up to", in bytes.
    SetFetchUpTo(i64),
    /// Add a file from this machine to the open project, with the file picker.
    PickProjectFile,
    /// Files from this machine dropped on the open project's list, as full paths.
    PutProjectFiles(Vec<String>),
    SetAddRepoFolder(String),
    ClearNewProjectFolder,
    SubmitAddRepo,
    /// Settings tabs & theme.
    SetSettingsTab(SettingsTab),
    ToggleRepoAdvanced(String),
    SetTheme(ThemeChoice),
    /// The People screen of a team (its id): from the sidebar.
    OpenPeople(String),
    OpenInvite(String),
    ToggleInviteForm,
    /// "Invite people…" in All workspaces, with several teams: ask which.
    AskInviteTeam,
    SetPeopleEmail(String),
    /// `member` or `admin`.
    SetPeopleRole(String),
    InviteByEmail,
    CreateInvitationLink,
    /// An invitation's id.
    ResendInvitation(String),
    RevokeInvitation(String),
}

impl Action {
    /// The message for the model. `new_id` makes a fresh takeover id (a UUID) when one is
    /// needed; the model itself has no source of randomness.
    pub fn msg(self, now: Millis, new_id: impl FnOnce() -> String) -> Option<Msg> {
        let tool = |w: &str| Agent::parse(w);
        Some(match self {
            Action::ShowNow => Msg::Show {
                section: Section::Now,
                now,
            },
            Action::SetHistorySearch(q) => Msg::SetHistorySearch(q),
            Action::SetPlansSearch(q) => Msg::SetPlansSearch(q),
            Action::SetProjectsSearch(q) => Msg::SetProjectsSearch(q),
            Action::ShowHistory => Msg::Show {
                section: Section::History,
                now,
            },
            Action::ShowPlans => Msg::Show {
                section: Section::Plans,
                now,
            },
            Action::SetPlansOrder(order) => Msg::SetPlansOrder(order),
            Action::ShowTools => Msg::Show {
                section: Section::Tools,
                now,
            },
            Action::ShowSettings => Msg::Show {
                section: Section::Settings,
                now,
            },
            Action::LookForTools => Msg::LookForTools { now },
            Action::Connect(w) => Msg::Connect {
                tool: tool(&w)?,
                now,
            },
            Action::Disconnect(w) => Msg::Disconnect {
                tool: tool(&w)?,
                now,
            },
            Action::SetScope(folder) => Msg::SetScope { folder, now },
            Action::Apply => Msg::Apply { now },
            Action::CancelReview => Msg::CancelReview,
            Action::Copy(text) => Msg::Copy(text),
            Action::OpenWork(id) => Msg::OpenWork {
                session: api::SessionId::new(id),
            },
            Action::OpenWorkHandover(id) => Msg::OpenWorkHandover {
                session: api::SessionId::new(id),
            },
            Action::SetWorkTab(tab) => Msg::SetWorkTab(tab),
            Action::Back => Msg::Back,
            Action::OpenContinue => Msg::OpenContinue,
            Action::PickTool(w) => Msg::PickTool(tool(&w)?),
            Action::StartContinue => Msg::Continue {
                takeover: api::TakeoverId::new(new_id()),
                now,
            },
            Action::StartLocalContinue => Msg::StartLocalContinue { now },
            Action::QuickContinue { session, tool } => Msg::QuickContinue {
                session: api::SessionId::new(session),
                tool: match tool {
                    Some(w) => Some(Agent::parse(&w)?),
                    None => None,
                },
                now,
            },
            Action::AskReview { session, tool } => Msg::AskReview {
                session: api::SessionId::new(session),
                tool: Agent::parse(&tool)?,
                now,
            },
            Action::PauseAndSave(session) => Msg::PauseAndSave {
                session: api::SessionId::new(session),
                now,
            },
            Action::DismissLoop(session) => Msg::DismissLoop {
                session: api::SessionId::new(session),
                now,
            },
            Action::SetShareCounts(on) => Msg::SetShareCounts { on, now },
            Action::SetLinkQuestions(on) => Msg::SetLinkQuestions { on, now },
            Action::GradeRestatement(takeover, grade) => Msg::GradeRestatement {
                takeover: api::TakeoverId::new(takeover),
                grade: grade.parse().ok()?,
                now,
            },
            Action::ReportToOwner => Msg::ReportToOwner,
            Action::SetContinueWith(w) => Msg::SetContinueWith {
                choice: rules::settings::ContinueWith::parse(&w)?,
                now,
            },
            Action::OpenTerminal => Msg::OpenTerminal,
            Action::CancelContinue => Msg::CancelContinue { now },
            Action::SetOrder(order) => Msg::SetOrder(order),
            Action::SetSessionsFilter(f) => Msg::SetSessionsFilter(f),
            Action::FilterPerson(p) => Msg::FilterPerson(p),
            Action::SelectSession(id) => Msg::SelectSession(api::SessionId::new(id)),
            Action::SetStartAtLogin(on) => Msg::AskStartAtLogin(on),
            Action::ShowFiles => Msg::Show {
                section: Section::Files,
                now,
            },
            Action::OpenProject(p) => Msg::OpenProject {
                project: api::ProjectId::new(p),
                now,
            },
            Action::OpenFileHistory(p, f) => Msg::OpenFileHistory {
                project: api::ProjectId::new(p),
                file: api::ProjectFileId::new(f),
                now,
            },
            Action::OpenPlanFile(p, f) => Msg::OpenPlanFile {
                project: api::ProjectId::new(p),
                file: api::ProjectFileId::new(f),
                now,
            },
            Action::OpenFileFullScreen(p, f) => Msg::OpenFileFullScreen {
                project: api::ProjectId::new(p),
                file: api::ProjectFileId::new(f),
                now,
            },
            Action::SetFileFullScreen(full) => Msg::SetFileFullScreen(full),
            Action::SetInspectorTab(tab) => Msg::SetInspectorTab(tab),
            Action::SetContentFormat(fmt) => Msg::SetContentFormat(fmt),
            Action::ApproveTool(t) => Msg::ApproveTool {
                tool: Agent::parse(&t)?,
                now,
            },
            Action::FolderDecision(p, choice) => Msg::FolderDecision {
                project: api::ProjectId::new(p),
                choice: rules::project::FolderChoice::parse(&choice)?,
                now,
            },
            Action::HoldShare(p, t) => Msg::HoldShare {
                project: api::ProjectId::new(p),
                team: api::TeamId::new(t),
                now,
            },
            Action::HoldResolve {
                project,
                copy,
                answer,
            } => Msg::HoldResolve {
                project: api::ProjectId::new(project),
                copy: api::ProjectFileId::new(copy),
                answer: rules::project_file::CopyAnswer::parse(&answer)?,
                now,
            },
            Action::HoldTeamCopy { repo, answer, team } => Msg::HoldTeamCopy {
                repository: api::RepositoryId::new(repo),
                answer: rules::attention::TeamCopyAnswer::parse(&answer)?,
                team: team.map(api::TeamId::new),
                now,
            },
            Action::SetNewRepositories(w) => Msg::SetNewRepositories {
                choice: rules::settings::NewRepositories::parse(&w)?,
                now,
            },
            Action::OpenMoveList => Msg::OpenMoveList,
            Action::CloseMoveList => Msg::CloseMoveList,
            Action::SetMoveTeam(t) => Msg::SetMoveTeam(api::TeamId::new(t)),
            Action::ToggleMoveRepo(r) => Msg::ToggleMoveRepo(api::RepositoryId::new(r)),
            Action::SetMoveHistory(w) => Msg::SetMoveHistory(rules::moves::MoveHistory::parse(&w)?),
            Action::HoldMove => Msg::HoldMove { now },
            Action::SelectCard(id) => Msg::SelectCard(id),
            Action::PutAside {
                card,
                subject,
                mark,
                title,
                until,
            } => Msg::PutAside {
                card: rules::attention::Card::parse(&card)?,
                subject,
                mark,
                title,
                until: until.map(Millis),
                now,
            },
            Action::BringBack { card, subject } => Msg::BringBack {
                card: rules::attention::Card::parse(&card)?,
                subject,
                now,
            },
            Action::ShowAside(on) => Msg::ShowAside(on),
            Action::OpenLinks(s) => Msg::OpenLinks {
                session: api::SessionId::new(s),
                now,
            },
            Action::CloseLinks => Msg::CloseLinks,
            Action::SetLinkSearch(text) => Msg::SetLinkSearch(text),
            Action::PickLink {
                went_on,
                other,
                stopped_at,
            } => Msg::PickLink(crate::links::LinkPick {
                went_on,
                other: api::SessionId::new(other),
                stopped_at: api::Time(stopped_at),
            }),
            Action::StepLink { down } => Msg::StepLink { down },
            Action::PickLinkPlan(file) => Msg::PickLinkPlan(api::ProjectFileId::new(file)),
            Action::SendLink => Msg::SendLink,
            Action::DecideLink {
                on,
                from,
                to,
                stopped_at,
                back_at,
                decision,
            } => Msg::DecideLink {
                on: api::SessionId::new(on),
                decision: api::local::LinkDecision {
                    from: api::SessionId::new(from),
                    to: api::SessionId::new(to),
                    stopped_at: api::Time(stopped_at),
                    back_at: back_at.map(api::Time),
                    decision: rules::session_link::LinkState::parse(&decision)?.into(),
                    plan: None,
                },
            },
            Action::DismissLinks(s) => Msg::DismissLinks(api::SessionId::new(s)),
            Action::Undo => Msg::Undo { now },
            Action::PointUndoLine(on) => Msg::PointUndoLine { on, now },
            Action::CloseUndoLine => Msg::CloseUndoLine { now },
            Action::OpenPlanMenu { project, file } => Msg::OpenPlanMenu {
                plan: PlanFile::new(project, file),
                now,
            },
            Action::OpenPlanPicker {
                project,
                file,
                pick,
            } => Msg::OpenPlanPicker {
                plan: PlanFile::new(project, file),
                pick,
                now,
            },
            Action::StepPlanGesture { down } => Msg::StepPlanGesture { down },
            Action::SetPlanPickSearch(q) => Msg::SetPlanPickSearch(q),
            Action::PickPerson { open } => Msg::PickPerson { open },
            Action::PickPlanWho(who) => Msg::PickPlanWho(who),
            Action::SetPlanPickWhat(what) => Msg::SetPlanPickWhat(what),
            Action::ChangePlan { project, file, ask } => Msg::ChangePlan {
                plan: PlanFile::new(project, file),
                ask,
                now,
            },
            Action::SessionsKey { key, typing } => Msg::SessionsKey { key, typing, now },
            Action::SetFollow(p, on) => Msg::SetFollow {
                project: api::ProjectId::new(p),
                follow: if on {
                    rules::project::Follow::On
                } else {
                    rules::project::Follow::Off
                },
                now,
            },
            Action::RestoreVersion(p, f, n) => Msg::RestoreVersion {
                project: api::ProjectId::new(p),
                file: api::ProjectFileId::new(f),
                n,
                now,
            },
            Action::OpenPath(path) => Msg::OpenPath(path),
            Action::RevealPath(path) => Msg::RevealPath(path),
            Action::SignIn => Msg::AskSignIn,
            Action::CancelSignIn => Msg::CancelSignIn,
            Action::SignOut => Msg::AskSignOut,
            Action::OpenUrl(url) => Msg::OpenUrl(url),
            Action::CheckForUpdates => Msg::CheckForUpdates { now },
            Action::Update => Msg::UpdateNow,
            Action::SetOnboardingStep(step) => Msg::SetOnboardingStep { step, now },
            Action::ChooseLocalOnly => Msg::ChooseLocalOnly,
            Action::FinishOnboarding => Msg::FinishOnboarding { now },
            Action::SetDemoPhase(phase) => Msg::SetDemoPhase(phase),
            Action::ToggleOnboardingCli => Msg::ToggleOnboardingCli,
            Action::ShowPlanOrder => Msg::ShowPlanOrder,
            Action::BackToPlans => Msg::BackToPlans { now },
            Action::PlanAt(file) => Msg::PlanAt(api::ProjectFileId::new(file)),
            Action::StepPlan { down } => Msg::StepPlan { down, now },
            Action::SetFileOrder(order) => Msg::SetFileOrder(order),
            Action::TogglePlanFiles => Msg::TogglePlanFiles,
            Action::ToggleCompletedSteps => Msg::ToggleCompletedSteps,
            Action::SetProjectTab(tab) => Msg::SetProjectTab(tab),
            Action::ToggleFileSelected(f) => Msg::ToggleFileSelected(api::ProjectFileId::new(f)),
            Action::ClearFileSelection => Msg::ClearFileSelection,
            Action::AskDeleteSelected => Msg::AskDeleteSelected,
            Action::AskDeleteFolder(folder) => Msg::AskDeleteFolder(folder),
            Action::AskPurgeFile(f) => Msg::AskPurgeFile(api::ProjectFileId::new(f)),
            Action::AskEmptyDeleted => Msg::AskEmptyDeleted,
            Action::AskPurgeVersions => Msg::AskPurgeVersions,
            Action::ConfirmFreeSpace => Msg::ConfirmFreeSpace,
            Action::CancelFreeSpace => Msg::CancelFreeSpace,
            Action::SetFilesViewMode(mode) => Msg::SetFilesViewMode(mode),
            Action::ToggleDir(dir) => Msg::ToggleDir(dir),
            Action::SetRepoPicker(tab) => Msg::SetRepoPicker(tab),
            Action::SetRepoQuery(query) => Msg::SetRepoQuery(query),
            Action::ToggleProjectOptions => Msg::ToggleProjectOptions,
            Action::SetGithubAddress(value) => Msg::SetGithubAddress(value),
            Action::LinkGithub => Msg::LinkGithub,
            Action::SetFileSearch(q) => Msg::SetFileSearch(q),
            Action::OpenNewFile => Msg::OpenNewFile,
            Action::CloseNewFile => Msg::CloseNewFile,
            Action::SetNewFilePath(p) => Msg::SetNewFilePath(p),
            Action::SetNewFileContent(c) => Msg::SetNewFileContent(c),
            Action::CreateNewFile => Msg::CreateNewFile { now },
            Action::OpenNewPlan(project, title) => Msg::OpenNewPlan {
                project: project.map(api::ProjectId::new),
                title,
                now,
            },
            Action::CloseNewPlan => Msg::CloseNewPlan,
            Action::TogglePlanProjects => Msg::TogglePlanProjects,
            Action::TogglePlanSettings => Msg::TogglePlanSettings,
            Action::SetNewPlanProject(p) => Msg::SetNewPlanProject(api::ProjectId::new(p)),
            Action::SetNewPlanTitle(t) => Msg::SetNewPlanTitle(t),
            Action::SetNewPlanSteps(s) => Msg::SetNewPlanSteps(s),
            Action::SetNewPlanShared(shared) => Msg::SetNewPlanShared(shared),
            Action::SetNewPlanProvider(w) => Msg::SetNewPlanProvider(Agent::parse(&w)?),
            Action::CreateNewPlan(launch) => Msg::CreateNewPlan { launch, now },
            Action::WebPlans(p, enable) => {
                Msg::WebPlans(api::ProjectId::new(p), enable, api::LaunchId::new(new_id()))
            }
            Action::StartPlanWithProvider {
                project,
                file_path,
                provider,
            } => Msg::StartPlanWithProvider {
                project: api::ProjectId::new(project),
                file_path,
                provider: Agent::parse(&provider)?,
            },
            Action::ReadLaunchModels(tool) => Msg::ReadLaunchModels(Agent::parse(&tool)?),
            Action::SetLaunchModel { tool, model } => Msg::SetLaunchModel {
                tool: Agent::parse(&tool)?,
                model,
            },
            Action::TypeLaunchModel { tool, text } => Msg::TypeLaunchModel {
                tool: Agent::parse(&tool)?,
                text,
            },
            Action::SetLaunchEffort { tool, effort } => Msg::SetLaunchEffort {
                tool: Agent::parse(&tool)?,
                effort: match effort {
                    Some(word) => Some(rules::launch::Effort::parse(&word)?),
                    None => None,
                },
            },
            Action::ToggleInspector => Msg::ToggleInspector,
            Action::ToggleAgentsNow => Msg::ToggleAgentsNow,
            Action::ToggleTeamMenu => Msg::ToggleTeamMenu,
            Action::CloseTeamMenu => Msg::CloseTeamMenu,
            Action::DismissOverlay => Msg::DismissOverlay,
            Action::SelectTeam(id) => Msg::SelectTeam(id.map(api::TeamId::new)),
            Action::SelectLocalWorkspace => Msg::SelectLocalWorkspace,
            Action::MoveRepoProject {
                repo,
                from_project,
                to_project,
            } => Msg::MoveRepoProject {
                repo: api::RepositoryId::new(repo),
                from_project: api::ProjectId::new(from_project),
                to_project: api::ProjectId::new(to_project),
                now,
            },
            Action::LinkExistingRepo {
                repo,
                from_project,
                to_project,
            } => Msg::LinkExistingRepo {
                repo: api::RepositoryId::new(repo),
                from_project: from_project.map(api::ProjectId::new),
                to_project: api::ProjectId::new(to_project),
                now,
            },
            Action::UnlinkRepoProject(repo) => Msg::UnlinkRepoProject {
                repo: api::RepositoryId::new(repo),
                now,
            },
            Action::JoinRepoTeam { repo, team } => Msg::JoinRepoTeam {
                repo: api::RepositoryId::new(repo),
                team: api::TeamId::new(team),
                now,
            },
            Action::LeaveRepoTeam(repo) => Msg::LeaveRepoTeam {
                repo: api::RepositoryId::new(repo),
                now,
            },
            Action::MoveProjectFile {
                from_project,
                file,
                to_project,
            } => Msg::MoveProjectFile {
                from_project: api::ProjectId::new(from_project),
                file: api::ProjectFileId::new(file),
                to_project: api::ProjectId::new(to_project),
                now,
            },
            Action::AskDeleteProject(p) => Msg::AskDeleteProject(api::ProjectId::new(p)),
            Action::CancelDeleteProject => Msg::CancelDeleteProject,
            Action::ConfirmDeleteProject(p) => Msg::ConfirmDeleteProject {
                project: api::ProjectId::new(p),
                now,
            },
            Action::OpenCreateTeam => Msg::OpenCreateTeam,
            Action::CloseCreateTeam => Msg::CloseCreateTeam,
            Action::SetCreateTeamName(name) => Msg::SetCreateTeamName(name),
            Action::CreateTeam => Msg::CreateTeam { now },
            Action::OpenNewProject => Msg::OpenNewProject,
            Action::CloseNewProject => Msg::CloseNewProject,
            Action::SetNewProjectName(name) => Msg::SetNewProjectName(name),
            Action::SetNewProjectQuery(query) => Msg::SetNewProjectQuery(query),
            Action::SetNewProjectFilter(filter) => Msg::SetNewProjectFilter(filter),
            Action::SetNewProjectTeam(t) => Msg::SetNewProjectTeam(t.map(api::TeamId::new)),
            Action::ToggleNewProjectRepo(r) => Msg::ToggleNewProjectRepo(api::RepositoryId::new(r)),
            Action::SubmitNewProject => Msg::SubmitNewProject {
                project_id: api::ProjectId::new(new_id()),
                now,
            },
            Action::TrackFolderForNewProject => Msg::TrackFolderForNewProject { now },
            Action::OpenSettingsRepositories => Msg::OpenSettingsRepositories { now },
            Action::OpenAddRepoForProject(p) => Msg::OpenAddRepoForProject {
                project: api::ProjectId::new(p),
                now,
            },
            Action::ScanRepositories => Msg::ScanRepositories { now },
            Action::CloseAddRepo => Msg::CloseAddRepo,
            Action::PickFolder => Msg::PickFolder,
            Action::PresenceAct(project, file, action) => Msg::PresenceAct {
                project: api::ProjectId::new(project),
                file: api::ProjectFileId::new(file),
                action: rules::ClosedList::parse(&action)?,
                now,
            },
            Action::SetFetchUpTo(bytes) => Msg::SetFetchUpTo { bytes, now },
            Action::PickProjectFile => Msg::PickProjectFile,
            Action::PutProjectFiles(paths) => Msg::PutProjectFiles { paths, now },
            Action::SetAddRepoFolder(f) => Msg::SetAddRepoFolder(f),
            Action::ClearNewProjectFolder => Msg::ClearNewProjectFolder,
            Action::SubmitAddRepo => Msg::SubmitAddRepo { now },
            Action::SetSettingsTab(tab) => Msg::SetSettingsTab { tab, now },
            Action::ToggleRepoAdvanced(r) => Msg::ToggleRepoAdvanced {
                repo: api::RepositoryId::new(r),
                now,
            },
            Action::SetTheme(choice) => Msg::SetTheme(choice),
            Action::OpenPeople(team) => Msg::OpenPeople {
                team: api::TeamId::new(team),
                now,
            },
            Action::OpenInvite(team) => Msg::OpenInvite {
                team: api::TeamId::new(team),
                now,
            },
            Action::ToggleInviteForm => Msg::ToggleInviteForm,
            Action::AskInviteTeam => Msg::AskInviteTeam,
            Action::SetPeopleEmail(email) => Msg::SetPeopleEmail(email),
            Action::SetPeopleRole(role) => {
                Msg::SetPeopleRole(rules::people::InvitedRole::parse(&role)?)
            }
            Action::InviteByEmail => Msg::InviteByEmail {
                id: api::InvitationId::new(new_id()),
                now,
            },
            Action::CreateInvitationLink => Msg::CreateInvitationLink {
                id: api::InvitationId::new(new_id()),
                now,
            },
            Action::ResendInvitation(i) => Msg::ResendInvitation {
                invitation: api::InvitationId::new(i),
                now,
            },
            Action::RevokeInvitation(i) => Msg::RevokeInvitation {
                invitation: api::InvitationId::new(i),
                now,
            },
        })
    }
}

/// The freshness line every screen with data shows (plan 02, 2.3).
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct LookProps {
    /// Grey shapes in the final layout.
    pub loading: bool,
    /// "Still loading", after 5 seconds.
    pub slow: bool,
    /// "Last updated 14:02": the data is dimmed.
    pub stale_since: Option<String>,
    /// What failed, whether anything was saved, and "Try again".
    pub failed: Option<String>,
}

fn look<T>(load: &Load<T>, now: Millis, m: &AppModel) -> LookProps {
    look_of(load, now, m.offset)
}

/// The freshness line of one load at `now`.
pub fn look_of<T>(load: &Load<T>, now: Millis, offset: crate::clock::Offset) -> LookProps {
    // The failure of the request before this one stands until the retry answers.
    let failed = load
        .failure()
        .or_else(|| load.retry_of().filter(|_| load.data().is_none()))
        .map(|f| format!("{} Nothing was changed.", f.message));
    match load.look(now) {
        Look::Loading { slow } => LookProps {
            loading: true,
            slow,
            ..LookProps::default()
        },
        Look::Fresh => LookProps {
            failed,
            ..LookProps::default()
        },
        Look::Stale { since } => LookProps {
            stale_since: Some(format!("Last updated {}", hh_mm(since, offset))),
            failed,
            ..LookProps::default()
        },
        Look::Failed => LookProps {
            failed,
            ..LookProps::default()
        },
    }
}

/// One provider icon in the calm bottom status bar.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct StatusProviderProps {
    pub word: String,
    pub name: String,
    pub connected: bool,
    pub tone: Tone,
}

/// One scanned folder offered in the project folder picker.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct ScannedFolderProps {
    pub folder: String,
    pub name: String,
    pub is_git: bool,
    pub already_tracked: bool,
    pub selected: bool,
}

/// One project choice in the New Plan dialog.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct ProjectChoiceProps {
    pub id: String,
    pub name: String,
    pub selected: bool,
}

/// Folder picker for an existing project or a new project draft.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct AddRepoModalProps {
    pub scanned: Vec<ScannedFolderProps>,
    pub scanning: bool,
    /// Why the search for folders found nothing.
    pub scan_failed: Option<String>,
    pub folder: String,
    pub locked_project_name: Option<String>,
    pub busy: bool,
    pub error: Option<String>,
    pub can_submit: bool,
}

/// Props for the native Create Team modal.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct CreateTeamModalProps {
    pub name: String,
    pub busy: bool,
    pub error: Option<String>,
    pub signed_in: bool,
}

/// Props for the Create New Project File modal.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct NewFileModalProps {
    pub project_name: String,
    pub path: String,
    pub content: String,
    pub busy: bool,
    pub error: Option<String>,
}

/// One provider pill in the Start a Plan composer.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct PlanProviderChoice {
    pub word: String,
    pub label: String,
    pub selected: bool,
    pub connected: bool,
    pub is_gui: bool,
}

/// Props for the Start a Plan / New Plan composer modal.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct NewPlanModalProps {
    pub projects_open: bool,
    pub settings_open: bool,
    pub projects: Vec<ProjectChoiceProps>,
    pub selected_project: Option<String>,
    /// True when the selected project is shared with a team (visibility toggle only applies then).
    pub selected_project_is_team: bool,
    pub title: String,
    pub steps: String,
    pub shared: bool,
    pub preview_path: String,
    /// Number of checklist steps entered by the user (`0` when blank).
    pub parsed_step_count: u32,
    /// True when the user wrote/pasted structured Markdown headings or checkboxes.
    pub custom_markdown: bool,
    /// Short folder/project basename where the provider runs (e.g. `rondun`).
    pub launch_target_name: Option<String>,
    pub launch_folder: Option<String>,
    /// Honest 1-line description of what clicking Start will do.
    pub launch_hint: String,
    pub providers: Vec<PlanProviderChoice>,
    pub selected_provider_word: String,
    pub launch_summary: Option<String>,
    pub selected_provider_name: String,
    pub selected_provider_is_gui: bool,
    /// The model and the effort the selected provider can be started with.
    pub options: Option<crate::launch::LaunchOptionsProps>,
    pub can_submit: bool,
    pub busy: bool,
    pub error: Option<String>,
}

/// One repository choice inside the New Project modal.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct NewProjectRepoChoice {
    pub id: String,
    pub name: String,
    /// Clean source identifier (`github.com/org/repo` or local folder path).
    pub source_label: String,
    pub is_git: bool,
    pub current_project: Option<String>,
    pub selected: bool,
}

/// Compact removable repository chip shown inside the New Project live preview.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct NewProjectRepoChip {
    /// A folder selected from disk has no repository id until creation.
    pub id: Option<String>,
    pub name: String,
    pub is_git: bool,
}

/// Props for the native New Project modal.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct NewProjectModalProps {
    pub name: String,
    /// Project name with surrounding whitespace removed.
    pub saved_name: String,
    /// First selected repository's name when `name` is blank, offered as a one-click fill.
    pub suggested_name: Option<String>,
    pub query: String,
    pub filter: NewProjectRepoFilter,
    pub total_repos: usize,
    pub available_count: usize,
    pub assigned_count: usize,
    pub selected_count: usize,
    pub selected_chips: Vec<NewProjectRepoChip>,
    pub folder: Option<String>,
    pub selected_team: Option<String>,
    pub preview_workspace: String,
    pub teams: Vec<TeamItemProps>,
    /// Filtered repositories currently visible in the picker list.
    pub repos: Vec<NewProjectRepoChoice>,
    /// Shown in amber when at least one selected repository already belongs to another project.
    pub move_warning: Option<String>,
    /// Plain single-line footer summary when `move_warning` is absent.
    pub footer_hint: String,
    pub can_submit: bool,
    pub busy: bool,
    pub error: Option<String>,
}

/// The window frame: left sidebar, connection banner, active screen, modals, and calm bottom bar.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ShellProps {
    pub product: String,
    pub section: Section,
    pub people_open: bool,
    pub people_team: Option<String>,
    /// The number that needs the person, from the core; 0 shows none.
    pub needs_you: u32,
    /// The line at the top, if any ([`AppModel::banner`]).
    pub banner: Option<String>,
    pub footer: String,
    /// The sidebar is hidden on the onboarding screen.
    pub show_tabs: bool,
    /// Workspace / team switcher.
    pub active_team_id: Option<String>,
    pub local_only_active: bool,
    pub active_team_name: String,
    pub active_team_sub: String,
    pub team_menu_open: bool,
    pub agents_now_collapsed: bool,
    pub teams: Vec<TeamItemProps>,
    /// "Invite people…" in the team menu; `None`: not offered (signed out, or Local only).
    pub invite: Option<InviteMenuProps>,
    pub signed_in: bool,
    pub person_name: Option<String>,
    /// Every live session with its dot, at the bottom of the left panel.
    pub agents: crate::sessions::AgentsNowProps,
    /// Bottom status bar segments.
    pub core_running: bool,
    pub core_status: String,
    pub providers: Vec<StatusProviderProps>,
    pub files_status: String,
    pub files_tone: Tone,
    /// Active overlay modals.
    pub add_repo: Option<AddRepoModalProps>,
    pub create_team: Option<CreateTeamModalProps>,
    pub new_file: Option<NewFileModalProps>,
    pub new_plan: Option<NewPlanModalProps>,
    pub new_project: Option<NewProjectModalProps>,
    /// The one list that moves repositories to a team.
    pub move_list: Option<crate::moves::MoveListProps>,
    /// The picker that links two sessions.
    pub link_picker: Option<crate::links::LinkPickerProps>,
}

/// "Invite people…" in the team menu.
#[derive(Clone, Debug, PartialEq, Eq, Default, HotValue)]
pub struct InviteMenuProps {
    /// Opens this team's People screen at once: the team chosen, or the one team of All
    /// workspaces where the person may invite.
    pub team: Option<String>,
    /// In All workspaces, the teams where the person may invite, when there are two or more:
    /// "Invite people…" asks which.
    pub choices: Vec<InviteChoiceProps>,
    /// The menu shows the choices now.
    pub asking: bool,
    /// Why nobody can be invited from All workspaces: no team where the person may invite.
    pub reason: Option<String>,
}

/// A team to invite people to.
#[derive(Clone, Debug, PartialEq, Eq, Default, HotValue)]
pub struct InviteChoiceProps {
    pub id: String,
    pub name: String,
}

/// A lane: where the last event sits on the last two hours, and how it is drawn.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LaneProps {
    pub tone: Tone,
    /// 0.0 (two hours ago) to 1.0 (now): where the head sits.
    pub head: f32,
    /// No news: the lane is dashed after the head.
    pub dashed: bool,
    /// Continued in another session: a joint at the head.
    pub joint: bool,
    /// Working and motion allowed: the head pulses.
    pub pulse: bool,
}

/// The span a lane covers.
pub const LANE_SPAN: Millis = Millis(2 * 3_600_000);

/// Compact plan step progress shown on a Sessions row.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct PlanProgressProps {
    pub done: u32,
    pub total: u32,
    pub left: u32,
    pub in_progress: u32,
    pub current_step: Option<String>,
}

/// One row of Sessions (Live or History).
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct RowProps {
    pub id: String,
    pub title: String,
    /// True when the row fell back to `"New <Provider> session"` (subtle muted styling).
    pub is_fallback_title: bool,
    pub tool: String,
    /// Provider closed word (`claude-code`, `antigravity`, `codex`, `cursor`) for icon rendering.
    pub agent_word: String,
    pub project: String,
    /// The repository's own name (shown alongside `project` when they differ).
    pub repo_name: String,
    /// Optional provenance badge such as `"Cloud"` or `"@Ana"` for remote/teammate sessions.
    pub provenance: Option<String>,
    pub style: StateStyle,
    /// "for 12 min".
    pub since: String,
    /// A live row: how long since its last event, "12m" or "2h 5m". An ended row: when it
    /// ended, "14:05" today and "2026-12-12 14:05" on another day.
    pub short_time: String,
    /// "last event 14:05".
    pub when: String,
    pub lane: LaneProps,
    /// What a screen reader reads: state, work, provider, time.
    pub spoken: String,
    /// Single compact plan progress indicator, if this session has a saved plan.
    pub plan: Option<PlanProgressProps>,
    /// Quiet muted workspace activity line, e.g. `"writing shop, reading brand"`.
    pub workspace_line: Option<String>,
    /// True when the row sits in the Needs you group.
    pub needs_attention: bool,
    /// True when the row has an active item or is stopped and allows handover.
    pub can_continue: bool,
    /// Suggested target provider word for quick handover button (e.g. `"antigravity"`).
    pub suggested_target: Option<String>,
    /// True when a default handover provider is configured, so clicking Continue launches at once.
    pub direct_continue: bool,
    /// "Codex may be going in circles: …", with Pause and save and Dismiss.
    pub loop_warning: Option<crate::saved::LoopWarningProps>,
}

/// The id the web knows a repository of this machine by: the team's when the core gives it,
/// which can differ from this machine's.
pub(crate) fn web_id_of(l: &api::local::LocalRepository) -> &api::RepositoryId {
    l.team_repository.as_ref().unwrap_or(&l.repository.id)
}

fn short_time_label(r: &Row, now: Millis, offset: crate::clock::Offset) -> String {
    if r.group == Group::Ended {
        // History keeps 14 days: a time alone doesn't say which day.
        when(r.ended_at.unwrap_or(r.last_event_at), now, offset)
    } else {
        r.short_since(now)
    }
}

fn format_workspace_line(
    writing: &[api::project::ProjectRef],
    reading: &[api::project::ProjectRef],
) -> Option<String> {
    let mut parts = Vec::new();
    if !writing.is_empty() {
        let names: Vec<&str> = writing.iter().map(|p| p.name.as_str()).collect();
        parts.push(format!("writing {}", names.join(", ")));
    }
    if !reading.is_empty() {
        let names: Vec<&str> = reading.iter().map(|p| p.name.as_str()).collect();
        parts.push(format!("reading {}", names.join(", ")));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

impl AppModel {
    /// "@Ana" or "Cloud" for a session that isn't the person's own on this machine.
    pub(crate) fn provenance(&self, r: &Row) -> Option<String> {
        let my_name = self.account.signed_in().map(|me| me.person.name.as_str());
        let is_local_repo = self.repositories.data().is_some_and(|list| {
            list.repositories
                .iter()
                .any(|lr| lr.repository.id == r.repository)
        });
        match &r.session_view.person {
            Some(p) if my_name.is_some_and(|me| !p.name.is_empty() && p.name != me) => {
                Some(format!("@{}", p.name))
            }
            _ if !is_local_repo => Some("Cloud".to_owned()),
            _ => None,
        }
    }
}

pub(crate) fn row_props(r: &Row, now: Millis, m: &AppModel) -> RowProps {
    let age = (now - r.last_event_at).0.max(0) as f32;
    let head = (1.0 - age / LANE_SPAN.0 as f32).clamp(0.0, 1.0);
    let summary = m
        .sessions_summary
        .data()
        .and_then(|s| s.sessions.iter().find(|x| x.session == r.session));
    let plan = summary.and_then(|s| s.plan.as_ref()).and_then(|p| {
        let total = p.done + p.in_progress + p.pending;
        (total > 0).then(|| PlanProgressProps {
            done: p.done,
            total,
            left: p.in_progress + p.pending,
            in_progress: p.in_progress,
            current_step: p.current_step.clone(),
        })
    });
    let workspace_line =
        summary.and_then(|s| format_workspace_line(&s.writing_projects, &s.reading_projects));
    let current = r.excluded_provider(now);
    let default_target = m.default_continue_tool(current);
    let suggested_target = default_target.map(|a| a.as_str().to_owned());
    let direct_continue = m
        .continue_with_setting()
        .agent()
        .is_some_and(|pref| Some(pref) == default_target);
    let needs_attention = r.group == Group::NeedsYou;
    let can_continue =
        needs_attention && r.can_continue() && m.connection.may_write() && m.offers_continue();
    let busy = m.loop_busy.contains_key(&r.session);
    let loop_error = m
        .loop_error
        .as_ref()
        .filter(|(s, _)| s == &r.session)
        .map(|(_, e)| e.as_str());
    let loop_warning = crate::saved::loop_warning(&r.tool, m.loop_of(&r.session), busy, loop_error)
        .filter(|_| r.group == Group::Working || busy);
    RowProps {
        id: r.session.0.clone(),
        title: r.title.clone(),
        is_fallback_title: r.is_fallback_title,
        tool: r.tool.clone(),
        agent_word: r.session_view.agent.as_str().to_owned(),
        project: r.project.clone(),
        repo_name: r.repo_name.clone(),
        provenance: m.provenance(r),
        since: format!("for {}", r.since(now)),
        short_time: short_time_label(r, now, m.offset),
        when: format!("last event {}", hh_mm(r.last_event_at, m.offset)),
        lane: LaneProps {
            tone: r.style.tone,
            head,
            dashed: r.style.mark == crate::style::Mark::Dashed,
            joint: r.style.mark == crate::style::Mark::Joint,
            pulse: r.style.mark == crate::style::Mark::Pulse && !m.reduce_motion,
        },
        spoken: r.spoken(m.offset),
        style: r.style.clone(),
        plan,
        workspace_line,
        needs_attention,
        can_continue,
        suggested_target,
        direct_continue,
        loop_warning,
    }
}

/// Why a list is empty and the one next step.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct EmptyProps {
    pub title: String,
    pub text: String,
    pub button: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub enum LiveEmptyAction {
    Projects,
    Connect,
    All,
    Everyone,
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LiveEmpty {
    pub title: String,
    pub text: String,
    pub action: LiveEmptyAction,
}

/// Sessions (Live): the groups of cards and rows, with the pill filters, the person filter and
/// the selected session.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct NowProps {
    pub inspector_collapsed: bool,
    pub reduce_motion: bool,
    /// "6 need you · 1 your turn · 2 working".
    pub summary: String,
    /// The person the list is filtered to ("You" or a teammate's name), with [Show everyone].
    pub person: Option<String>,
    pub pills: Vec<crate::sessions::PillProps>,
    pub groups: Vec<crate::sessions::SessionGroupProps>,
    /// Shown beside the list in a wide window.
    pub selected: Option<crate::sessions::SelectedProps>,
    pub empty: Option<LiveEmpty>,
    pub look: LookProps,
    /// Writes are off: the core can't be reached.
    pub read_only: bool,
    /// "Project files need you: …" (a folder gone), on top, linking to Projects.
    pub files_need: Option<String>,
    /// Counts for the Live | History segmented tab.
    pub live_count: u32,
    pub history_count: u32,
    /// True when at least one project exists so the user can start a plan directly from Sessions.
    pub has_projects: bool,
    /// True when a teammate's session is in the list: badges and names show.
    pub has_teammates: bool,
    /// In a pilot, after a confirmed takeover: the one-time restatement question.
    pub grade: Option<crate::saved::GradeProps>,
    /// "2 put aside · Show", at the end of the list.
    pub aside: Option<crate::sessions::AsideListProps>,
    /// What the last answer from a card did, with [Undo], at the bottom.
    pub undo: Option<crate::sessions::UndoLineProps>,
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct HistoryDay {
    pub label: String,
    pub rows: Vec<RowProps>,
}

/// Sessions grouped by the local day they ended.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct HistoryProps {
    pub search: String,
    pub days: Vec<HistoryDay>,
    pub empty: Option<EmptyProps>,
    pub live_count: u32,
    pub history_count: u32,
}

/// One provider in the Providers list.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ToolRowProps {
    /// The provider's word, for actions and icons.
    pub word: String,
    pub name: String,
    pub found: bool,
    /// The connection word's text.
    pub connection: String,
    pub tone: Tone,
    pub file: String,
    /// What the provider says when it stops.
    pub reports: String,
    pub can_connect: bool,
    pub can_disconnect: bool,
    /// True when the provider needs approval that rondun can grant directly (Codex).
    pub can_approve: bool,
    pub approve_busy: bool,
    pub approve_hint: Option<String>,
    pub approve_error: Option<String>,
}

/// Providers.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ToolsProps {
    pub rows: Vec<ToolRowProps>,
    pub look: LookProps,
    /// "Your desktop hides tray icons…", on Linux without a tray host.
    pub tray_line: Option<String>,
    /// Start at login: its line, and the button that changes it.
    pub login: LoginProps,
    /// rondun's version, and its update.
    pub update: crate::updates::UpdateProps,
    /// The few settings ("On this Mac").
    pub settings: Vec<String>,
    pub empty: Option<EmptyProps>,
    /// This computer's sign-in to the team server.
    pub account: AccountProps,
}

/// One repository entry in Settings → Repositories.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct SettingsRepoItemProps {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub is_git: bool,
    pub remote: Option<String>,
    pub checkout_count: usize,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub can_unlink: bool,
    pub team_name: Option<String>,
    pub is_local_only: bool,
    pub cloud_agents: Vec<String>,
    pub cloud_keys_url: Option<String>,
    /// "Moving to Acme" while a move of it waits for the server.
    pub moving: Option<String>,
    /// Its team's cloud ended: it stops sending and stays readable.
    pub cloud_ended: Option<String>,
    /// It is on this machine only and its project is a team's: what becomes of the files.
    pub files: Option<String>,
    /// Why the team refused its last join or its project's share, in one line, under its
    /// [Share with <team>].
    pub refused: Option<String>,
}

/// Read-only live policy details for the selected repository in Settings → Repositories.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct SettingsRepoDetailProps {
    pub id: String,
    pub loading: bool,
    pub failed: Option<String>,
    pub checkpoint_storage: String,
    pub checkpoint_retention: String,
    pub overlap_rule: String,
    pub active_lease: String,
    pub idle_lease: String,
}

/// Settings screen props (General, Account & Teams, Repositories).
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct SettingsProps {
    pub tab: SettingsTab,
    pub theme: ThemeChoice,
    pub login: LoginProps,
    pub update: crate::updates::UpdateProps,
    pub tray_line: Option<String>,
    pub core_version: String,
    pub account: AccountProps,
    pub repos: Vec<SettingsRepoItemProps>,
    pub selected_repo: Option<SettingsRepoDetailProps>,
    pub available_teams: Vec<(String, String)>,
    pub repo_manage_error: Option<String>,
    /// [Move to a team]: the one list, while signed in and a repository can move.
    pub move_button: Option<String>,
    /// Where new repositories go: only while signed in.
    pub new_repositories: Option<crate::moves::NewRepositoriesProps>,
    pub may_write: bool,
    pub web_url: Option<String>,
    /// Machine-level default handover provider (`ask`, `claude-code`, `antigravity`, `codex`, `cursor`).
    pub continue_with: String,
    pub continue_with_busy: bool,
    /// Why the last change of any setting of this machine wasn't saved.
    pub continue_with_error: Option<String>,
    /// "Share counts with rondun's owner": `Some(on)` only while this machine is in the pilot.
    pub share_counts: Option<bool>,
    /// Whether rondun asks where stopped work went on; `None` hides the switch.
    pub link_questions: Option<bool>,
    /// What notifications do here, or why there are none.
    pub notifications: String,
    /// The person won't get notifications: the line shows as a warning.
    pub notifications_off: bool,
    /// "Auto-download project files up to", once the core said it.
    pub fetch_up_to: Option<crate::media::FetchSettingProps>,
}

/// The start at login line.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct LoginProps {
    /// "Start at login: off".
    pub line: String,
    /// "Turn on" or "Turn off"; none while it changes or can't be read.
    pub button: Option<String>,
    /// What the button asks for.
    pub turn_on: bool,
    /// Why the last change didn't happen.
    pub failed: Option<String>,
}

/// What a provider says when it stops (desktop/experience.md, section 7).
pub fn reports(tool: Agent) -> &'static str {
    match tool {
        Agent::ClaudeCode => "Says why it stopped: usage limit, billing or an error",
        Agent::Antigravity => "Says that it stopped, with an error text; not a usage limit",
        Agent::Codex => "Says when it stops at a usage limit or for billing; other stops, not why",
        Agent::OpenCode => "Reports when a turn fails",
        Agent::Cursor => "Says why a turn failed: usage limit or an error",
    }
}

fn connection_tone(w: Option<ConnectionWord>) -> Tone {
    match w {
        Some(ConnectionWord::Connected) => Tone::Ok,
        Some(ConnectionWord::WaitingFirstEvent) => Tone::Wait,
        Some(
            ConnectionWord::NeedsApproval | ConnectionWord::Changed | ConnectionWord::SwitchedOff,
        ) => Tone::Warn,
        Some(ConnectionWord::NotConnected) | None => Tone::Off,
    }
}

/// One line of a preview.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct DiffLineProps {
    /// `+`, `-` or a space: added lines are ink on grey with a plus, never green.
    pub sign: String,
    pub text: String,
    pub changed: bool,
}

/// The review's phase, for the view to choose its words and buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub enum ReviewPhase {
    Loading,
    Shown,
    Applying,
    Dropped,
    Denied,
    Invalid,
    Failed,
}

/// One choice of where the change goes.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ScopeProps {
    pub label: String,
    pub folder: Option<String>,
    pub selected: bool,
}

/// Review.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ReviewProps {
    pub title: String,
    pub agent_word: String,
    pub phase: ReviewPhase,
    pub file: String,
    pub scopes: Vec<ScopeProps>,
    pub lines: Vec<DiffLineProps>,
    pub backup: String,
    pub button: String,
    pub may_apply: bool,
    pub busy: bool,
    /// The failure sentence, with "Nothing was changed".
    pub message: Option<String>,
    /// For a read-only file: the command that gives the file back to the person.
    pub fix_command: Option<String>,
    pub does: Vec<String>,
    pub never: Vec<String>,
    pub undo: String,
}

/// One of the three first steps.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct StepProps {
    pub text: String,
    pub done: bool,
}

/// Waiting for a session.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct FirstStepsProps {
    pub tool: String,
    pub agent_word: String,
    pub steps: Vec<StepProps>,
    pub checks: Vec<String>,
}

/// A provider to continue with.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ToolChoiceProps {
    pub word: String,
    pub name: String,
    pub selected: bool,
    pub enabled: bool,
    /// Why not, when not enabled.
    pub reason: String,
}

/// The Continue panel's phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub enum ContinuePhase {
    Closed,
    Picking,
    Offering,
    Launching,
    Waiting,
    Cancelling,
    Continued,
    Cancelled,
    Failed,
}

/// The Continue panel.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ContinueProps {
    pub resume: bool,
    pub phase: ContinuePhase,
    pub tools: Vec<ToolChoiceProps>,
    pub gets: Vec<String>,
    pub not_gets: Vec<String>,
    pub command: String,
    /// "Open Antigravity in Terminal".
    pub terminal_button: String,
    pub message: String,
    /// The core allows a takeover of this work; else why not.
    pub allowed: bool,
    pub refused: String,
    /// Picked or active target provider word (`"claude-code"`, etc.) and display name.
    pub picked_word: String,
    pub picked_name: String,
    /// Fresh git worktree prepared by `local_continue_start`.
    pub worktree_folder: Option<String>,
    /// True when the last failure was a fence refusal (shows copyable `--print` fallback).
    pub fence_refused: bool,
    /// Copyable `--print` manual command shown on fence refusal.
    pub fallback_command: String,
    /// Button text while busy (`Offering`, `Launching`, or `Cancelling`).
    pub busy_label: String,
    /// The model and the effort the picked provider can be started with, while picking.
    pub options: Option<crate::launch::LaunchOptionsProps>,
}

/// One structured step in a session's saved plan.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct PlanStepProps {
    pub text: String,
    /// `"done"`, `"in_progress"`, `"pending"`, or `"dropped"`.
    pub status: String,
    pub label: String,
    pub tone: Tone,
}

impl PlanStepProps {
    pub(crate) fn from_step(text: String, status: String, known: Option<PlanStep>) -> Self {
        let (label, tone) = match known {
            Some(PlanStep::Done) => ("Done".into(), Tone::Ok),
            Some(PlanStep::InProgress) => ("Doing".into(), Tone::Wait),
            Some(PlanStep::Dropped) => ("Dropped".into(), Tone::Off),
            Some(PlanStep::Pending) | None => ("Pending".into(), Tone::Off),
        };
        PlanStepProps {
            text,
            status,
            label,
            tone,
        }
    }
}

/// The Plan tab of Session Detail.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct SessionPlanProps {
    pub provider_history: Option<String>,
    pub loading: bool,
    pub file_path: Option<String>,
    pub full_path: Option<String>,
    pub project_id: Option<String>,
    pub suggested_title: Option<String>,
    pub approved: Option<bool>,
    pub done: u32,
    pub total: u32,
    pub left: u32,
    pub steps: Vec<PlanStepProps>,
}

/// One project workspace a session may write to or read from.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct WorkspaceAccessProps {
    pub project_id: String,
    pub project_name: String,
    pub folder: String,
    pub access: String,
    pub via: String,
}

/// One project file read or written by a session.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct FileTouchProps {
    pub project_id: String,
    pub project_name: String,
    pub path: String,
    pub access: String,
    pub source: String,
    pub when: String,
}

/// The Project files tab of Session Detail.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct SessionWorkspaceProps {
    pub loading: bool,
    pub workspaces: Vec<WorkspaceAccessProps>,
    pub activity: Vec<FileTouchProps>,
}

/// One piece of work (Session Detail).
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct WorkProps {
    pub session_id: String,
    pub row: Option<RowProps>,
    pub tab: WorkTab,
    pub back_label: String,
    /// True when the session needs handover attention (stopped or quiet holding work).
    pub is_stopped: bool,
    /// Headline shown in the Hero Stopped Callout Card (e.g. `"Codex hit its usage limit"`).
    pub stop_headline: Option<String>,
    /// True when handover can be started right now.
    pub can_continue: bool,
    /// True when a handover is currently preparing, running, or waiting for start.
    pub handover_active: bool,
    /// Best ready target provider `(word, label)` for the 1-click Hero Continue button.
    pub suggested_tool: Option<(String, String)>,
    /// Label and value pairs: provider, project, folder, item, claim, last event.
    pub facts: Vec<(String, String)>,
    pub cont: ContinueProps,
    pub read_only: bool,
    /// The session's saved plan: its path in the project, and its full path for [Open].
    pub plan: Option<(String, String)>,
    pub plan_detail: SessionPlanProps,
    pub workspace_detail: SessionWorkspaceProps,
    /// Where its work went on or came from, and the question about it.
    pub link: Option<crate::links::LinkProps>,
}

/// Guided 3-step Onboarding props.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct WelcomeProps {
    pub step: OnboardingStep,
    pub title: String,
    pub lead: String,
    pub caption: String,
    /// The three promises: a short line and what it means.
    pub promises: Vec<(String, String)>,
    pub button: String,
    pub button_note: String,
    pub account: AccountProps,
    pub providers: Vec<ToolRowProps>,
    pub connected_count: u32,
    pub demo_phase: DemoPhase,
    pub show_cli: bool,
    pub local_only: bool,
    /// Where new repositories go: shown once signed in, under the account.
    pub new_repositories: Option<crate::moves::NewRepositoriesProps>,
}

/// The words of the first open.
pub fn welcome_props() -> WelcomeProps {
    let p = crate::PRODUCT;
    WelcomeProps {
        step: OnboardingStep::SignIn,
        title: "When one agent stops, another continues the work.".into(),
        lead: format!(
            "{p} stays in your menu bar, saves your agent's progress after every turn, and hands off work cleanly between providers."
        ),
        caption: "One piece of work. Claude Code stopped at its usage limit. Antigravity continued it three minutes later. Sample data.".into(),
        promises: vec![
            (
                "Connects to providers you already use".into(),
                "You review every hook file before it changes. One click disconnects cleanly.".into(),
            ),
            (
                "Never asks for provider logins".into(),
                format!("Your providers stay signed in as they are. {p} never reads or stores their credentials."),
            ),
            (
                "Personal workspace ready on signup".into(),
                "Sign in with GitHub for a private workspace and teams, or stay local on this computer.".into(),
            ),
        ],
        button: "Look for providers on this computer".into(),
        button_note: "Checks for Claude Code, Antigravity, Codex and Grok Build without changing any files.".into(),
        account: AccountProps::default(),
        providers: Vec::new(),
        connected_count: 0,
        demo_phase: DemoPhase::Working,
        show_cli: false,
        local_only: false,
        new_repositories: None,
    }
}

/// Every view's props at one moment: the window draws the one its screen needs.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ScreenProps {
    Welcome(WelcomeProps),
    Now(NowProps),
    History(HistoryProps),
    Plans(crate::plans::PlansProps),
    Tools(ToolsProps),
    Review(ReviewProps),
    FirstSteps(FirstStepsProps),
    Work(WorkProps),
    Files(crate::files::FilesProps),
    Settings(SettingsProps),
    People(crate::people::PeopleProps),
}

/// Why a session stopped, as a sentence about its tool.
fn why_stopped(tool: &str, why: Option<&api::OpenWord<rules::session::PauseReason>>) -> String {
    use rules::session::PauseReason;
    match why.and_then(|p| p.known()) {
        Some(PauseReason::RateLimit) => format!("{tool} hit its usage limit"),
        Some(PauseReason::Billing) => format!("{tool} stopped for billing"),
        Some(PauseReason::Error) => format!("{tool} stopped with an error"),
        Some(reason @ PauseReason::Person) => format!("{tool} was {}", reason.label()),
        None => format!("{tool} stopped"),
    }
}

fn duration_label(ms: i64) -> String {
    if ms <= 0 {
        return "Off".into();
    }
    let mins = ms / 60_000;
    if mins < 60 {
        format!("{mins} min")
    } else if mins < 24 * 60 {
        let h = mins / 60;
        if h == 1 {
            "1 hour".into()
        } else {
            format!("{h} hours")
        }
    } else {
        let d = mins / (24 * 60);
        if d == 1 {
            "1 day".into()
        } else {
            format!("{d} days")
        }
    }
}

impl AppModel {
    fn add_repo_modal_props(&self) -> AddRepoModalProps {
        let folder = self.add_repo.folder.clone();
        let scanned_list = self
            .add_repo
            .scanned
            .data()
            .map(|s| s.folders.as_slice())
            .unwrap_or(&[]);
        let scanned: Vec<ScannedFolderProps> = scanned_list
            .iter()
            .map(|f| ScannedFolderProps {
                folder: f.folder.clone(),
                name: f.name.clone(),
                is_git: f.is_git,
                already_tracked: f.already_tracked,
                selected: f.folder == folder,
            })
            .collect();
        let locked_project_name = self
            .add_repo
            .project
            .as_ref()
            .and_then(|pid| self.files.project(pid))
            .map(|v| v.project.name.clone());
        AddRepoModalProps {
            scanned,
            scanning: self.add_repo.scanned.is_waiting(),
            scan_failed: self.add_repo.scanned.failure().map(|f| f.message.clone()),
            can_submit: !folder.trim().is_empty()
                && !self.add_repo.busy
                && (self.new_project.open
                    || (locked_project_name.is_some() && self.connection.may_write())),
            folder,
            locked_project_name,
            busy: self.add_repo.busy,
            error: self.add_repo.error.clone(),
        }
    }

    pub fn shell_props(&self) -> ShellProps {
        let section = match &self.screen {
            Screen::Section(s) => *s,
            Screen::Review(_) | Screen::FirstSteps { .. } => Section::Tools,
            Screen::Welcome => Section::Now,
            Screen::Work(w) => w.return_to,
            Screen::People(back) => *back,
        };
        let account = self.account.props();
        let active_team_id = self.active_team_id();
        let local_only_active = self.workspace_filter == crate::app::WorkspaceFilter::LocalOnly;
        let active_team_obj =
            active_team_id.and_then(|id| account.teams.iter().find(|t| t.id == id.as_str()));
        let (active_team_name, active_team_sub) = if local_only_active {
            ("Local only".into(), "Only on this computer".into())
        } else if let Some(t) = active_team_obj {
            (
                t.name.clone(),
                if t.is_personal {
                    "Personal workspace".into()
                } else {
                    format!("Team · {}", t.role)
                },
            )
        } else if account.person_name.is_some() {
            ("All workspaces".into(), "All teams & local".into())
        } else {
            ("Local workspace".into(), "On this computer".into())
        };
        let needs = self.files.needs_in(&self.workspace_filter);
        let mut providers: Vec<StatusProviderProps> = self
            .tool_views()
            .iter()
            .map(|t| {
                let word = t.connection.known();
                StatusProviderProps {
                    word: t.tool.as_str().to_owned(),
                    name: crate::now::agent_name(&t.tool),
                    connected: matches!(
                        word,
                        Some(ConnectionWord::Connected | ConnectionWord::WaitingFirstEvent)
                    ),
                    tone: connection_tone(word),
                }
            })
            .collect();
        providers.sort_by(|a, b| a.name.cmp(&b.name));

        let core_running = matches!(self.connection, Connection::Connected { .. });
        let core_status = match &self.connection {
            Connection::Connected { .. } => "Core running".into(),
            Connection::Connecting => "Connecting…".into(),
            Connection::Lost { .. } => "Core offline".into(),
            Connection::TooOld { .. } => "Core update needed".into(),
        };

        let needs_count = needs.iter().filter(|n| n.kind.decides()).count();
        let (files_status, files_tone) = if needs_count > 0 {
            (
                if needs_count == 1 {
                    "1 file needs attention".into()
                } else {
                    format!("{needs_count} files need attention")
                },
                Tone::Warn,
            )
        } else if needs.iter().any(|n| n.kind == NeedKind::Stopped) {
            ("Sync stopped".into(), Tone::Stop)
        } else if needs.iter().any(|n| n.kind == NeedKind::Refused) {
            ("Some files not sent".into(), Tone::Stop)
        } else if self
            .files
            .views_in(&self.workspace_filter)
            .all(|v| v.team.is_none())
        {
            // Nothing here is in a team, so nothing is sent anywhere.
            ("Local".into(), Tone::Off)
        } else {
            ("Synced".into(), Tone::Ok)
        };

        let open_proj_name = self
            .files
            .open
            .as_ref()
            .and_then(|id| self.files.project(id))
            .map(|v| v.project.name.clone())
            .unwrap_or_default();

        let people_open = matches!(self.screen, Screen::People(_));
        let people_team = if people_open {
            self.people.as_ref().map(|p| p.team.as_str().to_owned())
        } else {
            self.directory_team().map(|id| id.as_str().to_owned())
        };
        ShellProps {
            people_open,
            people_team,
            product: crate::PRODUCT.into(),
            section,
            needs_you: self.needs_you(),
            banner: self.banner(),
            footer: format!("{}. {}", self.connection.footer(), self.account.footer()),
            show_tabs: self.screen != Screen::Welcome,
            active_team_id: active_team_id.map(|t| t.as_str().to_owned()),
            local_only_active,
            active_team_name,
            active_team_sub,
            team_menu_open: self.team_menu_open,
            agents_now_collapsed: self.agents_now_collapsed,
            invite: (!local_only_active)
                .then(|| self.invite_menu(active_team_id))
                .flatten(),
            teams: account.teams,
            signed_in: self.account.signed_in().is_some(),
            person_name: account.person_name,
            agents: self.agents_now(),
            core_running,
            core_status,
            providers,
            files_status,
            files_tone,
            add_repo: self.add_repo.open.then(|| self.add_repo_modal_props()),
            create_team: self.create_team.open.then(|| CreateTeamModalProps {
                name: self.create_team.name.clone(),
                busy: self.create_team.busy,
                error: self.create_team.error.clone(),
                signed_in: self.account.signed_in().is_some(),
            }),
            new_file: self.new_file.open.then(|| NewFileModalProps {
                project_name: open_proj_name,
                path: self.new_file.path.clone(),
                content: self.new_file.content.clone(),
                busy: self.new_file.busy,
                error: self.new_file.error.clone(),
            }),
            new_plan: self.new_plan.open.then(|| self.new_plan_modal_props()),
            new_project: (self.new_project.open && !self.add_repo.open)
                .then(|| self.new_project_modal_props()),
            move_list: self.move_list_props(self.now),
            link_picker: self.link_picker_props(self.now),
        }
    }

    fn new_project_modal_props(&self) -> NewProjectModalProps {
        let mut by_repo: BTreeMap<&api::RepositoryId, &str> = BTreeMap::new();
        for v in self.files.views() {
            for r in &v.repositories {
                by_repo.insert(&r.id, v.project.name.as_str());
            }
        }
        let mut all_repos: Vec<NewProjectRepoChoice> = self
            .repositories
            .data()
            .map(|list| {
                list.repositories
                    .iter()
                    .map(|l| {
                        let source_label = match &l.remote {
                            Some(remote) => remote.clone(),
                            None if l.is_git => format!("No remote · {}", l.folder),
                            None => l.folder.clone(),
                        };
                        NewProjectRepoChoice {
                            id: l.repository.id.as_str().to_owned(),
                            name: l.repository.name.clone(),
                            source_label,
                            is_git: l.is_git,
                            current_project: by_repo.get(&l.repository.id).map(|s| (*s).to_owned()),
                            selected: self.new_project.selected_repos.contains(&l.repository.id),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        all_repos.sort_by(|a, b| {
            a.current_project
                .is_some()
                .cmp(&b.current_project.is_some())
                .then_with(|| a.name.cmp(&b.name))
        });

        let total_repos = all_repos.len();
        let available_count = all_repos
            .iter()
            .filter(|r| r.current_project.is_none())
            .count();
        let assigned_count = total_repos - available_count;

        let mut selected_chips = Vec::new();
        if let Some(folder) = &self.new_project.folder {
            selected_chips.push(NewProjectRepoChip {
                id: None,
                name: crate::app::suggested_project_name(folder),
                is_git: false,
            });
        }
        let mut moved: Vec<(&str, &str)> = Vec::new();
        for sel_id in &self.new_project.selected_repos {
            if let Some(r) = all_repos.iter().find(|r| r.id == sel_id.as_str()) {
                selected_chips.push(NewProjectRepoChip {
                    id: Some(r.id.clone()),
                    name: r.name.clone(),
                    is_git: r.is_git,
                });
                if let Some(cur) = r.current_project.as_deref() {
                    moved.push((r.name.as_str(), cur));
                }
            }
        }
        let selected_count =
            self.new_project.selected_repos.len() + usize::from(self.new_project.folder.is_some());
        let move_warning = match moved.as_slice() {
            [] => None,
            [(repo, from)] if repo == from => Some(format!(
                "Moves {repo} out of project {from} · existing files stay"
            )),
            [(repo, from)] => Some(format!("Moves {repo} out of {from} · existing files stay")),
            many => {
                let first = many[0].1;
                if many.iter().all(|(_, p)| *p == first) {
                    Some(format!(
                        "Moves {} repos out of {first} · existing files stay",
                        many.len()
                    ))
                } else {
                    Some(format!(
                        "Moves {} repos out of their current projects · existing files stay",
                        many.len()
                    ))
                }
            }
        };

        let trimmed = self.new_project.name.trim();
        let saved_name = trimmed.to_owned();
        let suggested_name = if trimmed.is_empty() {
            selected_chips.first().map(|c| c.name.clone())
        } else {
            None
        };

        let q = self.new_project.query.trim().to_ascii_lowercase();
        let filter = self.new_project.filter;
        let repos: Vec<NewProjectRepoChoice> = all_repos
            .into_iter()
            .filter(|r| match filter {
                NewProjectRepoFilter::All => true,
                NewProjectRepoFilter::Available => r.current_project.is_none(),
                NewProjectRepoFilter::Assigned => r.current_project.is_some(),
            })
            .filter(|r| {
                q.is_empty()
                    || r.name.to_ascii_lowercase().contains(&q)
                    || r.source_label.to_ascii_lowercase().contains(&q)
                    || r.current_project
                        .as_deref()
                        .is_some_and(|p| p.to_ascii_lowercase().contains(&q))
            })
            .collect();

        let teams = self.account.props().teams;
        let selected_team = self
            .new_project
            .team
            .as_ref()
            .map(|t| t.as_str().to_owned());
        let active_team = selected_team
            .as_deref()
            .and_then(|id| teams.iter().find(|t| t.id == id));
        let preview_workspace = match (active_team, selected_team.is_some()) {
            (Some(t), _) => t.name.clone(),
            (None, true) => "Workspace".into(),
            (None, false) => "Local only".into(),
        };

        let footer_hint = if trimmed.is_empty() && selected_count == 0 {
            "Enter a name and pick at least one repository".into()
        } else if trimmed.is_empty() {
            "Enter a project name".into()
        } else if selected_count == 0 {
            "Pick at least one repository".into()
        } else {
            let count_word = if selected_count == 1 {
                "1 repo".to_owned()
            } else {
                format!("{selected_count} repos")
            };
            let dest = match (active_team, selected_team.is_some()) {
                (Some(t), _) if t.is_personal => format!("syncs to {}", t.name),
                (Some(t), _) => format!("shares with {}", t.name),
                (None, true) => "shares with workspace".into(),
                (None, false) => "stays on this computer".into(),
            };
            format!("{count_word} · {dest}")
        };

        NewProjectModalProps {
            name: self.new_project.name.clone(),
            saved_name,
            suggested_name,
            query: self.new_project.query.clone(),
            filter,
            total_repos,
            available_count,
            assigned_count,
            selected_count,
            selected_chips,
            folder: self.new_project.folder.clone(),
            selected_team,
            preview_workspace,
            teams,
            repos,
            move_warning,
            footer_hint,
            can_submit: !trimmed.is_empty()
                && selected_count > 0
                && !self.new_project.busy
                && self.connection.may_write(),
            busy: self.new_project.busy,
            error: self.new_project.error.clone(),
        }
    }

    fn new_plan_modal_props(&self) -> NewPlanModalProps {
        let mut projects: Vec<ProjectChoiceProps> = self
            .files
            .views_in(&self.workspace_filter)
            .map(|v| ProjectChoiceProps {
                id: v.project.id.as_str().to_owned(),
                name: v.project.name.clone(),
                selected: self.new_plan.project.as_ref() == Some(&v.project.id),
            })
            .collect();
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        let selected_view = self
            .new_plan
            .project
            .as_ref()
            .and_then(|p| self.plan_project(p));
        let selected_project_is_team =
            selected_view.is_some_and(|v| v.home.known() != Some(rules::repository::Home::Machine));
        let shared = selected_project_is_team && self.new_plan.shared;
        let date = if self.new_plan.date.is_empty() {
            crate::clock::iso_date(self.now, self.offset)
        } else {
            self.new_plan.date.clone()
        };
        let preview_path = crate::work::plan_file_path(&date, &self.new_plan.title, shared);
        let parsed_step_count =
            crate::work::count_user_plan_steps(&self.new_plan.title, &self.new_plan.steps);
        let custom_markdown = crate::work::has_markdown_structure(&self.new_plan.steps);
        let launch_folder =
            selected_view.and_then(|v| self.launch_folder_for_project(&v.project.id));
        let launch_target_name = launch_folder
            .as_deref()
            .and_then(|f| {
                f.trim_end_matches(['/', '\\'])
                    .rsplit(['/', '\\'])
                    .next()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| selected_view.map(|v| v.project.name.clone()));
        let is_connected = |a: Agent| {
            self.tool_views().iter().any(|t| {
                t.tool.known() == Some(a)
                    && matches!(
                        t.connection.known(),
                        Some(ConnectionWord::Connected | ConnectionWord::WaitingFirstEvent)
                    )
            })
        };
        let mut providers: Vec<PlanProviderChoice> = Agent::LAUNCHABLE
            .iter()
            .map(|a| PlanProviderChoice {
                word: a.as_str().to_owned(),
                label: a.label().to_owned(),
                selected: *a == self.new_plan.provider,
                connected: is_connected(*a),
                is_gui: *a == Agent::Antigravity,
            })
            .collect();
        providers.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| a.label.cmp(&b.label))
        });
        // Antigravity's app opens with the prompt copied; with a model or an effort picked,
        // its command starts in the terminal, where it can be told them.
        let selected_provider_is_gui = self.new_plan.provider == Agent::Antigravity
            && self.launch_choice(Agent::Antigravity).is_default();
        let target_label = launch_target_name.as_deref().unwrap_or("project folder");
        let launch_hint = if selected_provider_is_gui {
            format!("Copies prompt & opens {target_label}")
        } else {
            format!("Opens Terminal in {target_label}")
        };
        NewPlanModalProps {
            projects_open: self.new_plan.projects_open,
            settings_open: self.new_plan.settings_open,
            projects,
            selected_project: selected_view.map(|v| v.project.id.as_str().to_owned()),
            selected_project_is_team,
            title: self.new_plan.title.clone(),
            steps: self.new_plan.steps.clone(),
            shared,
            preview_path,
            parsed_step_count,
            custom_markdown,
            launch_target_name,
            launch_folder,
            launch_hint,
            providers,
            launch_summary: self.launch_words(self.new_plan.provider),
            selected_provider_word: self.new_plan.provider.as_str().to_owned(),
            selected_provider_name: self.new_plan.provider.label().to_owned(),
            options: Some(self.launch_options(self.new_plan.provider)),
            selected_provider_is_gui,
            can_submit: selected_view.is_some()
                && !self.new_plan.title.trim().is_empty()
                && !self.new_plan.busy
                && self.connection.may_write(),
            busy: self.new_plan.busy,
            error: self.new_plan.error.clone(),
        }
    }

    pub fn screen_props(&self, now: Millis) -> ScreenProps {
        match &self.screen {
            Screen::Welcome => ScreenProps::Welcome(self.onboarding_props(now)),
            Screen::Section(Section::Now) => ScreenProps::Now(self.now_props(now)),
            Screen::Section(Section::History) => ScreenProps::History(self.history_props(now)),
            Screen::Section(Section::Plans) => ScreenProps::Plans(self.plans_props(now)),
            Screen::Section(Section::Tools) => ScreenProps::Tools(self.tools_props(now)),
            Screen::Section(Section::Files) => ScreenProps::Files(self.files_props(now)),
            Screen::Section(Section::Settings) => ScreenProps::Settings(self.settings_props(now)),
            Screen::Review(r) => ScreenProps::Review(self.review_props(r)),
            Screen::FirstSteps { tool } => ScreenProps::FirstSteps(self.first_steps_props(*tool)),
            Screen::Work(w) => ScreenProps::Work(self.work_props(w, now)),
            Screen::People(_) => ScreenProps::People(self.people_props(now)),
        }
    }

    pub fn onboarding_props(&self, now: Millis) -> WelcomeProps {
        let mut w = welcome_props();
        let tools = self.tools_props(now);
        w.step = self.onboarding_step;
        w.account = self.account_props(now);
        w.connected_count = tools
            .rows
            .iter()
            .filter(|r| r.tone == Tone::Ok || r.tone == Tone::Wait)
            .count() as u32;
        w.providers = tools.rows;
        w.demo_phase = self.ob_demo_phase;
        w.show_cli = self.ob_show_cli;
        w.local_only = self.local_only_chosen;
        w.new_repositories = self.new_repositories_props();
        w
    }

    fn boards_look(&self, now: Millis) -> LookProps {
        if self.boards.is_empty() {
            return look(&self.repositories, now, self);
        }
        // Grey shapes stand for a list with nothing to show yet. Once one board has answered,
        // a board that is still read for the first time doesn't hide the rows of the others.
        let some_data = self.boards.values().any(|b| b.data().is_some());
        // The worst of the boards decides: one failed or stale board marks the list.
        self.boards
            .values()
            .map(|b| look(b, now, self))
            .filter(|l| !(l.loading && some_data))
            .max_by_key(|l| (l.failed.is_some(), l.loading, l.stale_since.is_some()))
            .unwrap_or_default()
    }

    pub fn now_props(&self, now: Millis) -> NowProps {
        let all = self.filtered_rows();
        let history_count = history_rows(all.clone()).len() as u32;
        let live_count = now_rows(all.clone(), Order::NeedsYouFirst).len() as u32;
        let screen = self.sessions_screen(&all, now);
        let connected = self
            .tool_views()
            .iter()
            .any(|t| t.connection.known() != Some(ConnectionWord::NotConnected));
        let look = self.boards_look(now);
        // Cards put aside are not nothing: the list shows "N put aside · Show".
        let nothing = screen.pills.first().is_none_or(|p| p.count == 0) && screen.aside.is_none();
        use crate::now::Filter;
        let empty = if look.loading || !screen.groups.is_empty() {
            None
        } else if nothing && self.person_filter.is_some() {
            Some(LiveEmpty {
                title: "No live sessions for this person".into(),
                text: "Show everyone to see the rest of the team’s sessions.".into(),
                action: LiveEmptyAction::Everyone,
            })
        } else if nothing {
            Some(if connected {
                LiveEmpty {
                    title: "No live sessions".into(),
                    text: "Start a session in a connected provider. It will appear here after the first turn.".into(),
                    action: LiveEmptyAction::Projects,
                }
            } else {
                LiveEmpty {
                    title: "Connect your first provider".into(),
                    text: "Connect a coding provider to follow its sessions and pick up where you left off.".into(),
                    action: LiveEmptyAction::Connect,
                }
            })
        } else if self.sessions_filter == Filter::All {
            None // Only put-aside cards remain.
        } else {
            let (title, text) = match self.sessions_filter {
                Filter::NeedsYou => (
                    "You’re all caught up",
                    "Sessions that need your attention will appear here.",
                ),
                Filter::YourTurn => (
                    "No replies needed",
                    "Sessions waiting for your next message will appear here.",
                ),
                Filter::Working => (
                    "No sessions running",
                    "Sessions appear here while a provider is working.",
                ),
                Filter::TheirTurn => (
                    "No one else needs to reply",
                    "Sessions waiting for a teammate will appear here.",
                ),
                Filter::Quiet => (
                    "No quiet sessions",
                    "Idle sessions that need no reply will appear here.",
                ),
                Filter::All => unreachable!(),
            };
            Some(LiveEmpty {
                title: title.into(),
                text: text.into(),
                action: LiveEmptyAction::All,
            })
        };
        NowProps {
            inspector_collapsed: self.inspector_collapsed,
            reduce_motion: self.reduce_motion,
            aside: screen.aside,
            undo: screen.undo,
            summary: screen.summary,
            person: screen.person,
            pills: screen.pills,
            groups: screen.groups,
            selected: screen.selected,
            empty,
            look,
            read_only: !self.connection.may_write(),
            files_need: self
                .files
                .needs_in(&self.workspace_filter)
                .into_iter()
                .find(|n| matches!(n.kind, NeedKind::FolderMissing | NeedKind::ManyMissing))
                .map(|n| format!("Project files need you: {}", n.text)),
            live_count,
            history_count,
            has_projects: !self.files.views().is_empty(),
            has_teammates: screen.has_teammates,
            grade: crate::saved::grade_question(
                self.ledger.data().map_or(&[][..], |l| &l.ungraded[..]),
                self.grade_busy.as_ref().map(|(t, _)| t),
                self.grade_error.as_deref(),
            ),
        }
    }

    pub fn files_props(&self, now: Millis) -> crate::files::FilesProps {
        let look = look(&self.files.projects, now, self);
        let activity = self.project_activity();
        let unlinked = self.unlinked_repositories();
        let open_sessions = self
            .files
            .open
            .as_ref()
            .and_then(|pid| self.files.project(pid))
            .map(|v| {
                let repo_ids: std::collections::BTreeSet<&api::RepositoryId> =
                    v.repositories.iter().map(|r| &r.id).collect();
                let mut proj_rows: Vec<Row> = self
                    .rows()
                    .into_iter()
                    .filter(|r| repo_ids.contains(&r.repository))
                    .collect();
                proj_rows.sort_by(|a, b| {
                    (a.group, std::cmp::Reverse(a.last_event_at))
                        .cmp(&(b.group, std::cmp::Reverse(b.last_event_at)))
                });
                proj_rows.iter().map(|r| row_props(r, now, self)).collect()
            })
            .unwrap_or_default();
        let account = self.account.props();
        let web_origin = account.server.as_deref().map(crate::account::web_origin);
        let available_teams = self.teams_to_share_with(&account);
        let linkable_repos = self
            .files
            .open
            .as_ref()
            .map(|pid| self.linkable_repositories_for(pid))
            .unwrap_or_default();
        let confirm_delete = self
            .files
            .open
            .as_ref()
            .is_some_and(|pid| self.confirm_delete_project.as_ref() == Some(pid));
        let mut p = self.files.props_with_context(
            now,
            self.offset,
            self.connection.may_write(),
            look,
            &self.workspace_filter,
            &activity,
            unlinked,
            open_sessions,
            web_origin.as_deref(),
            available_teams,
            self.repo_manage_error.clone(),
            self.plan_start_providers(),
            linkable_repos,
            self.file_move_error.clone(),
            confirm_delete,
            self.delete_project_busy,
            self.delete_project_error.clone(),
            self.project_plans_props(now),
        );
        p.search.clone_from(&self.projects_search);
        if p.open.is_none() && !p.search.trim().is_empty() {
            let query = p.search.to_lowercase();
            p.projects.retain(|row| {
                matches_list(&query, std::iter::once(&row.name).chain(&row.repositories))
            });
        }
        // A share held for its undo, or on its way: its offer is out of view, as on Sessions.
        p.needs.retain(|n| {
            n.share.is_none() || !self.share_held(&api::ProjectId::new(n.project.clone()))
        });
        if let Some(open) = p.open.as_mut() {
            let p = api::ProjectId::new(open.project.id.clone());
            open.web_enabled = self.web_scope(&p).map(|_| self.web_plans.contains_key(&p));
            if let Some(h) = open.history.as_mut() {
                let path = crate::files::full_path(&open.project.folder, &h.path);
                let (work, waits) = (self.plan_work(&p, &h.path), self.plan_waits(&p, &h.path));
                h.start_prompt = crate::work::plan_start_prompt_for(&path, work, waits);
            }
            open.back = self.project_back();
            open.start_options = open
                .start_providers
                .iter()
                .filter_map(|(word, _)| Some(self.launch_options(Agent::parse(word)?)))
                .collect();
        }
        p.undo = self.undo_line_props(now);
        p.move_button = self.move_button();
        let rows = p
            .projects
            .iter_mut()
            .chain(p.open.as_mut().map(|o| &mut o.project));
        for d in rows.flat_map(|r| r.repo_details.iter_mut()) {
            self.fill_move_lines(d);
        }
        p
    }

    pub fn history_props(&self, now: Millis) -> HistoryProps {
        let all = self.filtered_rows();
        let live_count = now_rows(all.clone(), self.order).len() as u32;
        let mut rows = history_rows(all);
        let history_count = rows.len() as u32;
        let query = self.history_search.trim().to_lowercase();
        // Some older sessions captured the attachment heading as their title.
        let usable = |t: &&str| !t.is_empty() && *t != "# Files mentioned by the user:";
        for r in &mut rows {
            if r.is_fallback_title || !usable(&r.title.trim()) {
                let title = r
                    .session_view
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(usable)
                    .or_else(|| {
                        self.plans
                            .data()?
                            .plans
                            .iter()
                            .find(|p| p.session.as_ref() == Some(&r.session))
                            .map(|p| p.title.trim())
                            .filter(usable)
                    })
                    .or_else(|| {
                        self.sessions_summary
                            .data()?
                            .sessions
                            .iter()
                            .find(|s| s.session == r.session)?
                            .plan
                            .as_ref()?
                            .current_step
                            .as_deref()
                            .map(str::trim)
                            .filter(usable)
                    });
                r.is_fallback_title = title.is_none();
                r.title = title.unwrap_or(&r.tool).to_owned();
            }
        }
        if !query.is_empty() {
            rows.retain(|r| {
                let text =
                    format!("{} {} {} {}", r.title, r.project, r.repo_name, r.tool).to_lowercase();
                query.split_whitespace().all(|term| text.contains(term))
            });
        }
        let today = crate::clock::day(now, self.offset);
        let end = |r: &Row| r.ended_at.unwrap_or(r.last_event_at);
        let day = |r: &Row| crate::clock::day(end(r), self.offset);
        let days = rows
            .chunk_by(|a, b| day(a) == day(b))
            .map(|group| {
                let first = &group[0];
                HistoryDay {
                    label: match today - day(first) {
                        0 => "Today".into(),
                        1 => "Yesterday".into(),
                        _ => crate::clock::iso_date(end(first), self.offset),
                    },
                    rows: group
                        .iter()
                        .map(|r| {
                            let mut row = row_props(r, now, self);
                            row.short_time = crate::clock::hh_mm(end(r), self.offset);
                            row.can_continue = r.may_take_over()
                                && self.connection.may_write()
                                && self.offers_continue();
                            row.direct_continue = false;
                            row.plan = None;
                            row.workspace_line = None;
                            row
                        })
                        .collect(),
                }
            })
            .collect();
        HistoryProps {
            search: self.history_search.clone(),
            days,
            empty: (history_count == 0).then(|| EmptyProps {
                title: "No session history yet".into(),
                text: "Completed and handed-over sessions stay here with their save points for 14 days.".into(),
                button: None,
            }),
            live_count,
            history_count,
        }
    }

    pub fn tools_props(&self, now: Millis) -> ToolsProps {
        let mut rows: Vec<ToolRowProps> = self
            .tool_views()
            .iter()
            .map(|t| {
                let known = t.tool.known();
                let word = t.connection.known();
                let needs_codex_approval =
                    known == Some(Agent::Codex) && word == Some(ConnectionWord::NeedsApproval);
                ToolRowProps {
                    word: t.tool.as_str().to_owned(),
                    name: crate::now::agent_name(&t.tool),
                    found: t.found,
                    connection: if !t.found && word == Some(ConnectionWord::NotConnected) {
                        "Not found on this computer".into()
                    } else {
                        word.map_or_else(
                            || t.connection.as_str().to_owned(),
                            |w| w.label().to_owned(),
                        )
                    },
                    tone: connection_tone(word),
                    file: t.file.clone(),
                    reports: known.map_or("", reports).to_owned(),
                    can_connect: known.is_some()
                        && t.found
                        && word == Some(ConnectionWord::NotConnected)
                        && self.connection.may_write(),
                    can_disconnect: known.is_some()
                        && word.is_some_and(|w| w != ConnectionWord::NotConnected)
                        && self.connection.may_write(),
                    can_approve: needs_codex_approval && self.connection.may_write(),
                    approve_busy: known.is_some() && self.approving_tool == known,
                    approve_hint: needs_codex_approval
                        .then(|| "Approve automatically here, or run /hooks inside Codex.".into()),
                    approve_error: known.and_then(|a| {
                        self.approve_error
                            .as_ref()
                            .filter(|(err_a, _)| *err_a == a)
                            .map(|(_, msg)| msg.clone())
                    }),
                }
            })
            .collect();
        // Four providers, shown the same way, alphabetical (brand rule).
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        let look = look(&self.tools, now, self);
        ToolsProps {
            empty: (!look.loading && rows.iter().all(|r| !r.found)).then(|| EmptyProps {
                title: "No provider found".into(),
                text: "None of the four providers is on this computer. Install Claude Code, Antigravity, Codex or Grok Build, then look again.".into(),
                button: Some("Look again".into()),
            }),
            rows,
            look,
            tray_line: self.tray.tools_line().map(str::to_owned),
            login: LoginProps {
                line: self.start_at_login.line(),
                button: self.start_at_login.button().map(|(l, _)| l.to_owned()),
                turn_on: self.start_at_login.button().is_some_and(|(_, on)| on),
                failed: self.start_at_login.failure().map(str::to_owned),
            },
            update: self.update.props(),
            settings: vec![
                if self.notification_access.off() {
                    "Notifications: off. Stops still show in Now and on the menu bar icon".into()
                } else {
                    "Notifications: when an agent stops or goes quiet".into()
                },
                "Saved work is kept 14 days".into(),
            ],
            account: self.account.props(),
        }
    }

    pub fn settings_props(&self, now: Millis) -> SettingsProps {
        let account = self.account_props(now);
        let web_url = account.server.as_deref().map(crate::account::web_origin);
        let core_version = match &self.connection {
            Connection::Connected { core_version, .. } | Connection::TooOld { core_version } => {
                core_version.clone()
            }
            _ => "Not connected".into(),
        };
        let repo_list = self
            .repositories
            .data()
            .map(|r| r.repositories.as_slice())
            .unwrap_or(&[]);
        let selected_id = self.settings_repo.as_ref();
        let mut proj_by_repo: BTreeMap<&api::RepositoryId, (&api::ProjectId, &str, bool)> =
            BTreeMap::new();
        for v in self.files.views() {
            let local_proj = v.home.known() == Some(rules::repository::Home::Machine);
            for r in &v.repositories {
                proj_by_repo.insert(&r.id, (&v.project.id, v.project.name.as_str(), local_proj));
            }
        }
        let projects = self.files.by_repository();
        let available_teams = self.teams_to_share_with(&account);
        let repos: Vec<SettingsRepoItemProps> = repo_list
            .iter()
            .map(|l| {
                let team_name = l.team.as_ref().map(|tid| {
                    account
                        .teams
                        .iter()
                        .find(|t| t.id == tid.as_str())
                        .map(|t| t.name.clone())
                        .unwrap_or_else(|| "Team".to_owned())
                });
                let cloud_keys_url = match (&web_url, &l.team) {
                    (Some(base), Some(team)) => Some(format!(
                        "{base}/t/{}/r/{}/settings",
                        team.as_str(),
                        web_id_of(l).as_str()
                    )),
                    _ => None,
                };
                let (project_id, project_name, can_unlink) =
                    match proj_by_repo.get(&l.repository.id) {
                        Some((pid, pname, is_local_proj)) => (
                            Some(pid.as_str().to_owned()),
                            Some((*pname).to_owned()),
                            *is_local_proj,
                        ),
                        None => (None, None, false),
                    };
                SettingsRepoItemProps {
                    id: l.repository.id.as_str().to_owned(),
                    name: l.repository.name.clone(),
                    folder: l.folder.clone(),
                    is_git: l.is_git,
                    remote: l.remote.clone(),
                    checkout_count: l.checkouts.len(),
                    project_id,
                    project_name,
                    can_unlink,
                    team_name,
                    is_local_only: l.team.is_none(),
                    cloud_agents: l.cloud_agents.clone(),
                    cloud_keys_url,
                    refused: l
                        .refused
                        .as_ref()
                        .map(|e| rules::repository::refused_line(&e.message)),
                    moving: self.moving_line_of(l),
                    cloud_ended: l.team.as_ref().and_then(|t| self.cloud_ended_line(t)),
                    files: projects
                        .get(&l.repository.id)
                        .and_then(|v| crate::files::left_files(v, &l.repository.id)),
                }
            })
            .collect();
        let selected_repo = selected_id
            .and_then(|id| repo_list.iter().find(|l| &l.repository.id == id))
            .map(|l| {
                let is_local_only = l.team.is_none();
                let load = self.repo_settings.get(&l.repository.id);
                let data = load.and_then(Load::data);
                if is_local_only {
                    SettingsRepoDetailProps {
                        id: l.repository.id.as_str().to_owned(),
                        loading: false,
                        failed: None,
                        checkpoint_storage: "Code only (local on this computer)".into(),
                        checkpoint_retention: "14 days".into(),
                        overlap_rule: "Warn when two sessions touch the same files".into(),
                        active_lease: "15 min".into(),
                        idle_lease: "2 hours".into(),
                    }
                } else if let Some(s) = data {
                    let storage = s.checkpoints.known().map_or_else(
                        || s.checkpoints.as_str().to_owned(),
                        |c| c.label().to_owned(),
                    );
                    let overlap = s
                        .overlap
                        .known()
                        .map_or_else(|| s.overlap.as_str().to_owned(), |o| o.label().to_owned());
                    SettingsRepoDetailProps {
                        id: l.repository.id.as_str().to_owned(),
                        loading: false,
                        failed: None,
                        checkpoint_storage: storage,
                        checkpoint_retention: duration_label(s.checkpoint_keep_ms),
                        overlap_rule: overlap,
                        active_lease: duration_label(s.lease_ms),
                        idle_lease: duration_label(s.idle_lease_ms),
                    }
                } else {
                    SettingsRepoDetailProps {
                        id: l.repository.id.as_str().to_owned(),
                        loading: load.is_some_and(Load::is_waiting),
                        failed: load.and_then(Load::failure).map(|f| f.message.clone()),
                        checkpoint_storage: "—".into(),
                        checkpoint_retention: "—".into(),
                        overlap_rule: "—".into(),
                        active_lease: "—".into(),
                        idle_lease: "—".into(),
                    }
                }
            });
        SettingsProps {
            tab: self.settings_tab,
            theme: self.theme_choice,
            login: LoginProps {
                line: self.start_at_login.line(),
                button: self.start_at_login.button().map(|(l, _)| l.to_owned()),
                turn_on: self.start_at_login.button().is_some_and(|(_, on)| on),
                failed: self.start_at_login.failure().map(str::to_owned),
            },
            update: self.update.props(),
            tray_line: self.tray.tools_line().map(str::to_owned),
            core_version,
            account,
            repos,
            selected_repo,
            available_teams,
            repo_manage_error: self.repo_manage_error.clone(),
            move_button: self.move_button(),
            new_repositories: self.new_repositories_props(),
            may_write: self.connection.may_write(),
            web_url,
            continue_with: self.continue_with_setting().as_str().to_owned(),
            continue_with_busy: self.settings_save_busy,
            continue_with_error: self.settings_save_error.clone(),
            share_counts: self.machine_settings.data().and_then(|s| {
                (s.pilot_phase.known() != Some(rules::settings::PilotPhase::None))
                    .then(|| s.share_counts.known() == Some(rules::settings::ShareCounts::On))
            }),
            link_questions: self.link_questions(),
            notifications: self.notification_access.line().into(),
            notifications_off: self.notification_access.off(),
            fetch_up_to: self.files.media.settings_props(self.connection.may_write()),
        }
    }

    pub fn review_props(&self, r: &Review) -> ReviewProps {
        let phase = match r {
            Review::Closed | Review::Loading { .. } | Review::Done { .. } => ReviewPhase::Loading,
            Review::Shown { .. } => ReviewPhase::Shown,
            Review::Applying { .. } => ReviewPhase::Applying,
            Review::Dropped { .. } => ReviewPhase::Dropped,
            Review::Denied { .. } => ReviewPhase::Denied,
            Review::Invalid { .. } => ReviewPhase::Invalid,
            Review::Failed { .. } => ReviewPhase::Failed,
        };
        let (tool, change, folder) = match r {
            Review::Loading {
                tool,
                change,
                folder,
                ..
            } => (Some(*tool), Some(*change), folder.clone()),
            Review::Failed { tool, change, .. } => (Some(*tool), Some(*change), None),
            _ => match r.preview() {
                Some(p) => (p.tool.known(), p.change.known(), p.folder.clone()),
                None => (None, None, None),
            },
        };
        let name = tool.map_or("the provider", |t| t.label());
        let agent_word = tool.map_or_else(String::new, |t| t.as_str().to_owned());
        let disconnect = change == Some(SetupChange::Disconnect);
        let p = r.preview();
        // Hooks live in the provider's user-home settings file and apply across folders.
        let scopes = vec![ScopeProps {
            label: "Every folder (your settings file in the home folder)".into(),
            folder: None,
            selected: folder.is_none(),
        }];
        let message = match r {
            Review::Dropped { .. } => Some("The file changed after the preview. Nothing was written. These are the lines it would get now.".into()),
            Review::Denied { message, .. } => Some(format!("{message} Nothing was changed.")),
            Review::Invalid { message, .. } => Some(format!("{message} Nothing was changed.")),
            Review::Failed { failure, .. } => Some(format!("{} Nothing was changed.", failure.message)),
            _ => None,
        };
        ReviewProps {
            title: if disconnect {
                format!("Disconnect {name}")
            } else {
                format!("Connect {name}")
            },
            agent_word,
            phase,
            file: p.map_or_else(String::new, |p| p.file.clone()),
            scopes,
            lines: p
                .map(|p| {
                    p.lines
                        .iter()
                        .map(|l| {
                            let side = l.side.known();
                            DiffLineProps {
                                sign: match side {
                                    Some(DiffSide::Added) => "+",
                                    Some(DiffSide::Removed) => "-",
                                    _ => " ",
                                }
                                .into(),
                                text: l.text.clone(),
                                changed: side != Some(DiffSide::Same),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default(),
            backup: p.and_then(|p| p.backup.clone()).map_or_else(
                || "The file is new: there is nothing to back up.".into(),
                |b| format!("A copy of the file goes to {b} first."),
            ),
            button: p.map_or("Change 1 file", apply_label).into(),
            may_apply: r.may_apply() && self.connection.may_write(),
            busy: r.busy(),
            message,
            fix_command: matches!(r, Review::Denied { .. })
                .then(|| p.map(|p| format!("sudo chown \"$USER\" {}", p.file)))
                .flatten(),
            does: vec![
                format!(
                    "When {name} starts, ends a turn or stops, it runs rondun's command, which notes it on this computer."
                ),
                "Before a turn ends, it saves the files you changed and did not commit.".into(),
            ],
            never: vec![
                "Never sends your code or your conversation anywhere.".into(),
                "Never asks for your login.".into(),
                "Never blocks the provider: if rondun fails, the provider goes on.".into(),
            ],
            undo: format!(
                "To undo, press Disconnect beside {name} in Providers, or run `rondun disconnect`. Only our lines are removed."
            ),
        }
    }

    pub fn first_steps_props(&self, tool: Agent) -> FirstStepsProps {
        let s = self.first_steps(tool);
        let name = tool.label();
        FirstStepsProps {
            tool: name.into(),
            agent_word: tool.as_str().into(),
            steps: vec![
                StepProps {
                    text: "Hooks are in the settings file".into(),
                    done: s.written,
                },
                StepProps {
                    text: format!("{name} sent its first event"),
                    done: s.first_event,
                },
                StepProps {
                    text: "The first turn ended and was saved".into(),
                    done: s.first_turn,
                },
            ],
            checks: vec![
                match tool {
                    Agent::Codex => "Did you trust rondun's hooks? In Codex, type /hooks and trust them. They don't run until you do.".into(),
                    _ => format!("Is {name} running in a folder you trust? Hooks wait for that answer."),
                },
                "Was the session started after connecting? Open a new one if not.".into(),
                format!("Are hooks switched off in {name}'s settings?"),
                "Does `~/.rondun/bin/rondun --version` answer in a terminal?".into(),
            ],
        }
    }

    pub fn work_props(&self, work: &crate::work::WorkScreen, now: Millis) -> WorkProps {
        let session = &work.session;
        let cont = &work.cont;
        let rows = self.rows();
        let row = rows.iter().find(|r| &r.session == session);
        let mut facts = Vec::new();
        if let Some(r) = row {
            facts.push(("Provider".into(), r.tool.clone()));
            facts.push(("Project".into(), r.project.clone()));
            if let Some(f) = self.folder(&r.repository) {
                facts.push(("Folder".into(), f.to_owned()));
            }
            facts.push((
                "Last event".into(),
                format!(
                    "{} ({} ago)",
                    hh_mm(r.last_event_at, self.offset),
                    r.since(now)
                ),
            ));
            if let Some(c) = &r.claim {
                facts.push(("Claim".into(), c.replace('_', " ")));
            }
            if let Some(i) = &r.item_view {
                facts.push(("Item".into(), i.status.as_str().replace('_', " ")));
                if let Some(at) = i.saved_work_at {
                    facts.push(("Saved".into(), hh_mm(at.into(), self.offset)));
                }
            }
        }
        let current = row.and_then(|r| r.excluded_provider(now));
        let take_over = row.and_then(|r| r.item_view.as_ref()).and_then(|i| {
            i.actions
                .iter()
                .find(|a| a.action.known() == Some(rules::actions::Action::TakeOver))
        });
        let is_ended = row.is_some_and(|r| {
            matches!(
                r.session_view.word.known(),
                Some(rules::words::SessionWord::Ended | rules::words::SessionWord::TakenOver)
            )
        });
        let continued = row.filter(|r| r.continued.is_some());
        let (allowed, refused) = match take_over {
            // The person said where the work went on: the link comes off first.
            _ if let Some(r) = continued => (false, r.style.word.clone()),
            Some(a) if a.allowed => (true, String::new()),
            Some(a) => (false, a.reason.clone().unwrap_or_default()),
            None if row.is_some() && !is_ended => (true, String::new()),
            None if is_ended => (false, "This session has already ended.".into()),
            None => (false, "This session is no longer on the board.".into()),
        };
        let picked = cont.tool();
        let resume = continued.is_none()
            && picked.is_some()
            && picked == row.and_then(|r| r.session_view.agent.known())
            && current.is_none();
        let suggested_tool = self
            .default_continue_tool(current)
            .map(|a| (a.as_str().to_owned(), a.label().to_owned()));
        let is_stopped = row.is_some_and(|r| r.group == Group::NeedsYou);
        let stopped = row.and_then(|r| match r.session_view.word.known() {
            // The board forgets why a session stopped after a while; its link doesn't.
            _ if let Some(why) = r.continued.as_ref().and_then(|l| l.pause_reason.as_ref()) => {
                Some(why_stopped(&r.tool, Some(why)))
            }
            Some(rules::words::SessionWord::Stopped) => {
                Some(why_stopped(&r.tool, r.session_view.pause_reason.as_ref()))
            }
            Some(rules::words::SessionWord::Quiet) if r.group == Group::NeedsYou => {
                Some(format!("{} went quiet while holding work", r.tool))
            }
            _ => None,
        });
        // Why it stopped no longer asks for anything once its work went on: a fact like others.
        let stop_headline = match continued {
            Some(r) => {
                if let Some(what) = stopped {
                    let reset = r
                        .continued
                        .as_ref()
                        .and_then(|l| l.limit_resets_at)
                        .or(r.session_view.limit_resets_at)
                        .map(|at| rules::stop::limit_reset_line(at.into(), now, self.offset.0));
                    let what = reset.map_or(what.clone(), |line| format!("{what}. {line}"));
                    facts.push(("Stopped".into(), what));
                }
                None
            }
            None => stopped,
        };
        let tools = self
            .tool_views()
            .iter()
            .filter_map(|t| {
                let a = t.tool.known().filter(|a| a.can_launch())?;
                let ready = matches!(
                    t.connection.known(),
                    Some(ConnectionWord::Connected | ConnectionWord::WaitingFirstEvent)
                );
                let enabled = ready && Some(a) != current;
                Some(ToolChoiceProps {
                    word: a.as_str().into(),
                    name: a.label().into(),
                    selected: picked == Some(a),
                    enabled,
                    reason: if enabled
                        && row.is_some_and(|r| r.session_view.agent.known() == Some(a))
                    {
                        "Original chat".into()
                    } else if Some(a) == current {
                        "Current provider".into()
                    } else if !ready {
                        "Not connected".into()
                    } else {
                        String::new()
                    },
                })
            })
            .collect();
        let item = row.and_then(|r| r.item.clone());
        let session_project_id = row
            .and_then(|r| self.project_of(&r.repository))
            .map(|p| p.as_str().to_owned());
        let suggested_title = row
            .filter(|r| !r.is_fallback_title)
            .map(|r| r.title.clone());
        let plan = self.files.plan_of(session).map(|(full, path)| (path, full));
        let mut plan_detail = match work.plan.data() {
            Some(p) => {
                let steps: Vec<PlanStepProps> = p
                    .steps
                    .iter()
                    .map(|s| {
                        PlanStepProps::from_step(
                            s.text.clone(),
                            s.status.as_str().to_owned(),
                            s.status.known(),
                        )
                    })
                    .collect();
                let (done, total, left) = match &p.summary {
                    Some(s) => (
                        s.done,
                        s.done + s.in_progress + s.pending,
                        s.in_progress + s.pending,
                    ),
                    None => (0, 0, 0),
                };
                let full_path = p
                    .project
                    .as_ref()
                    .zip(p.file_path.as_ref())
                    .and_then(|(pid, rel)| {
                        self.files
                            .project(pid)
                            .map(|v| crate::files::full_path(&v.folder, rel))
                    })
                    .or_else(|| plan.as_ref().map(|(_, full)| full.clone()));
                SessionPlanProps {
                    provider_history: None,
                    loading: false,
                    file_path: p
                        .file_path
                        .clone()
                        .or_else(|| plan.as_ref().map(|(rel, _)| rel.clone())),
                    full_path,
                    project_id: p
                        .project
                        .as_ref()
                        .map(|pid| pid.as_str().to_owned())
                        .or(session_project_id),
                    suggested_title,
                    approved: p.approved,
                    done,
                    total,
                    left,
                    steps,
                }
            }
            None => SessionPlanProps {
                loading: work.plan.is_waiting(),
                file_path: plan.as_ref().map(|(rel, _)| rel.clone()),
                full_path: plan.as_ref().map(|(_, full)| full.clone()),
                project_id: session_project_id,
                suggested_title,
                ..SessionPlanProps::default()
            },
        };
        plan_detail.provider_history = self.plans.data().and_then(|list| {
            list.plans
                .iter()
                .find(
                    |entry| match (&plan_detail.project_id, &plan_detail.file_path) {
                        (Some(project), Some(path)) => {
                            entry.project.id.as_str() == project && &entry.path == path
                        }
                        _ => entry.session.as_ref() == Some(session),
                    },
                )
                .filter(|entry| crate::plans::changed_tools(entry))
                .map(crate::plans::by_line)
        });
        let workspace_detail = match work.workspace.data() {
            Some(ws) => SessionWorkspaceProps {
                loading: false,
                workspaces: ws
                    .workspaces
                    .iter()
                    .map(|w| WorkspaceAccessProps {
                        project_id: w.project.id.as_str().to_owned(),
                        project_name: w.project.name.clone(),
                        folder: w.folder.clone(),
                        access: w.access.clone(),
                        via: w.via.clone(),
                    })
                    .collect(),
                activity: ws
                    .activity
                    .iter()
                    .map(|a| FileTouchProps {
                        project_id: a.project.id.as_str().to_owned(),
                        project_name: a.project.name.clone(),
                        path: a.path.clone(),
                        access: a.access.clone(),
                        source: a.source.clone(),
                        when: when(a.at.into(), now, self.offset),
                    })
                    .collect(),
            },
            None => SessionWorkspaceProps {
                loading: work.workspace.is_waiting(),
                ..SessionWorkspaceProps::default()
            },
        };

        let mut gets: Vec<String> = GETS.iter().map(|s| (*s).to_owned()).collect();
        if plan.is_some() || plan_detail.file_path.is_some() {
            gets.push("The plan".into());
        }
        let tool_name = picked.map_or("the provider", |t| t.label());
        let (phase, message, busy_label) = match cont {
            Continue::Closed => (ContinuePhase::Closed, String::new(), String::new()),
            Continue::Picking { .. } => (ContinuePhase::Picking, String::new(), String::new()),
            Continue::Offering { .. } => (
                ContinuePhase::Offering,
                "Preparing to continue…".into(),
                "Preparing…".into(),
            ),
            Continue::StartingLocal { .. } if resume => (
                ContinuePhase::Launching,
                format!("Reopening the conversation in {tool_name}…"),
                "Reopening…".into(),
            ),
            Continue::StartingLocal { .. } => (
                ContinuePhase::Launching,
                format!("Preparing handoff for {tool_name}…"),
                "Preparing handoff…".into(),
            ),
            Continue::Launched { opened: false, .. } => (
                ContinuePhase::Launching,
                format!("Opening {tool_name} in Terminal…"),
                "Opening Terminal…".into(),
            ),
            Continue::Launched { opened: true, .. } if resume => (
                ContinuePhase::Waiting,
                format!("Send a message in {tool_name} to continue the original conversation."),
                String::new(),
            ),
            Continue::Launched { opened: true, .. } => (
                ContinuePhase::Waiting,
                format!(
                    "Waiting for {tool_name} to start… Until it does, the work stays with the previous session."
                ),
                String::new(),
            ),
            Continue::Waiting { opened, .. } => (
                ContinuePhase::Waiting,
                if *opened {
                    format!(
                        "Waiting for {tool_name} to start. Until it does, the work stays with the old session."
                    )
                } else {
                    format!("Ready. Open {tool_name} to continue; until it starts, nothing moves.")
                },
                String::new(),
            ),
            Continue::Cancelling { .. } => (
                ContinuePhase::Cancelling,
                "Cancelling…".into(),
                "Cancelling…".into(),
            ),
            Continue::Continued { at, .. } | Continue::ContinuedLocal { at, .. } => (
                ContinuePhase::Continued,
                format!(
                    "Continued in {tool_name} at {}.",
                    hh_mm((*at).into(), self.offset)
                ),
                String::new(),
            ),
            Continue::Cancelled { .. } => (
                ContinuePhase::Cancelled,
                "Cancelled. Nothing moved.".into(),
                String::new(),
            ),
            Continue::Failed {
                failure,
                fence_refused,
                ..
            } => (
                ContinuePhase::Failed,
                if *fence_refused {
                    failure.message.clone()
                } else {
                    format!("{} Nothing moved.", failure.message)
                },
                String::new(),
            ),
        };
        let (command, worktree_folder) = match cont {
            Continue::Launched { script, folder, .. } => {
                (launch_script_command(script), Some(folder.clone()))
            }
            Continue::Waiting { .. } => (
                match (&item, picked) {
                    (Some(i), Some(t)) => continue_command(i, t, &self.launch_choice(t)),
                    _ => String::new(),
                },
                None,
            ),
            _ => (String::new(), None),
        };
        let fence_refused = matches!(
            cont,
            Continue::Failed {
                fence_refused: true,
                ..
            }
        );
        let fallback_command = if fence_refused {
            let target = item
                .as_ref()
                .map(|i| i.as_str())
                .unwrap_or_else(|| session.as_str());
            picked.map_or_else(String::new, |t| {
                manual_continue_command(target, t, &self.launch_choice(t))
            })
        } else {
            String::new()
        };
        let handover_active = matches!(
            phase,
            ContinuePhase::Offering
                | ContinuePhase::Launching
                | ContinuePhase::Waiting
                | ContinuePhase::Cancelling
        );
        let can_continue = (allowed
            || row.is_some_and(|r| {
                continued.is_none() && r.session_view.agent.known().is_some() && current.is_none()
            }))
            && self.connection.may_write()
            && self.offers_continue();
        let back_label = match work.return_to {
            Section::History => "← History",
            Section::Plans => "← Plans",
            Section::Files => "← Projects",
            _ => "← Sessions",
        }
        .into();
        WorkProps {
            session_id: session.0.clone(),
            row: row.map(|r| row_props(r, now, self)),
            tab: work.tab,
            back_label,
            is_stopped,
            stop_headline,
            can_continue,
            handover_active,
            suggested_tool,
            facts,
            cont: ContinueProps {
                resume,
                phase,
                tools,
                gets,
                not_gets: DOES_NOT_GET.iter().map(|s| (*s).to_owned()).collect(),
                command,
                terminal_button: format!("Open {tool_name} in Terminal"),
                message,
                allowed: allowed || resume,
                refused: if resume { String::new() } else { refused },
                picked_word: picked.map_or_else(String::new, |t| t.as_str().to_owned()),
                picked_name: picked.map_or_else(String::new, |t| t.label().to_owned()),
                worktree_folder,
                fence_refused,
                fallback_command,
                busy_label,
                options: picked
                    .filter(|_| phase == ContinuePhase::Picking)
                    .map(|t| self.launch_options(t)),
            },
            read_only: !self.connection.may_write(),
            plan,
            plan_detail,
            workspace_detail,
            link: row.and_then(|r| self.link_props(r, now)),
        }
    }
}

impl Group {
    /// Whether rows of this group are drawn with emphasis.
    pub fn urgent(self) -> bool {
        self == Group::NeedsYou
    }
}

impl Connection {
    /// The footer's few words about the core.
    pub fn footer(&self) -> &'static str {
        match self {
            Connection::Connected { .. } => "Connected to rondun on this computer",
            Connection::Connecting => "Reaching rondun on this computer…",
            Connection::Lost { .. } => "rondun on this computer is not answering",
            Connection::TooOld { .. } => "This app is too old",
        }
    }
}

/// Each word can match a different field in the same row.
pub(crate) fn matches_list<'a>(query: &str, fields: impl IntoIterator<Item = &'a String>) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    let mut text = String::new();
    for field in fields {
        text.push_str(&field.to_lowercase());
        text.push('\n');
    }
    query.split_whitespace().all(|word| text.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_become_messages() {
        let m = Action::StartContinue
            .msg(Millis(1), || "t1".into())
            .unwrap();
        assert!(matches!(m, Msg::Continue { takeover, .. } if takeover.as_str() == "t1"));
        assert!(
            Action::Connect("napping".into())
                .msg(Millis(1), String::new)
                .is_none()
        );
        assert!(matches!(
            Action::Connect("claude-code".into()).msg(Millis(1), String::new),
            Some(Msg::Connect {
                tool: Agent::ClaudeCode,
                ..
            })
        ));
        assert!(matches!(
            Action::ShowSettings.msg(Millis(1), String::new),
            Some(Msg::Show {
                section: Section::Settings,
                ..
            })
        ));
        assert!(matches!(
            Action::SelectLocalWorkspace.msg(Millis(1), String::new),
            Some(Msg::SelectLocalWorkspace)
        ));
        assert!(matches!(
            Action::DismissOverlay.msg(Millis(1), String::new),
            Some(Msg::DismissOverlay)
        ));
        assert_eq!(
            crate::account::web_origin("https://api.rondun.com/"),
            "https://app.rondun.com"
        );
    }
}
