//! The whole app's state and its one [`AppModel::update`]: a message in (an answer, a feed
//! event, a tick of the clock, a click), the requests and effects to carry out next out. The app
//! sends the requests through `desktop-link` and gives the answers back as messages.
//!
//! Every request has a generation from one counter. An answer is matched to what asked by its
//! generation; an answer nobody waits for any more is dropped.

use std::collections::BTreeMap;

use api::error::{Current, ErrorBody};
use api::feed::{FeedKind, POLL_EVERY_MS};
use api::local::{RepositoriesAnswer, SetupApply, SetupPreviewRequest, SetupPreviewView};
use api::project::{
    FolderDecision, FollowSet, LocalFileRestore, LocalFileVersions, LocalProjectFiles,
    LocalProjects, ProjectShare,
};
use api::requests::{Board, One, TakeoverOffer, ToolsAnswer};
use api::routes::{self, Method};
use api::views::{TakeoverView, ToolView};
use api::{
    LOCAL_TEAM, OpenWord, ProjectFileId, ProjectId, RepositoryId, SessionId, TakeoverId, Time,
};
use rules::ClosedList;
use rules::Millis;
use rules::project::{FolderChoice, Follow};
use rules::session::{Agent, PauseReason};
use rules::setup::{ConnectionWord, SetupChange};
use rules::takeover::TakeoverReason;
use rules::words::SessionWord;
use serde::de::DeserializeOwned;

use crate::account::{Account, Code};
use crate::clock::Offset;
use crate::connection::Connection;
use crate::files::{Act, ActMove, Button, FileHistory, Files, ProjectAsk};
use crate::load::{Failure, Load};
use crate::login::StartAtLogin;
use crate::now::{Order, ProjectNames, Row, rows};
use crate::review::{Folder, Refused, Review, ReviewMove};
use crate::tray::Tray;
use crate::updates::{AppUpdate, Reach, UpdateOut};
use crate::work::{Continue, ContinueMove, WorkScreen, continue_command};

/// The window's sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, hot_ui::HotValue)]
pub enum Section {
    #[default]
    Now,
    History,
    /// Project files on this computer.
    Files,
    Tools,
}

/// What the window shows. Screens with their own state carry it here, in one place.
#[derive(Clone, Debug, PartialEq)]
pub enum Screen {
    /// First open: what it does, and one button.
    Welcome,
    Section(Section),
    Review(Review),
    /// "Connected" is not yet "working": three steps that tick on real events.
    FirstSteps {
        tool: Agent,
    },
    Work(WorkScreen),
}

/// What a request was for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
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
    /// A project's button.
    ProjectAct(ProjectId, Button),
    /// Restoring a version of a file.
    Restore(ProjectFileId),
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
    Ask(Ask),
    /// Open a terminal in `folder` that runs `command`.
    OpenTerminal {
        folder: String,
        command: String,
    },
    /// A system notification; `tag` is the session it is about.
    Notify {
        title: String,
        body: String,
        tag: String,
    },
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
}

