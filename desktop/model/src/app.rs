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
use api::requests::{Board, One, TakeoverOffer, ToolsAnswer};
use api::routes::{self, Method};
use api::views::{TakeoverView, ToolView};
use api::{LOCAL_TEAM, OpenWord, RepositoryId, SessionId, TakeoverId, Time};
use rules::ClosedList;
use rules::Millis;
use rules::session::{Agent, PauseReason};
use rules::setup::{ConnectionWord, SetupChange};
use rules::takeover::TakeoverReason;
use rules::words::SessionWord;
use serde::de::DeserializeOwned;

use crate::clock::Offset;
use crate::connection::Connection;
use crate::load::{Failure, Load};
use crate::login::StartAtLogin;
use crate::now::{Order, ProjectNames, Row, rows};
use crate::review::{Folder, Refused, Review, ReviewMove};
use crate::tray::Tray;
use crate::work::{Continue, ContinueMove, WorkScreen, continue_command};

/// The window's three sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, hot_ui::HotValue)]
pub enum Section {
    #[default]
    Now,
    History,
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
        ProjectNames::new()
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

    fn read_tools(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(out, Target::Tools, "local_tools", &[], None);
        self.tools = std::mem::take(&mut self.tools).request(g, now);
    }

    fn read_repositories(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(out, Target::Repositories, "local_repositories", &[], None);
        self.repositories = std::mem::take(&mut self.repositories).request(g, now);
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
                self.connection = Connection::Connected {
                    core_version,
                    since: now,
                };
                // Everything is read again: the core may have changed while we were away.
                self.read_tools(&mut out, now);
                self.read_repositories(&mut out, now);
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
            }
            Msg::Back => {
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
        }
        out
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
