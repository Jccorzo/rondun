//! What each view is given (props) and what it gives back (actions), built from [`AppModel`] at
//! a moment. Views draw props as they are: every word, count and tone is decided here or by the
//! core, never in a view.

use hot_ui::{HotAction, HotValue};
use rules::ClosedList;
use rules::Millis;
use rules::session::Agent;
use rules::setup::{ConnectionWord, DiffSide, SetupChange};

use crate::app::{AppModel, Msg, Screen, Section};
use crate::clock::hh_mm;
use crate::connection::Connection;
use crate::load::{Load, Look};
use crate::now::{Group, Order, Row, history_rows, now_rows};
use crate::review::{Review, apply_label};
use crate::style::{StateStyle, Tone};
use crate::work::{Continue, DOES_NOT_GET, GETS, continue_command};

/// Everything a view can ask for.
#[derive(Clone, Debug, PartialEq, HotAction)]
pub enum Action {
    ShowNow,
    ShowHistory,
    ShowTools,
    LookForTools,
    /// A tool's word, such as `claude-code`.
    Connect(String),
    Disconnect(String),
    /// `None`: every folder; else one folder.
    SetScope(Option<String>),
    Apply,
    CancelReview,
    Copy(String),
    /// A session id.
    OpenWork(String),
    Back,
    OpenContinue,
    PickTool(String),
    StartContinue,
    OpenTerminal,
    CancelContinue,
    SetOrder(Order),
    /// Start at login: on (`true`) or off.
    SetStartAtLogin(bool),
    ShowFiles,
    /// A project's id.
    OpenProject(String),
    /// A project's id and a file's id.
    OpenFileHistory(String, String),
    /// A project's id and the choice's word (`put_back`, `delete_them`).
    FolderDecision(String, String),
    /// A project's id; kept on this machine (`true`) or not.
    SetFollow(String, bool),
    /// A project's id and the team's id.
    ShareProject(String, String),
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
    /// Opens a web page (the sign-in's approval page).
    OpenUrl(String),
    /// Looks for a newer version of rondun.
    CheckForUpdates,
    /// Updates rondun to the version that is ready.
    Update,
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
            Action::ShowHistory => Msg::Show {
                section: Section::History,
                now,
            },
            Action::ShowTools => Msg::Show {
                section: Section::Tools,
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
            Action::Back => Msg::Back,
            Action::OpenContinue => Msg::OpenContinue,
            Action::PickTool(w) => Msg::PickTool(tool(&w)?),
            Action::StartContinue => Msg::Continue {
                takeover: api::TakeoverId::new(new_id()),
                now,
            },
            Action::OpenTerminal => Msg::OpenTerminal,
            Action::CancelContinue => Msg::CancelContinue { now },
            Action::SetOrder(order) => Msg::SetOrder(order),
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
            Action::FolderDecision(p, choice) => Msg::FolderDecision {
                project: api::ProjectId::new(p),
                choice: rules::project::FolderChoice::parse(&choice)?,
                now,
            },
            Action::ShareProject(p, t) => Msg::ShareProject {
                project: api::ProjectId::new(p),
                team: api::TeamId::new(t),
                now,
            },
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
    let failed = load
        .failure()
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

/// The window frame.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ShellProps {
    pub product: String,
    pub section: Section,
    /// The number that needs the person, from the core; 0 shows none.
    pub needs_you: u32,
    /// The connection banner, if any.
    pub banner: Option<String>,
    pub footer: String,
    /// The section tabs are hidden on the first-open screen.
    pub show_tabs: bool,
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

/// One row of Now or History.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct RowProps {
    pub id: String,
    pub title: String,
    pub tool: String,
    pub project: String,
    pub style: StateStyle,
    /// "for 12 min".
    pub since: String,
    /// "last event 14:05".
    pub when: String,
    pub lane: LaneProps,
    /// What a screen reader reads: state, work, tool, time.
    pub spoken: String,
}

fn row_props(r: &Row, now: Millis, m: &AppModel) -> RowProps {
    let age = (now - r.last_event_at).0.max(0) as f32;
    let head = (1.0 - age / LANE_SPAN.0 as f32).clamp(0.0, 1.0);
    RowProps {
        id: r.session.0.clone(),
        title: r.title.clone(),
        tool: r.tool.clone(),
        project: r.project.clone(),
        since: format!("for {}", r.since(now)),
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
    }
}

/// A group of Now with its own count.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct GroupProps {
    pub title: String,
    pub rows: Vec<RowProps>,
}

/// Why a list is empty and the one next step.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct EmptyProps {
    pub title: String,
    pub text: String,
    pub button: Option<String>,
}