/// What comes in.
#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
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
    /// Continue pressed; the app made the takeover's id.
    Continue {
        takeover: TakeoverId,
        now: Millis,
    },
    OpenTerminal,
    CancelContinue {
        now: Millis,
    },
    Copy(String),
    SetOrder(Order),
    TrayChanged(Tray),
    ReduceMotion(bool),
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
    /// Opens a file's local history, or closes it when it is open.
    OpenFileHistory {
        project: ProjectId,
        file: ProjectFileId,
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
    /// [Share with <team>]: the team the person saw offered.
    ShareProject {
        project: ProjectId,
        team: api::TeamId,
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
    pub order: Order,
    pub tray: Tray,
    pub reduce_motion: bool,
    pub start_at_login: StartAtLogin,
    /// This computer's sign-in to the team server.
    pub account: Account,
    /// Project files on this computer.
    pub files: Files,
    /// Updates of rondun.
    pub update: AppUpdate,
    /// The last word seen per session, to notify once when one stops or goes quiet.
    seen_words: BTreeMap<SessionId, String>,
    pending: BTreeMap<u64, Target>,
    next_generation: u64,
    /// The newest app clock reading.
    pub now: Millis,
    /// When the boards were last asked for, for the 5-second poll.
    last_poll: Millis,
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
            order: Order::default(),
            tray: Tray::default(),
            reduce_motion: false,
            start_at_login: StartAtLogin::default(),
            account: Account::default(),
            files: Files::default(),
            update: AppUpdate::default(),
            seen_words: BTreeMap::new(),
            pending: BTreeMap::new(),
            next_generation: 1,
            now: Millis::ZERO,
            last_poll: Millis::ZERO,
        }
    }

    /// Every row of every board that has data.
    pub fn rows(&self) -> Vec<Row> {
        rows(
            self.boards.values().filter_map(Load::data),
            self.offset,
            &self.project_names(),
        )
    }

    /// The name of each repository's project, from the core's list of projects.
    pub fn project_names(&self) -> ProjectNames {
        self.files.names()
    }

    /// What project files need decided, in one sentence, when something does: Now and the menu
    /// show it.
    pub fn files_need(&self) -> Option<String> {
        self.files
            .needs()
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

    /// The core's count of what needs the person, summed over the boards.
    pub fn needs_you(&self) -> u32 {
        crate::now::needs_you(self.boards.values().filter_map(Load::data))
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

    fn ask(
        &mut self,
        out: &mut Vec<Out>,
        target: Target,
        route: &str,
        values: &[&str],
        body: Option<serde_json::Value>,
    ) -> u64 {
        let id = self.next_generation;
        self.next_generation += 1;
        let r = routes::route(route).expect("a route of the contract");
        self.pending.insert(id, target);
        out.push(Out::Ask(Ask {
            id,
            method: r.method,
            path: routes::fill(r.path, values),
            body,
        }));
        id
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

    fn read_tools(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(out, Target::Tools, "local_tools", &[], None);
        self.tools = std::mem::take(&mut self.tools).request(g, now);
    }

    fn read_repositories(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(out, Target::Repositories, "local_repositories", &[], None);
        self.repositories = std::mem::take(&mut self.repositories).request(g, now);
    }

    fn read_projects(&mut self, out: &mut Vec<Out>, now: Millis) -> u64 {
        let g = self.ask(out, Target::Projects, "local_projects", &[], None);
        self.files.changed_since_read = false;
        self.files.projects = std::mem::take(&mut self.files.projects).request(g, now);
        g
    }

    fn read_files(&mut self, out: &mut Vec<Out>, project: ProjectId, now: Millis) {
        let g = self.ask(
            out,
            Target::ProjectFiles(project.clone()),
            "local_project_files",
            &[project.as_str()],
            None,
        );
        let load = self.files.lists.remove(&project).unwrap_or_default();
        self.files.lists.insert(project, load.request(g, now));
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
        g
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

    fn read_board(&mut self, out: &mut Vec<Out>, repository: RepositoryId, now: Millis) {
        let g = self.ask(
            out,
            Target::Board(repository.clone()),
            "board",
            &[LOCAL_TEAM, repository.as_str()],
            None,
        );
        let load = self.boards.remove(&repository).unwrap_or_default();
        self.boards.insert(repository, load.request(g, now));
    }

    fn read_takeover(&mut self, out: &mut Vec<Out>, repository: &RepositoryId, id: &TakeoverId) {
        self.ask(
            out,
            Target::TakeoverRead(id.clone()),
            "takeover_read",
            &[LOCAL_TEAM, repository.as_str(), id.as_str()],
            None,
        );
    }

    /// The one update function.
    pub fn update(&mut self, msg: Msg) -> Vec<Out> {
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
                // A list or history asked while the core was away was never answered.
                let lists: Vec<ProjectId> = self.files.lists.keys().cloned().collect();
                for p in lists {
                    self.read_files(&mut out, p, now);
                }
                if self.files.history.is_some() {
                    self.read_versions(&mut out, now);
                }
                let repos: Vec<RepositoryId> = self.boards.keys().cloned().collect();
                for r in repos {
                    self.read_board(&mut out, r, now);
                }
                self.last_poll = now;
            }
            Msg::Disconnected { now } => {
                self.now = now;
                if !matches!(self.connection, Connection::Lost { .. }) {
                    self.connection = Connection::Lost { since: now };
                }
                // Requests on the old connection will never be answered: fail them, so no
                // button stays busy forever and nothing reports success.
                let pending = std::mem::take(&mut self.pending);
                for (id, target) in pending {
                    self.settle(&mut out, id, target, Err((Failure::lost(), None)), now);
                }
            }
            Msg::Answer {
                id,
                status,
                body,
                now,
            } => {
                self.now = now;
                if let Some(target) = self.pending.remove(&id) {
                    let result = if (200..300).contains(&status) {
                        Ok(body)
                    } else {
                        Err(failure(status, body))
                    };
                    self.settle(&mut out, id, target, result, now);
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
                self.read_board(&mut out, repository, now);
            }
            Msg::Tick { now } => {
                self.now = now;
                self.update_out(&mut out, |u| u.tick(now));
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
            Msg::LookForTools { now } => {
                self.screen = Screen::Section(Section::Tools);
                self.read_tools(&mut out, now);
            }
            Msg::Show { section, now } => {
                self.screen = Screen::Section(section);
                if section == Section::Tools && !self.tools.is_waiting() {
                    self.read_tools(&mut out, now);
                }
                if section == Section::Tools {
                    // A sign-in made with the command shows when Tools opens.
                    self.read_account(&mut out);
                }
                if section == Section::Files {
                    // The tab shows every project; a project opened before is closed.
                    self.files.open = None;
                    self.files.history = None;
                    if !self.files.projects.is_waiting() {
                        self.read_projects(&mut out, now);
                    }
                }
            }
            Msg::Connect { tool, now } => {
                self.open_review(&mut out, tool, SetupChange::Connect, None, now)
            }
            Msg::Disconnect { tool, now } => {
                self.open_review(&mut out, tool, SetupChange::Disconnect, None, now)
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
                self.screen = Screen::Section(Section::Tools);
            }
            Msg::OpenWork { session } => {
                self.screen = Screen::Work(WorkScreen {
                    session,
                    cont: Continue::Closed,
                });
                // Its project's files say whether the session has a saved plan.
                let now = self.now;
                self.read_wanted_lists(&mut out, now);
            }
            Msg::Back => {
                if self.screen == Screen::Section(Section::Files) && self.files.open.is_some() {
                    self.files.open = None;
                    self.files.history = None;
                    return out;
                }
                self.screen = Screen::Section(match &self.screen {
                    Screen::Review(_) | Screen::FirstSteps { .. } => Section::Tools,
                    _ => Section::Now,
                });
            }
            Msg::OpenContinue => self.move_continue(ContinueMove::Open),
            Msg::PickTool(tool) => self.move_continue(ContinueMove::Pick(tool)),
            Msg::Continue { takeover, now: _ } => self.start_continue(&mut out, takeover),
            Msg::OpenTerminal => {
                if let Screen::Work(w) = &self.screen
                    && let Continue::Waiting { tool, takeover, .. } = &w.cont
                {
                    let folder = self
                        .repo_of(&w.session)
                        .and_then(|r| self.folder(&r).map(str::to_owned))
                        .unwrap_or_else(|| "~".into());
                    out.push(Out::OpenTerminal {
                        folder,
                        command: continue_command(&takeover.item, *tool),
                    });
                    self.move_continue(ContinueMove::TerminalOpened);
                }
            }
            Msg::CancelContinue { now: _ } => {
                if let Screen::Work(w) = &self.screen
                    && let Continue::Waiting { takeover, .. } = &w.cont
                    && let Some(repo) = self.repo_of(&w.session)
                {
                    let id = takeover.id.clone();
                    let g = self.ask(
                        &mut out,
                        Target::Cancel,
                        "takeover_cancel",
                        &[LOCAL_TEAM, repo.as_str(), id.as_str()],
                        None,
                    );
                    self.move_continue(ContinueMove::Cancel { generation: g });
                }
            }
            Msg::Copy(text) => out.push(Out::Copy(text)),
            Msg::SetOrder(order) => self.order = order,
            Msg::TrayChanged(tray) => self.tray = tray,
            Msg::ReduceMotion(on) => self.reduce_motion = on,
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
                    self.read_versions(&mut out, now);
                }
            }
            Msg::OpenProject { project, now } => {
                self.screen = Screen::Section(Section::Files);
                self.files.history = None;
                self.files.open = Some(project.clone());
                self.read_files(&mut out, project, now);
            }
            Msg::OpenFileHistory { project, file, now } => {
                if self.files.history.as_ref().is_some_and(|h| h.file == file) {
                    self.files.history = None;
                } else {
                    self.files.history = Some(FileHistory {
                        project,
                        file,
                        versions: Load::Idle,
                        restore: Act::Idle,
                    });
                    self.read_versions(&mut out, now);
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
            Msg::ShareProject {
                project,
                team,
                now: _,
            } => {
                if self.files.project(&project).is_some() {
                    let body = ProjectShare { team: team.clone() };
                    self.press(
                        &mut out,
                        project,
                        Button::Share,
                        ProjectAsk::Share(team),
                        "local_project_share",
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
            } => self.account.answered(generation, read, failed),
            Msg::OpenUrl(url) => out.push(Out::OpenUrl(url)),
        }
        out
    }

    /// A project's button was pressed: send it unless that button is busy or writes are off.
    fn press(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        button: Button,
        ask: ProjectAsk,
        route: &str,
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
            &[project.as_str()],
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

    fn repo_of(&self, session: &SessionId) -> Option<RepositoryId> {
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

    fn move_continue(&mut self, mv: ContinueMove) {
        if let Screen::Work(w) = &mut self.screen {
            w.cont = std::mem::take(&mut w.cont).step(mv);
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
        let g = self.ask(
            out,
            Target::Offer,
            "takeover_offer",
            &[LOCAL_TEAM, row.repository.as_str(), takeover.as_str()],
            Some(serde_json::to_value(body).expect("JSON")),
        );
        self.move_continue(ContinueMove::Start {
            takeover,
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
            Target::Tools => {
                let r = parse::<ToolsAnswer>(result).map_err(|(f, _)| f);
                self.tools = std::mem::take(&mut self.tools).answer(id, r, now);
            }
            Target::Repositories => {
                let r = parse::<RepositoriesAnswer>(result).map_err(|(f, _)| f);
                let ok = r.is_ok();
                self.repositories = std::mem::take(&mut self.repositories).answer(id, r, now);
                if ok && self.repositories.generation() == id {
                    let ids: Vec<RepositoryId> = self
                        .repositories
                        .data()
                        .map(|r| {
                            r.repositories
                                .iter()
                                .map(|l| l.repository.id.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    // Boards of repositories that are gone are dropped; new ones are read.
                    self.boards.retain(|k, _| ids.contains(k));
                    for r in ids {
                        if !self.boards.get(&r).is_some_and(Load::is_waiting) {
                            self.read_board(out, r, now);
                        }
                    }
                }
            }
            Target::Board(repo) => {
                let r = parse::<Board>(result).map_err(|(f, _)| f);
                let load = self.boards.remove(&repo).unwrap_or_default();
                let first = load.data().is_none();
                let load = load.answer(id, r, now);
                if load.generation() == id
                    && let Some(board) = load.data()
                {
                    self.notice(out, board, first);
                }
                self.boards.insert(repo, load);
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
                    // The change is on disk: leave the review, and read the tools again.
                    self.screen = match (change, tool.tool.known()) {
                        (SetupChange::Connect, Some(t)) => Screen::FirstSteps { tool: t },
                        _ => Screen::Section(Section::Tools),
                    };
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
                        self.files.open = None;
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
                    self.files.lists.insert(project, load.answer(id, r, now));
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
            Target::ProjectAct(project, button) => {
                let r = result.map(|_| ()).map_err(|(f, _)| f);
                // The core's new state is read again; the button stays busy until it is shown.
                let read = if self.connection.may_write() {
                    let g = self.read_projects(out, now);
                    if self.files.lists.contains_key(&project) {
                        self.read_files(out, project.clone(), now);
                    }
                    g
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
        }
    }

    /// A notification when a session stops or goes quiet while the app runs. Not for normal
    /// turns, and not for what was already so when the board was first read.
    fn notice(&mut self, out: &mut Vec<Out>, board: &Board, first: bool) {
        for s in &board.sessions {
            let word = s.word.as_str().to_owned();
            let before = self.seen_words.insert(s.id.clone(), word.clone());
            let alarming = matches!(
                s.word.known(),
                Some(SessionWord::Stopped | SessionWord::Quiet)
            );
            if first || !alarming || before.as_deref() == Some(word.as_str()) {
                continue;
            }
            let row = rows([board], self.offset, &self.project_names())
                .into_iter()
                .find(|r| r.session == s.id)
                .expect("the session's row");
            out.push(Out::Notify {
                title: format!("{}: {}", row.tool, row.style.word),
                body: row.title.clone(),
                tag: s.id.0.clone(),
            });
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

    /// Go to the first-open screen if it applies; the app calls this once the first answers
    /// are in.
    pub fn welcome_if_first_open(&mut self) {
        if self.is_first_open() && self.screen == Screen::Section(Section::Now) {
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

#[cfg(test)]
mod tests;