/// Now.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct NowProps {
    pub groups: Vec<GroupProps>,
    pub order: Order,
    pub empty: Option<EmptyProps>,
    pub look: LookProps,
    /// Writes are off: the core can't be reached.
    pub read_only: bool,
    /// "Project files need you: …", on top, linking to Files.
    pub files_need: Option<String>,
}

/// History: one line per piece of work that ended.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct HistoryProps {
    pub sentence: String,
    pub rows: Vec<RowProps>,
    pub empty: Option<EmptyProps>,
}

/// One tool in the Tools table.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ToolRowProps {
    /// The tool's word, for actions.
    pub word: String,
    pub name: String,
    pub found: bool,
    /// The connection word's text.
    pub connection: String,
    pub tone: Tone,
    pub file: String,
    /// What the tool says when it stops.
    pub reports: String,
    pub can_connect: bool,
    pub can_disconnect: bool,
}

/// Tools.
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
    pub account: crate::account::AccountProps,
}

/// The start at login line of Tools.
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

/// What a tool says when it stops (desktop/experience.md, section 7).
pub fn reports(tool: Agent) -> &'static str {
    match tool {
        Agent::ClaudeCode => "Says why it stopped: usage limit, billing or an error",
        Agent::Antigravity => "Says that it stopped, with an error text; not a usage limit",
        Agent::Codex => "Says when it stops at a usage limit or for billing; other stops, not why",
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
    pub steps: Vec<StepProps>,
    pub checks: Vec<String>,
}

/// A tool to continue with.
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
    Waiting,
    Cancelling,
    Continued,
    Cancelled,
    Failed,
}

/// The Continue panel.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ContinueProps {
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
}

/// One piece of work.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct WorkProps {
    pub row: Option<RowProps>,
    /// Label and value pairs: tool, project, folder, item, claim, last event.
    pub facts: Vec<(String, String)>,
    pub cont: ContinueProps,
    pub read_only: bool,
    /// The session's saved plan: its path in the project, and its full path for [Open].
    pub plan: Option<(String, String)>,
}

/// The first open: one sentence, a picture of a lane with a joint, three promises, one button.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct WelcomeProps {
    pub title: String,
    pub lead: String,
    pub caption: String,
    /// The three promises: a short line and what it means.
    pub promises: Vec<(String, String)>,
    pub button: String,
    pub button_note: String,
}

/// The words of the first open (desktop/experience.md, section 2, step 1).
pub fn welcome_props() -> WelcomeProps {
    let p = crate::PRODUCT;
    WelcomeProps {
        title: "When one agent stops, another continues the work.".into(),
        lead: format!(
            "{p} stays beside the clock. After every turn it saves what an agent did: the code, also what is not committed, and the facts. When a tool stops at its limit, you continue in another tool from the same point."
        ),
        caption: "One piece of work. Claude Code stopped at its usage limit. Antigravity continued it three minutes later. Sample data.".into(),
        promises: vec![
            (
                "It adds hooks to tools you already use".into(),
                "You see each file before it changes. One button removes the lines again.".into(),
            ),
            (
                "It never asks for a login".into(),
                format!("Your tools stay signed in as they are. {p} does not ask for, read or store those sign-ins."),
            ),
            (
                "Everything stays on this computer".into(),
                "No account. The only network use is the check for updates, and you can turn that off.".into(),
            ),
        ],
        button: "Look for tools on this computer".into(),
        button_note: "Looks for four programs on this computer. It reads no settings and changes nothing.".into(),
    }
}

/// Every view's props at one moment: the window draws the one its screen needs.
#[derive(Clone, Debug, PartialEq)]
pub enum ScreenProps {
    Welcome(WelcomeProps),
    Now(NowProps),
    History(HistoryProps),
    Tools(ToolsProps),
    Review(ReviewProps),
    FirstSteps(FirstStepsProps),
    Work(WorkProps),
    Files(crate::files::FilesProps),
}

impl AppModel {
    pub fn shell_props(&self) -> ShellProps {
        let section = match &self.screen {
            Screen::Section(s) => *s,
            Screen::Review(_) | Screen::FirstSteps { .. } => Section::Tools,
            Screen::Welcome | Screen::Work(_) => Section::Now,
        };
        ShellProps {
            product: crate::PRODUCT.into(),
            section,
            needs_you: self.needs_you(),
            banner: self.connection.banner(self.offset),
            footer: format!("{}. {}", self.connection.footer(), self.account.footer()),
            show_tabs: self.screen != Screen::Welcome,
        }
    }

    pub fn screen_props(&self, now: Millis) -> ScreenProps {
        match &self.screen {
            Screen::Welcome => ScreenProps::Welcome(welcome_props()),
            Screen::Section(Section::Now) => ScreenProps::Now(self.now_props(now)),
            Screen::Section(Section::History) => ScreenProps::History(self.history_props(now)),
            Screen::Section(Section::Tools) => ScreenProps::Tools(self.tools_props(now)),
            Screen::Section(Section::Files) => ScreenProps::Files(self.files_props(now)),
            Screen::Review(r) => ScreenProps::Review(self.review_props(r)),
            Screen::FirstSteps { tool } => ScreenProps::FirstSteps(self.first_steps_props(*tool)),
            Screen::Work(w) => ScreenProps::Work(self.work_props(&w.session, &w.cont, now)),
        }
    }

    fn boards_look(&self, now: Millis) -> LookProps {
        if self.boards.is_empty() {
            return look(&self.repositories, now, self);
        }
        // The oldest of the boards decides: one stale board dims the list.
        self.boards
            .values()
            .map(|b| look(b, now, self))
            .max_by_key(|l| (l.failed.is_some(), l.loading, l.stale_since.is_some()))
            .unwrap_or_default()
    }

    pub fn now_props(&self, now: Millis) -> NowProps {
        let rows = now_rows(self.rows(), self.order);
        let mut groups: Vec<GroupProps> = Vec::new();
        for r in &rows {
            let title = match self.order {
                Order::NeedsYouFirst => r.group.title().to_owned(),
                Order::ByProject => r.project.clone(),
            };
            match groups.last_mut() {
                Some(g) if g.title == title => g.rows.push(row_props(r, now, self)),
                _ => groups.push(GroupProps {
                    title,
                    rows: vec![row_props(r, now, self)],
                }),
            }
        }
        let connected = self
            .tool_views()
            .iter()
            .any(|t| t.connection.known() != Some(ConnectionWord::NotConnected));
        let look = self.boards_look(now);
        let empty = (rows.is_empty() && !look.loading).then(|| {
            if connected {
                EmptyProps {
                    title: "Nothing is running".into(),
                    text: "Your connected tools are quiet. Start a session in one of them; it shows here when its first turn ends.".into(),
                    button: None,
                }
            } else {
                EmptyProps {
                    title: "No tool is connected".into(),
                    text: "Connect a tool to see its sessions here.".into(),
                    button: Some("Look for tools".into()),
                }
            }
        });
        NowProps {
            groups,
            order: self.order,
            empty,
            look,
            read_only: !self.connection.may_write(),
            files_need: self
                .files_need()
                .map(|n| format!("Project files need you: {n}")),
        }
    }

    pub fn files_props(&self, now: Millis) -> crate::files::FilesProps {
        let look = look(&self.files.projects, now, self);
        self.files
            .props(now, self.offset, self.connection.may_write(), look)
    }

    pub fn history_props(&self, now: Millis) -> HistoryProps {
        let rows = history_rows(self.rows());
        let today = crate::clock::day(now, self.offset);
        let ended_today = rows
            .iter()
            .filter(|r| {
                crate::clock::day(r.ended_at.unwrap_or(r.last_event_at), self.offset) == today
            })
            .count();
        HistoryProps {
            sentence: match ended_today {
                0 => "Nothing ended today.".into(),
                1 => "Today: 1 piece of work ended.".into(),
                n => format!("Today: {n} pieces of work ended."),
            },
            empty: rows.is_empty().then(|| EmptyProps {
                title: "No ended work".into(),
                text: "Work that ends shows here for 14 days, like its save points.".into(),
                button: None,
            }),
            rows: rows.iter().map(|r| row_props(r, now, self)).collect(),
        }
    }

    pub fn tools_props(&self, now: Millis) -> ToolsProps {
        let mut rows: Vec<ToolRowProps> = self
            .tool_views()
            .iter()
            .map(|t| {
                let known = t.tool.known();
                let word = t.connection.known();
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
                }
            })
            .collect();
        // Four tools, shown the same way, alphabetical (brand rule).
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        let look = look(&self.tools, now, self);
        ToolsProps {
            empty: (!look.loading && rows.iter().all(|r| !r.found)).then(|| EmptyProps {
                title: "No tool found".into(),
                text: "None of the four tools is on this computer. Install Claude Code, Antigravity, Codex or Grok Build, then look again.".into(),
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
                "Notifications: when an agent stops or goes quiet".into(),
                "Saved work is kept 14 days".into(),
            ],
            account: self.account.props(),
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
        let name = tool.map_or("the tool", |t| t.label());
        let disconnect = change == Some(SetupChange::Disconnect);
        let p = r.preview();
        let mut scopes = vec![ScopeProps {
            label: "Every folder (your settings file in the home folder)".into(),
            folder: None,
            selected: folder.is_none(),
        }];
        if let Some(repos) = self.repositories.data() {
            // `""`: the core doesn't know this repository's folder.
            for l in repos.repositories.iter().filter(|l| !l.folder.is_empty()) {
                scopes.push(ScopeProps {
                    label: format!("Only {}", l.folder),
                    folder: Some(l.folder.clone()),
                    selected: folder.as_deref() == Some(l.folder.as_str()),
                });
            }
        }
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
                "Never blocks the tool: if rondun fails, the tool goes on.".into(),
            ],
            undo: format!(
                "To undo, press Disconnect beside {name} in Tools, or run `rondun disconnect`. Only our lines are removed."
            ),
        }
    }

    pub fn first_steps_props(&self, tool: Agent) -> FirstStepsProps {
        let s = self.first_steps(tool);
        let name = tool.label();
        FirstStepsProps {
            tool: name.into(),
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
                    // Codex runs a new hook only once it is trusted in `/hooks` (codex-cli
                    // 0.177.4 keeps that in its config.toml); a trusted folder isn't enough.
                    Agent::Codex => "Did you trust rondun's hooks? In Codex, type /hooks and trust them. They don't run until you do.".into(),
                    _ => format!("Is {name} running in a folder you trust? Hooks wait for that answer."),
                },
                "Was the session started after connecting? Open a new one if not.".into(),
                format!("Are hooks switched off in {name}'s settings?"),
                "Does `~/.rondun/bin/rondun --version` answer in a terminal?".into(),
            ],
        }
    }

    pub fn work_props(&self, session: &api::SessionId, cont: &Continue, now: Millis) -> WorkProps {
        let rows = self.rows();
        let row = rows.iter().find(|r| &r.session == session);
        let mut facts = Vec::new();
        if let Some(r) = row {
            facts.push(("Tool".into(), r.tool.clone()));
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
        let current = row.and_then(|r| r.session_view.agent.known());
        let take_over = row.and_then(|r| r.item_view.as_ref()).and_then(|i| {
            i.actions
                .iter()
                .find(|a| a.action.known() == Some(rules::actions::Action::TakeOver))
        });
        let (allowed, refused) = match take_over {
            Some(a) if a.allowed => (true, String::new()),
            Some(a) => (false, a.reason.clone().unwrap_or_default()),
            None => (false, "This work has no item to continue.".into()),
        };
        let picked = match cont {
            Continue::Picking { tool } => *tool,
            Continue::Offering { tool, .. }
            | Continue::Waiting { tool, .. }
            | Continue::Cancelling { tool, .. }
            | Continue::Continued { tool, .. }
            | Continue::Cancelled { tool }
            | Continue::Failed { tool, .. } => Some(*tool),
            Continue::Closed => None,
        };
        let tools = self
            .tool_views()
            .iter()
            .filter_map(|t| {
                let a = t.tool.known()?;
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
                    reason: if Some(a) == current {
                        "The tool of this work".into()
                    } else if !ready {
                        "Not connected".into()
                    } else {
                        String::new()
                    },
                })
            })
            .collect();
        let item = row.and_then(|r| r.item.clone());
        let plan = self.files.plan_of(session).map(|(full, path)| (path, full));
        let mut gets: Vec<String> = GETS.iter().map(|s| (*s).to_owned()).collect();
        if plan.is_some() {
            gets.push("The plan".into());
        }
        let tool_name = picked.map_or("the tool", |t| t.label());
        let (phase, message) = match cont {
            Continue::Closed => (ContinuePhase::Closed, String::new()),
            Continue::Picking { .. } => (ContinuePhase::Picking, String::new()),
            Continue::Offering { .. } => (
                ContinuePhase::Offering,
                "Asking rondun to hand this work over…".into(),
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
            ),
            Continue::Cancelling { .. } => (ContinuePhase::Cancelling, "Cancelling…".into()),
            Continue::Continued { at, .. } => (
                ContinuePhase::Continued,
                format!(
                    "{tool_name} continued this at {}.",
                    hh_mm((*at).into(), self.offset)
                ),
            ),
            Continue::Cancelled { .. } => (
                ContinuePhase::Cancelled,
                "The handover was cancelled. Nothing moved.".into(),
            ),
            Continue::Failed { failure, .. } => (
                ContinuePhase::Failed,
                format!("{} Nothing moved.", failure.message),
            ),
        };
        WorkProps {
            row: row.map(|r| row_props(r, now, self)),
            facts,
            cont: ContinueProps {
                phase,
                tools,
                gets,
                not_gets: DOES_NOT_GET.iter().map(|s| (*s).to_owned()).collect(),
                command: match (item, picked) {
                    (Some(i), Some(t)) => continue_command(&i, t),
                    _ => String::new(),
                },
                terminal_button: format!("Open {tool_name} in Terminal"),
                message,
                allowed,
                refused,
            },
            read_only: !self.connection.may_write(),
            plan,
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
    }
}
