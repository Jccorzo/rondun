//! Files (07-project-files.md, section 10.2): where this machine's project files are, whether
//! they are safe, and what needs the person.
//!
//! Every word comes from the core's answers and `rules`' labels. The state of each button a
//! person presses (a folder decision, the follow switch, sharing, restoring a version) is one
//! [`Act`], moved only by [`Act::step`]:
//!
//! - it stays busy until the core answered **and** a fresh read made after that answer is on
//!   screen, so the screen never shows what the core didn't say;
//! - a refusal or a 409 is said beside that one button; the data shown stays the core's, so
//!   nothing else is rolled back;
//! - an answer to a request that isn't the newest one for that button is dropped.

use std::collections::{BTreeMap, BTreeSet};

use api::project::{
    CopyAnswerView, LocalFileContent, LocalFileVersions, LocalFileView, LocalProjectFiles,
    LocalProjectView, LocalProjects, TeamRef,
};
use api::views::ActionView;
use api::{OpenWord, ProjectFileId, ProjectId, SessionId, TeamId};
use hot_ui::HotValue;
use rules::ClosedList;
use rules::Millis;
use rules::actions::Action as Do;
use rules::project::{FolderChoice, FolderState, Follow, ProjectLink, Sending, waits_for_a_yes};
use rules::project_file::{CopyAnswer, FileWord, HeldBack, Visibility, copy_moved_line};
use rules::repository::Home;

use crate::app::WorkspaceFilter;
use crate::clock::{Offset, when};
use crate::load::{Failure, Load};
use crate::now::ProjectNames;
use crate::props::{EmptyProps, LookProps};
use crate::style::Tone;

/// How a pressed button ended, once the core's fresh state is on screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The core did it. Nothing more is said: the screen shows the core's new state.
    Done,
    /// The core refused it; nothing changed.
    Refused(Failure),
    /// 409: what the person saw had moved on. The screen shows it as it is now.
    Moved(Failure),
    /// No answer came: the core went away first. It may have done it.
    Unknown(Failure),
}

impl Outcome {
    fn of(result: Result<(), Failure>) -> Outcome {
        match result {
            Ok(()) => Outcome::Done,
            // Status 0: the request was sent, and the connection ended before an answer.
            Err(f) if f.status == 0 => Outcome::Unknown(f),
            Err(f) if f.status == 409 => Outcome::Moved(f),
            Err(f) => Outcome::Refused(f),
        }
    }

    /// The sentence beside the button, if any.
    pub fn sentence(&self) -> Option<String> {
        match self {
            Outcome::Done => None,
            Outcome::Refused(f) => Some(format!("{} Nothing was changed.", f.message)),
            Outcome::Unknown(f) => Some(format!(
                "{} It may have happened; this shows what rondun says once it answers again.",
                f.message
            )),
            Outcome::Moved(_) => Some(
                "This changed on this computer while you looked. It is shown as it is now; nothing was done."
                    .into(),
            ),
        }
    }
}

/// One button's state. `A` is what was asked (a folder decision, a follow switch, a version).
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Act<A> {
    #[default]
    Idle,
    /// Sent to the core; busy.
    Sent { ask: A, generation: u64 },
    /// The core answered; still busy until the read made after it (`read`) is on screen.
    Showing { ask: A, read: u64, outcome: Outcome },
    /// Ended with something to say; the data on screen is the core's.
    Said { ask: A, outcome: Outcome },
}

/// A move of an [`Act`].
#[derive(Clone, Debug, PartialEq)]
pub enum ActMove<A> {
    /// The person pressed the button; the request has this generation.
    Send { ask: A, generation: u64 },
    /// The core answered request `generation`; the screen's data was asked for again as `read`.
    Answered {
        generation: u64,
        result: Result<(), Failure>,
        read: u64,
    },
    /// The screen's data is settled up to the read `generation` (shown, or failed).
    Read { generation: u64 },
}

impl<A: Clone> Act<A> {
    /// The one place an [`Act`] moves.
    pub fn step(self, mv: ActMove<A>) -> Act<A> {
        match (self, mv) {
            // A busy button takes no second press.
            (busy @ (Act::Sent { .. } | Act::Showing { .. }), ActMove::Send { .. }) => busy,
            (Act::Idle | Act::Said { .. }, ActMove::Send { ask, generation }) => {
                Act::Sent { ask, generation }
            }
            (
                Act::Sent { ask, generation },
                ActMove::Answered {
                    generation: g,
                    result,
                    read,
                },
            ) if g == generation => Act::Showing {
                ask,
                read,
                outcome: Outcome::of(result),
            },
            (Act::Showing { ask, read, outcome }, ActMove::Read { generation })
                if generation >= read =>
            {
                match outcome {
                    Outcome::Done => Act::Idle,
                    outcome => Act::Said { ask, outcome },
                }
            }
            // Anything else is an answer or a read this button doesn't wait for.
            (act, _) => act,
        }
    }

    /// Whether the button is busy.
    pub fn busy(&self) -> bool {
        matches!(self, Act::Sent { .. } | Act::Showing { .. })
    }

    /// What is asked while busy.
    pub fn asked(&self) -> Option<&A> {
        match self {
            Act::Sent { ask, .. } | Act::Showing { ask, .. } => Some(ask),
            _ => None,
        }
    }

    /// The sentence beside the button.
    pub fn sentence(&self) -> Option<String> {
        match self {
            Act::Said { outcome, .. } => outcome.sentence(),
            _ => None,
        }
    }

    /// The request this act waits for, if any.
    pub fn generation(&self) -> Option<u64> {
        match self {
            Act::Sent { generation, .. } => Some(*generation),
            _ => None,
        }
    }
}

/// Which button of a project a person pressed. Each has its own [`Act`], so one failing never
/// undoes another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Button {
    Folder,
    Follow,
    Share,
    /// An answer to the two versions of a file: one at a time in a project.
    Resolve,
}

/// What a project's button asked the core for.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectAsk {
    Folder(FolderChoice),
    Follow(Follow),
    Share(TeamId),
    /// The copy, its original's path, and the answer.
    Resolve {
        copy: ProjectFileId,
        path: String,
        answer: CopyAnswer,
    },
}

/// Active tab inside the right-hand File Inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue)]
pub enum InspectorTab {
    #[default]
    Content,
    Versions,
}

/// How Markdown files are displayed in the file viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue)]
pub enum ContentFormat {
    /// Styled Markdown preview (default for `.md` files).
    #[default]
    Rendered,
    /// Plain monospace text with line numbers.
    Raw,
}

/// Whether a project file path is Markdown (`.md`, `.markdown`, `.mdx`, case-insensitive).
pub fn is_markdown_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".mdx")
}

/// A selected file's content preview, local history, and restore button.
#[derive(Clone, Debug, PartialEq)]
pub struct FileHistory {
    pub project: ProjectId,
    pub file: ProjectFileId,
    pub versions: Load<LocalFileVersions>,
    pub content: Load<LocalFileContent>,
    pub tab: InspectorTab,
    pub format: ContentFormat,
    /// When true, the file is shown in the full-screen reader overlay.
    pub full_screen: bool,
    /// The version number asked back.
    pub restore: Act<i64>,
}

/// Sorting in the project browser. Each tab remembers its own order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, HotValue)]
pub enum FileOrder {
    #[default]
    Name,
    NameDesc,
    Recent,
    Oldest,
}

#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ProjectBrowser {
    pub documents: FileOrder,
    /// `None`: not chosen, or "Order" is. Then by order where one is written, else the newest
    /// first.
    pub plans: Option<FileOrder>,
    pub reveal_plans: bool,
    pub completed: bool,
}

impl Default for ProjectBrowser {
    fn default() -> Self {
        Self {
            documents: FileOrder::Name,
            plans: None,
            reveal_plans: false,
            completed: false,
        }
    }
}

/// Active sub-tab inside a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue)]
pub enum ProjectTab {
    #[default]
    Docs,
    Plans,
    Sessions,
    Repositories,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub enum RepoPicker {
    Local,
    Github,
}

/// How an opened project's file list is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue)]
pub enum FilesViewMode {
    #[default]
    Tree,
    /// The deleted files the team server keeps (a team project).
    Deleted,
}

/// Only the open project's team links. A checkout can have a different local id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GithubLink {
    pub address: String,
    pub write: Option<u64>,
    pub read: Option<u64>,
    pub current: Option<api::project::ProjectRef>,
    pub remote: Option<api::project::ProjectView>,
    pub error: Option<String>,
}

pub fn github_target(address: &str) -> Option<String> {
    let input = address.trim().strip_suffix('/').unwrap_or(address.trim());
    let path = [
        "https://github.com/",
        "github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|prefix| {
        input
            .get(..prefix.len())?
            .eq_ignore_ascii_case(prefix)
            .then(|| &input[prefix.len()..])
    })
    .unwrap_or(input);
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    if owner.is_empty()
        || owner.len() > 39
        || owner.starts_with('-')
        || owner.ends_with('-')
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || matches!(name, "" | "." | "..")
        || name.len() > 100
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some(format!("github:{owner}:{name}"))
}

/// Everything Files shows, as the core sent it, and the state of its buttons.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Files {
    pub github: GithubLink,
    pub projects: Load<LocalProjects>,
    /// The file lists read: of the opened project, and of projects whose counts say a file needs
    /// the person (to name it).
    pub lists: BTreeMap<ProjectId, Load<LocalProjectFiles>>,
    pub open: Option<ProjectId>,
    /// Active Option C sub-tab inside the opened project.
    pub tab: ProjectTab,
    pub browser: ProjectBrowser,
    pub repo_picker: Option<RepoPicker>,
    pub repo_query: String,
    pub project_options: bool,

    pub history: Option<FileHistory>,
    /// The plan whose row on the Plans screen led here, while "← Plans" leads back to it.
    pub from_plans: Option<api::ProjectFileId>,
    pub acts: BTreeMap<(ProjectId, Button), Act<ProjectAsk>>,
    /// The core said a project changed after the projects read now out was sent: its answer
    /// may be from before, so one more read follows it. Cleared by every read sent.
    pub changed_since_read: bool,
    /// Show the folder tree or the team’s deleted files.
    pub view_mode: FilesViewMode,
    /// Collapsed folder paths (`"notes"`, `"notes/archive"`) inside the opened project.
    pub collapsed_dirs: BTreeSet<String>,
    /// File path search query inside the opened project.
    pub search: String,
    /// Freeing the opened project's space: ticked files, deleted files, old versions.
    pub space: crate::free_space::Space,
    /// Big files: Get, Free and Cancel, the machine's transfers and its setting.
    pub media: crate::media::Media,
}

/// The kinds of things Files puts on top, in the order they show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NeedKind {
    FolderMissing,
    ManyMissing,
    Conflict,
    Stopped,
    Refused,
    HeldBack,
    ShareOffer,
}

impl NeedKind {
    /// Whether the person must decide something: these also show on Now and in the menu.
    pub fn decides(self) -> bool {
        matches!(
            self,
            NeedKind::FolderMissing | NeedKind::ManyMissing | NeedKind::Conflict
        )
    }

    fn tone(self) -> Tone {
        match self {
            NeedKind::FolderMissing
            | NeedKind::ManyMissing
            | NeedKind::Stopped
            | NeedKind::Refused => Tone::Stop,
            NeedKind::Conflict | NeedKind::HeldBack => Tone::Warn,
            NeedKind::ShareOffer => Tone::Off,
        }
    }
}

/// One thing that needs the person.
#[derive(Clone, Debug, PartialEq)]
pub struct Need {
    pub kind: NeedKind,
    pub project: ProjectId,
    pub project_name: String,
    pub text: String,
    /// Up to 20 file names.
    pub names: Vec<String>,
    /// A file to show in the system's file manager.
    pub reveal: Option<String>,
    /// The team the core offers to share the project with: [Share with <team>].
    pub share: Option<TeamRef>,
    /// The file it is about, as a path in the project: the original of two versions.
    pub path: Option<String>,
    /// For two versions: the copy the answers act on, as the core sent it.
    pub copy: Option<CopyNeed>,
}

/// The conflict copy of two versions, and the answers the core offers for it.
#[derive(Clone, Debug, PartialEq)]
pub struct CopyNeed {
    pub id: ProjectFileId,
    /// This machine made the copy: the answers say "mine" and "theirs".
    pub made_here: bool,
    pub answers: Vec<CopyAnswerView>,
}

/// Why the team refused the project's last share, in one line, while it is on this machine
/// again: said where the share is offered.
pub fn share_refused_line(v: &LocalProjectView) -> Option<String> {
    v.share_refused
        .as_ref()
        .map(|e| rules::repository::refused_line(&e.message))
}

/// The tone of a file's word. Green only for what is true right now: the file is up to date.
pub fn word_tone(word: &OpenWord<FileWord>) -> Tone {
    match word.known() {
        Some(FileWord::Synced) => Tone::Ok,
        Some(FileWord::Pending | FileWord::Incoming) => Tone::Wait,
        Some(FileWord::HeldBack | FileWord::Conflict) => Tone::Warn,
        Some(FileWord::Refused) => Tone::Stop,
        Some(FileWord::OnlyHere) | None => Tone::Off,
    }
}

/// A word as `rules` says it, or as the core sent it when this version doesn't know it.
fn label<T: ClosedList>(w: &OpenWord<T>) -> String {
    w.known()
        .map_or_else(|| w.as_str().to_owned(), |k| k.label().to_owned())
}

/// "1 file", "3 files".
fn files_count(n: i64) -> String {
    if n == 1 {
        "1 file".into()
    } else {
        format!("{n} files")
    }
}

/// A path inside a project's folder, as the system writes it.
pub fn full_path(folder: &str, path: &str) -> String {
    let sep = if folder.contains('\\') { '\\' } else { '/' };
    let rel: String = path
        .chars()
        .map(|c| if c == '/' { sep } else { c })
        .collect();
    format!("{}{sep}{rel}", folder.trim_end_matches(['/', '\\']))
}

/// A first letter in lower case, to put a label from `rules` inside a sentence.
fn in_sentence(label: &str) -> String {
    let mut c = label.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_lowercase().chain(c).collect())
}

/// The one sentence of a project, from the core's counts and `rules`' words, and its tone.
pub fn project_sentence(v: &LocalProjectView) -> (String, Tone) {
    if let Some(state) = v.folder_state.known()
        && state != FolderState::Ok
    {
        return (state.label().to_owned(), Tone::Stop);
    }
    if v.is_looked_up() {
        return (ProjectLink::LookedUp.label().to_owned(), Tone::Off);
    }
    if v.home.known() == Some(Home::Machine) {
        return (FileWord::OnlyHere.label().to_owned(), Tone::Off);
    }
    let c = &v.counts;
    let parts: Vec<(FileWord, i64)> = [
        (FileWord::Conflict, c.conflicts),
        (FileWord::Refused, c.refused),
        (FileWord::HeldBack, c.held_back),
        (FileWord::Pending, c.pending),
        (FileWord::Incoming, c.incoming),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .collect();
    let Some((first, _)) = parts.first() else {
        if v.sending.as_ref().and_then(|s| s.known()) == Some(Sending::AsksFirst) {
            return (Sending::AsksFirst.label().to_owned(), Tone::Wait);
        }
        return (FileWord::Synced.label().to_owned(), Tone::Ok);
    };
    let tone = word_tone(&(*first).into());
    let text = parts
        .iter()
        .map(|(w, n)| format!("{}: {}", w.label(), files_count(*n)))
        .collect::<Vec<_>>()
        .join("; ");
    (text, tone)
}

/// What becomes of the files of `repository`, for one that is on this machine only while its
/// project `v` is a team's.
pub(crate) fn left_files(v: &LocalProjectView, repository: &api::RepositoryId) -> Option<String> {
    v.repositories
        .iter()
        .any(|r| r.id == *repository && r.home.known() == Some(Home::Machine))
        .then(|| v.files_of_a_left_one())
        .flatten()
}

/// Whether the core allows `action` on this project now.
fn allows(actions: &[ActionView], action: Do) -> Option<&ActionView> {
    actions
        .iter()
        .find(|a| a.action.known() == Some(action) && a.allowed)
}

/// The folder choices the core allows, with their words and labels.
pub fn folder_choices(v: &LocalProjectView) -> Vec<(FolderChoice, String)> {
    [
        (Do::PutBack, FolderChoice::PutBack),
        (Do::ConfirmDeletes, FolderChoice::DeleteThem),
    ]
    .into_iter()
    .filter(|(a, _)| allows(&v.actions, *a).is_some())
    .map(|(a, c)| (c, a.label().to_owned()))
    .collect()
}

impl Files {
    pub(crate) fn close_repo_picker(&mut self) {
        self.repo_picker = None;
        self.repo_query.clear();
    }

    pub(crate) fn select_project(&mut self, project: Option<ProjectId>) {
        if self.open != project {
            self.github = GithubLink::default();
            self.close_repo_picker();
            self.project_options = false;
            self.from_plans = None;
            self.open = project;
        }
    }

    /// The projects of this computer, as the core sent them.
    pub fn views(&self) -> &[LocalProjectView] {
        self.projects.data().map_or(&[], |p| p.projects.as_slice())
    }

    pub(crate) fn views_in<'a>(
        &'a self,
        filter: &'a WorkspaceFilter,
    ) -> impl Iterator<Item = &'a LocalProjectView> {
        self.views().iter().filter(move |v| match filter {
            WorkspaceFilter::All => true,
            WorkspaceFilter::Team(t) => v.team.as_ref() == Some(t),
            WorkspaceFilter::LocalOnly => v.home.known() == Some(Home::Machine),
        })
    }

    pub fn project(&self, id: &ProjectId) -> Option<&LocalProjectView> {
        self.views().iter().find(|v| &v.project.id == id)
    }

    /// The project of each repository, by name.
    pub fn names(&self) -> ProjectNames {
        self.by_repository()
            .into_iter()
            .map(|(r, v)| (r.clone(), v.project.name.clone()))
            .collect()
    }

    /// The project of each repository that is in one.
    pub(crate) fn by_repository(&self) -> BTreeMap<&api::RepositoryId, &LocalProjectView> {
        self.views()
            .iter()
            .flat_map(|v| v.repositories.iter().map(move |r| (&r.id, v)))
            .collect()
    }

    /// The files of a project, as last read.
    pub fn files(&self, id: &ProjectId) -> &[LocalFileView] {
        self.lists
            .get(id)
            .and_then(Load::data)
            .map_or(&[], |l| l.files.as_slice())
    }

    /// The projects whose file list the screen needs now.
    pub fn wanted_lists(&self) -> Vec<ProjectId> {
        self.views()
            .iter()
            .filter(|v| {
                Some(&v.project.id) == self.open.as_ref()
                    || v.counts.conflicts + v.counts.refused + v.counts.held_back > 0
            })
            .map(|v| v.project.id.clone())
            .collect()
    }

    /// The saved plan of a session: its project's folder path to the file, and the file's path
    /// in the project.
    pub fn plan_of(&self, session: &SessionId) -> Option<(String, String)> {
        self.views().iter().find_map(|v| {
            self.files(&v.project.id)
                .iter()
                .find(|f| f.plan_of.as_ref() == Some(session))
                .map(|f| (full_path(&v.folder, &f.path), f.path.clone()))
        })
    }

    /// Everything that needs the person, decisions first.
    pub fn needs(&self) -> Vec<Need> {
        self.needs_in(&WorkspaceFilter::All)
    }

    pub(crate) fn needs_in(&self, filter: &WorkspaceFilter) -> Vec<Need> {
        let mut out = Vec::new();
        for v in self.views_in(filter) {
            let name = &v.project.name;
            let need = |kind, text: String| Need {
                kind,
                project: v.project.id.clone(),
                project_name: name.clone(),
                text,
                names: Vec::new(),
                reveal: None,
                share: None,
                path: None,
                copy: None,
            };
            match v.folder_state.known() {
                Some(FolderState::Missing) => out.push(need(
                    NeedKind::FolderMissing,
                    format!("The folder of project {name} isn't where it was."),
                )),
                Some(FolderState::ManyMissing) => {
                    let (count, names) = v
                        .missing
                        .as_ref()
                        .map_or((0, Vec::new()), |m| (m.count, m.paths.clone()));
                    let mut n = need(
                        NeedKind::ManyMissing,
                        format!(
                            "{count} of {} files of project {name} are gone from the folder.",
                            v.counts.files.max(count)
                        ),
                    );
                    n.names = names.into_iter().take(20).collect();
                    out.push(n);
                }
                _ => {}
            }
            if let Some(stop) = &v.stopped {
                out.push(need(
                    NeedKind::Stopped,
                    format!(
                        "The team server stopped taking the files of project {name}: {}",
                        stop.message
                    ),
                ));
            }
            let mut conflicts: Vec<String> = Vec::new();
            for f in self.files(&v.project.id) {
                match f.word.known() {
                    Some(FileWord::Conflict) => {
                        conflicts.push(f.conflict_of.clone().unwrap_or_else(|| f.path.clone()))
                    }
                    Some(FileWord::Refused) => out.push(need(
                        NeedKind::Refused,
                        format!(
                            "The team server refused {}: {}",
                            f.path,
                            f.refused.as_ref().map_or("", |r| r.message.as_str())
                        ),
                    )),
                    // A shortcut's file is read only by design: nothing to decide. The files that
                    // wait for the person's yes are one offer for all of them, below.
                    Some(FileWord::HeldBack)
                        if matches!(
                            f.held.as_ref().and_then(OpenWord::known),
                            Some(HeldBack::ReadOnly | HeldBack::NotShared)
                        ) => {}
                    Some(FileWord::HeldBack) => out.push(need(
                        NeedKind::HeldBack,
                        format!(
                            "{} wasn't sent: {}.",
                            f.path,
                            match (f.held.as_ref().and_then(OpenWord::known), &f.secret) {
                                (Some(HeldBack::Secret), Some(kind)) => format!("it holds {kind}"),
                                _ => f.held.as_ref().map_or_else(
                                    || "it stays here".into(),
                                    |h| in_sentence(&label(h)),
                                ),
                            }
                        ),
                    )),
                    _ => {}
                }
                if let Some(original) = &f.conflict_of {
                    conflicts.push(original.clone());
                }
            }
            conflicts.sort();
            conflicts.dedup();
            for path in conflicts {
                let mut n = need(
                    NeedKind::Conflict,
                    format!("{path}: two versions were kept."),
                );
                n.reveal = Some(full_path(&v.folder, &path));
                // One card per file: with more than one copy, the answers act on the first.
                n.copy = self.files(&v.project.id).iter().find_map(|f| {
                    let c = f.copy.as_ref()?;
                    (f.conflict_of.as_deref() == Some(path.as_str())).then(|| CopyNeed {
                        id: f.id.clone(),
                        made_here: c.made_here,
                        answers: c.answers.clone(),
                    })
                });
                n.path = Some(path);
                out.push(n);
            }
            // The core says when there is an offer, and to which team.
            if let Some(team) = &v.share_to {
                let text = match (
                    v.repositories
                        .iter()
                        .find(|r| r.home.known() == Some(Home::Team)),
                    &v.repository_now_in,
                ) {
                    _ if v.home.known() == Some(Home::Team) => {
                        let sending = v.sending.as_ref().and_then(|s| s.known());
                        waits_for_a_yes(name, &team.name, sending.unwrap_or(Sending::ByItself))
                    }
                    (_, Some(now_in)) => format!(
                        "The files in {} are only on this computer. Their repository is in project {} of team {} now. Sharing moves them there.",
                        v.folder, now_in.name, team.name
                    ),
                    (Some(r), None) => format!(
                        "The files of project {name} are only on this computer, and its repository {} is in team {} now.",
                        r.name, team.name
                    ),
                    (None, None) => format!(
                        "The files of project {name} are only on this computer. Team {} could have them too.",
                        team.name
                    ),
                };
                let mut n = need(NeedKind::ShareOffer, text);
                n.share = Some(team.clone());
                out.push(n);
            }
        }
        out.sort_by(|a, b| {
            (a.kind, &a.project_name, &a.text).cmp(&(b.kind, &b.project_name, &b.text))
        });
        out
    }

    /// The follow switch as shown: what the core says, or what was asked while it is busy.
    pub fn follow_shown(&self, v: &LocalProjectView) -> Option<Follow> {
        match self
            .acts
            .get(&(v.project.id.clone(), Button::Follow))
            .and_then(Act::asked)
        {
            Some(ProjectAsk::Follow(to)) => Some(*to),
            _ => v.follow.known(),
        }
    }

    /// The project's Share button waits for the core.
    pub fn share_busy(&self, id: &ProjectId) -> bool {
        self.act(id, Button::Share).is_some_and(Act::busy)
    }

    /// What the last press of the project's Share ended with, when it didn't happen.
    pub fn share_said(&self, id: &ProjectId) -> Option<String> {
        self.act(id, Button::Share).and_then(Act::sentence)
    }

    /// The answer to the two versions of `copy`, while it waits for the core and for the
    /// fresh list of files after it.
    pub fn resolve_busy(&self, project: &ProjectId, copy: &ProjectFileId) -> bool {
        self.act(project, Button::Resolve)
            .and_then(Act::asked)
            .is_some_and(|a| matches!(a, ProjectAsk::Resolve { copy: c, .. } if c == copy))
    }

    /// What the last answer to the two versions of `copy` ended with, when it didn't happen:
    /// a 409 says the file or the copy changed meanwhile.
    pub fn resolve_said(&self, project: &ProjectId, copy: &ProjectFileId) -> Option<String> {
        match self.act(project, Button::Resolve)? {
            Act::Said {
                ask: ProjectAsk::Resolve { copy: c, path, .. },
                outcome,
            } if c == copy => match outcome {
                Outcome::Moved(_) => Some(copy_moved_line(path)),
                o => o.sentence(),
            },
            _ => None,
        }
    }

    fn act(&self, id: &ProjectId, b: Button) -> Option<&Act<ProjectAsk>> {
        self.acts.get(&(id.clone(), b))
    }

    /// One project's row.
    pub fn project_row(
        &self,
        v: &LocalProjectView,
        enabled: bool,
        active_writing: u32,
        active_reading: u32,
        active_sessions: u32,
        web_origin: Option<&str>,
    ) -> ProjectRowProps {
        let (sentence, tone) = project_sentence(v);
        let follow = self.follow_shown(v);
        let act = self.act(&v.project.id, Button::Follow);
        let is_local_only = v.home.known() == Some(Home::Machine);
        let mut shortcuts: Vec<String> =
            v.shortcuts.iter().map(|s| s.source.name.clone()).collect();
        shortcuts.sort();
        shortcuts.dedup();
        let team_str = v.team.as_ref().map(|t| t.as_str().to_owned());
        let mut repo_details: Vec<ProjectRepoProps> = if !v.repository_details.is_empty() {
            v.repository_details
                .iter()
                .map(|r| {
                    let is_team = r.home.known() != Some(Home::Machine);
                    let has_local = !r.checkouts.is_empty();
                    let has_cloud = !r.cloud_agents.is_empty() || (is_team && !has_local);
                    let mode_tag = if !r.is_git {
                        "local folder".to_owned()
                    } else if has_local && has_cloud {
                        "local + cloud".to_owned()
                    } else if has_local && is_team {
                        "local · team".to_owned()
                    } else if !has_local && is_team {
                        "cloud".to_owned()
                    } else {
                        "local".to_owned()
                    };
                    // The web knows the repository by the team's id, which can differ from
                    // this machine's.
                    let web_id = r.team_repository.as_ref().unwrap_or(&r.id);
                    let cloud_keys_url = match (web_origin, &team_str, is_team) {
                        (Some(base), Some(tid), true) => {
                            Some(format!("{base}/t/{tid}/r/{}/settings", web_id.as_str()))
                        }
                        _ => None,
                    };
                    ProjectRepoProps {
                        id: r.id.as_str().to_owned(),
                        name: r.name.clone(),
                        is_git: r.is_git,
                        home_label: if is_team {
                            "Team".into()
                        } else {
                            "Local".into()
                        },
                        mode_tag,
                        remote: r.remote.clone(),
                        checkouts: r.checkouts.clone(),
                        cloud_agents: r.cloud_agents.clone(),
                        has_local_checkout: has_local,
                        team_id: is_team.then(|| team_str.clone()).flatten(),
                        can_unlink: is_local_only,
                        cloud_keys_url,
                        refused: r
                            .refused
                            .as_ref()
                            .map(|e| rules::repository::refused_line(&e.message)),
                        moving: None,
                        cloud_ended: None,
                        files: left_files(v, &r.id),
                    }
                })
                .collect()
        } else {
            v.repositories
                .iter()
                .map(|r| {
                    let is_team = r.home.known() != Some(Home::Machine);
                    let cloud_keys_url = match (web_origin, &team_str, is_team) {
                        (Some(base), Some(tid), true) => {
                            Some(format!("{base}/t/{tid}/r/{}/settings", r.id.as_str()))
                        }
                        _ => None,
                    };
                    ProjectRepoProps {
                        id: r.id.as_str().to_owned(),
                        name: r.name.clone(),
                        is_git: true,
                        home_label: if is_team {
                            "Team".into()
                        } else {
                            "Local".into()
                        },
                        mode_tag: if is_team {
                            "team".into()
                        } else {
                            "local".into()
                        },
                        remote: None,
                        checkouts: Vec::new(),
                        cloud_agents: Vec::new(),
                        has_local_checkout: false,
                        team_id: is_team.then(|| team_str.clone()).flatten(),
                        can_unlink: is_local_only,
                        cloud_keys_url,
                        refused: None,
                        moving: None,
                        cloud_ended: None,
                        files: left_files(v, &r.id),
                    }
                })
                .collect()
        };
        if let Some(remote) = &self.github.remote
            && remote.id == v.project.id
            && v.team.as_ref() == Some(&remote.team)
        {
            for repo in &remote.repositories {
                if v.repositories.iter().any(|r| r.id == repo.id)
                    || v.repository_details
                        .iter()
                        .any(|r| r.team_repository.as_ref() == Some(&repo.id))
                {
                    continue;
                }
                repo_details.push(ProjectRepoProps {
                    id: repo.id.as_str().to_owned(),
                    name: repo.name.clone(),
                    is_git: true,
                    home_label: "Team".into(),
                    mode_tag: "cloud".into(),
                    remote: None,
                    checkouts: vec![],
                    cloud_agents: vec![],
                    has_local_checkout: false,
                    team_id: team_str.clone(),
                    can_unlink: false,
                    cloud_keys_url: web_origin.map(|base| {
                        format!(
                            "{base}/t/{}/r/{}/settings",
                            remote.team.as_str(),
                            repo.id.as_str()
                        )
                    }),
                    refused: None,
                    moving: None,
                    cloud_ended: None,
                    files: None,
                });
            }
        }
        let repo_count = repo_details.len();
        ProjectRowProps {
            id: v.project.id.as_str().to_owned(),
            name: v.project.name.clone(),
            folder: v.folder.clone(),
            sentence,
            tone,
            has_follow: allows(&v.actions, Do::FollowProject).is_some()
                || allows(&v.actions, Do::UnfollowProject).is_some(),
            follow: follow == Some(Follow::On),
            follow_label: follow.map_or_else(|| label(&v.follow), |f| f.label().to_owned()),
            follow_busy: act.is_some_and(Act::busy),
            follow_said: act.and_then(Act::sentence),
            enabled: enabled
                && allows(
                    &v.actions,
                    if follow == Some(Follow::On) {
                        Do::UnfollowProject
                    } else {
                        Do::FollowProject
                    },
                )
                .is_some(),
            needs_you: self.needs().iter().any(|n| n.project == v.project.id),
            team_id: v.team.as_ref().map(|t| t.as_str().to_owned()),
            team_name: v.team_name.clone(),
            is_local_only,
            repositories: repo_details.iter().map(|r| r.name.clone()).collect(),
            repo_details,
            repo_count,
            shortcuts,
            file_count: v.counts.files,
            not_here: (v.counts.not_here > 0).then(|| {
                format!(
                    "{} {}",
                    v.counts.not_here,
                    in_sentence(rules::project_presence::Presence::NotHere.label())
                )
            }),
            active_writing,
            active_reading,
            active_sessions,
        }
    }

    fn file_row(
        &self,
        f: &LocalFileView,
        now: Millis,
        offset: Offset,
        enabled: bool,
    ) -> FileRowProps {
        let reason = match f.word.known() {
            Some(FileWord::HeldBack) => f.held.as_ref().map(label),
            Some(FileWord::Refused) => f.refused.as_ref().map(|r| r.message.clone()),
            _ => f
                .conflict_of
                .as_ref()
                .map(|o| format!("A conflict copy of {o}")),
        };
        let needs_attention =
            !matches!(f.word.known(), Some(FileWord::Synced | FileWord::OnlyHere));
        FileRowProps {
            id: f.id.as_str().to_owned(),
            path: f.path.clone(),
            word: label(&f.word),
            reason,
            tone: word_tone(&f.word),
            visibility: if f.visibility.known() == Some(Visibility::Personal) {
                Visibility::Personal.label().to_owned()
            } else {
                String::new()
            },
            changed_at: f.changed_at.0,
            when: when(f.changed_at.into(), now, offset),
            size: f.size.map_or_else(String::new, size),
            open: self.history.as_ref().is_some_and(|h| h.file == f.id),
            plan_of: f.plan_of.as_ref().map(|s| s.as_str().to_owned()),
            needs_attention,
            selectable: crate::free_space::deletable(f),
            selected: self.space.selected.contains(&f.id),
            stored: self.media.stored_props(f, enabled),
        }
    }

    /// The opened project, if one is open.
    #[allow(clippy::too_many_arguments)]
    pub fn open_props(
        &self,
        now: Millis,
        offset: Offset,
        enabled: bool,
        look: LookProps,
        activity: &BTreeMap<ProjectId, (u32, u32, u32)>,
        sessions: Vec<crate::props::RowProps>,
        web_origin: Option<&str>,
        available_teams: Vec<(String, String)>,
        repo_manage_error: Option<String>,
        start_providers: Vec<(String, String)>,
        linkable_repos: Vec<LinkableRepoProps>,
        file_move_error: Option<String>,
        confirm_delete: bool,
        delete_busy: bool,
        delete_error: Option<String>,
        plans: crate::plans::ProjectPlansProps,
    ) -> Option<OpenProjectProps> {
        let id = self.open.as_ref()?;
        let v = self.project(id)?;
        let files = self.files(id);
        let q = self.search.trim().to_lowercase();
        let matches_search =
            |f: &&LocalFileView| q.is_empty() || f.path.to_lowercase().contains(&q);
        let hidden: BTreeSet<_> = plans
            .files
            .iter()
            .filter(|_| !self.browser.reveal_plans)
            .map(String::as_str)
            .collect();
        let mut protected = BTreeSet::new();
        for f in files.iter().filter(|f| hidden.contains(f.id.as_str())) {
            protected.extend(f.path.match_indices('/').map(|(i, _)| &f.path[..i]));
        }
        let all_rows: Vec<FileRowProps> = files
            .iter()
            .filter(|f| matches_search(f) && !hidden.contains(f.id.as_str()))
            .map(|f| self.file_row(f, now, offset, enabled))
            .collect();
        let mut tree = ordered_tree(
            &all_rows,
            &self.collapsed_dirs,
            !q.is_empty(),
            self.browser.documents,
        );
        for row in &mut tree {
            if row.is_folder && protected.contains(row.full_path.as_str()) {
                row.deletable = false;
            }
        }

        let selected_file = self
            .history
            .as_ref()
            .filter(|h| &h.project == id)
            .and_then(|h| files.iter().find(|f| f.id == h.file))
            .map(|f| self.file_row(f, now, offset, enabled));

        let history = self.history.as_ref().filter(|h| &h.project == id).map(|h| {
            let current = h
                .versions
                .data()
                .and_then(|d| d.versions.first())
                .map(|v| v.n);
            let path = h
                .versions
                .data()
                .map(|d| d.file.path.clone())
                .or_else(|| {
                    files
                        .iter()
                        .find(|f| f.id == h.file)
                        .map(|f| f.path.clone())
                })
                .unwrap_or_default();
            let content = content_props(&h.content, &path);
            // A file the core says isn't text is never read as a plan.
            let not_text = files
                .iter()
                .find(|f| f.id == h.file)
                .and_then(|f| f.stored.as_ref())
                .and_then(|st| st.kind.as_ref())
                .and_then(OpenWord::known)
                .is_some_and(|k| k != rules::project_media::FileKind::Text);
            let parsed_plan = content
                .text
                .as_deref()
                .filter(|_| !not_text)
                .map(rules::project_file::parse_plan_steps);
            let plan_progress = parsed_plan.as_ref().and_then(|p| {
                let counts = p.counts();
                let total = counts.done + counts.in_progress + counts.pending;
                (total > 0).then(|| crate::props::PlanProgressProps {
                    done: counts.done,
                    total,
                    left: counts.in_progress + counts.pending,
                    in_progress: counts.in_progress,
                    current_step: counts.current_step,
                })
            });
            let is_plan =
                !not_text && (rules::project_file::is_plan_path(&path) || plan_progress.is_some());
            HistoryProps {
                file: h.file.as_str().to_owned(),
                path,
                tab: h.tab,
                format: h.format,
                full_screen: h.full_screen,
                content,
                is_plan,
                start_prompt: String::new(),
                plan_progress,
                steps: parsed_plan
                    .unwrap_or_default()
                    .steps
                    .into_iter()
                    .map(|s| {
                        crate::props::PlanStepProps::from_step(
                            s.text,
                            s.status.as_str().to_owned(),
                            Some(s.status),
                        )
                    })
                    .collect(),
                versions: h
                    .versions
                    .data()
                    .map(|d| {
                        d.versions
                            .iter()
                            .map(|ver| VersionRowProps {
                                n: ver.n,
                                when: when(ver.at.into(), now, offset),
                                from: in_sentence(&label(&ver.made_by)),
                                kind: label(&ver.kind),
                                size: ver.size.map_or_else(String::new, size),
                                kept: ver.kept,
                                can_restore: enabled
                                    && ver.kept
                                    && ver.size.is_some()
                                    && Some(ver.n) != current,
                                busy: h.restore.asked() == Some(&ver.n),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                loading: h.versions.data().is_none() && h.versions.failure().is_none(),
                failed: h
                    .versions
                    .failure()
                    .map(|f| format!("{} Nothing was changed.", f.message)),
                said: h.restore.sentence(),
            }
        });
        let list_loaded = self.lists.get(id).is_some_and(|l| l.data().is_some());
        let (writing, reading, active_sessions) = activity.get(id).copied().unwrap_or((0, 0, 0));
        let mut other_projects: Vec<(String, String)> = self
            .views()
            .iter()
            .filter(|other| other.project.id != v.project.id)
            .map(|other| {
                (
                    other.project.id.as_str().to_owned(),
                    other.project.name.clone(),
                )
            })
            .collect();
        other_projects.sort_by(|a, b| a.1.cmp(&b.1));
        let project_web_url = match (web_origin, v.team.as_ref()) {
            (Some(base), Some(tid)) => Some(format!(
                "{base}/t/{}/projects/{}",
                tid.as_str(),
                v.project.id.as_str()
            )),
            _ => None,
        };
        let open_file = self
            .history
            .as_ref()
            .filter(|h| &h.project == id)
            .map(|h| &h.file);
        let space = self
            .space
            .props(v.team.is_some(), files, open_file, enabled, |t| {
                when((*t).into(), now, offset)
            });
        Some(OpenProjectProps {
            web_enabled: None,
            repo_picker: self.repo_picker,
            repo_query: self.repo_query.clone(),
            project_options: self.project_options,
            github_address: self.github.address.clone(),
            github_busy: !enabled || self.github.write.is_some(),
            github_from: self.github.current.as_ref().map(|p| p.name.clone()),
            github_error: self.github.error.clone(),
            space,
            add: self.media.add_props(id, enabled),
            project: self.project_row(v, enabled, writing, reading, active_sessions, web_origin),
            tab: self.tab,
            plans,
            back: ProjectBackProps::projects(),
            browser: self.browser.clone(),
            sessions,
            other_projects,
            available_teams,
            repo_manage_error,
            start_providers,
            start_options: Vec::new(),
            linkable_repos,
            file_move_error,
            confirm_delete,
            delete_busy,
            delete_error,
            project_web_url,
            tree,
            view_mode: self.view_mode,
            search: self.search.clone(),
            selected_file,
            history,
            look,
            empty: (list_loaded && files.is_empty()).then(|| "No files yet".to_owned()),
        })
    }

    /// Every need as a row.
    fn need_rows(&self, enabled: bool, needs: Vec<Need>) -> Vec<NeedProps> {
        needs
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                let v = self.project(&n.project);
                let folder = matches!(n.kind, NeedKind::FolderMissing | NeedKind::ManyMissing);
                let act = match n.kind {
                    _ if folder => self.act(&n.project, Button::Folder),
                    NeedKind::ShareOffer => self.act(&n.project, Button::Share),
                    _ => None,
                };
                NeedProps {
                    id: format!("{i}"),
                    project: n.project.as_str().to_owned(),
                    tone: n.kind.tone(),
                    choices: if folder {
                        v.map(folder_choices)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|(c, l)| (c.as_str().to_owned(), l))
                            .collect()
                    } else {
                        Vec::new()
                    },
                    reveal: n.reveal,
                    share: n
                        .share
                        .map(|t| (t.id.as_str().to_owned(), format!("Share with {}", t.name))),
                    names: n.names,
                    busy: act.is_some_and(Act::busy),
                    said: act.and_then(Act::sentence).or_else(|| {
                        (n.kind == NeedKind::ShareOffer)
                            .then(|| v.and_then(share_refused_line))
                            .flatten()
                    }),
                    enabled,
                    text: n.text,
                }
            })
            .collect()
    }

    /// Files: the needs on top, then the projects (those that need the person first), or the
    /// opened project with its own needs on top.
    pub fn props(&self, now: Millis, offset: Offset, enabled: bool, look: LookProps) -> FilesProps {
        self.props_with_context(
            now,
            offset,
            enabled,
            look,
            &crate::app::WorkspaceFilter::All,
            &BTreeMap::new(),
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
            None,
            Vec::new(),
            Vec::new(),
            None,
            false,
            false,
            None,
            crate::plans::ProjectPlansProps::default(),
        )
    }

    /// Files with workspace filter, live per-project session counts, unlinked repos, open project
    /// sessions, and repository management metadata.
    #[allow(clippy::too_many_arguments)]
    pub fn props_with_context(
        &self,
        now: Millis,
        offset: Offset,
        enabled: bool,
        look: LookProps,
        filter: &crate::app::WorkspaceFilter,
        activity: &BTreeMap<ProjectId, (u32, u32, u32)>,
        local_only_repos: Vec<UnlinkedRepoProps>,
        open_sessions: Vec<crate::props::RowProps>,
        web_origin: Option<&str>,
        available_teams: Vec<(String, String)>,
        repo_manage_error: Option<String>,
        start_providers: Vec<(String, String)>,
        linkable_repos: Vec<LinkableRepoProps>,
        file_move_error: Option<String>,
        confirm_delete: bool,
        delete_busy: bool,
        delete_error: Option<String>,
        plans: crate::plans::ProjectPlansProps,
    ) -> FilesProps {
        let mut views: Vec<_> = self.views_in(filter).collect();
        let needs = self.needs_in(filter);
        let needing: BTreeSet<_> = needs.iter().map(|n| &n.project).collect();
        views.sort_by_key(|v| (!needing.contains(&v.project.id), v.project.name.clone()));
        let list_look = self
            .open
            .as_ref()
            .and_then(|id| self.lists.get(id))
            .map(|l| crate::props::look_of(l, now, offset));
        let open = self.open_props(
            now,
            offset,
            enabled,
            list_look.unwrap_or_default(),
            activity,
            open_sessions,
            web_origin,
            available_teams,
            repo_manage_error,
            start_providers,
            linkable_repos,
            file_move_error,
            confirm_delete,
            delete_busy,
            delete_error,
            plans,
        );
        // An opened project shows what needs the person in it; the list of projects shows it all.
        let shown = needs
            .iter()
            .filter(|n| {
                open.as_ref()
                    .is_none_or(|o| o.project.id == n.project.as_str())
            })
            .cloned()
            .collect();
        FilesProps {
            search: String::new(),
            needs: self.need_rows(enabled, shown),
            projects: views
                .into_iter()
                .map(|v| {
                    let (w, r, s) = activity.get(&v.project.id).copied().unwrap_or((0, 0, 0));
                    self.project_row(v, enabled, w, r, s, web_origin)
                })
                .collect(),
            local_only_repos,
            open,
            empty: (self.projects.data().is_some_and(|p| p.projects.is_empty())).then(|| {
                EmptyProps {
                    title: "No projects yet".into(),
                    text: "Group one or more repositories into a project workspace to share plans, specs, and notes across sessions.".into(),
                    button: Some("+ New project".into()),
                }
            }),
            look,
            undo: None,
            move_button: None,
            transfers: self.media.transfer_rows(),
        }
    }
}

/// "812 bytes", "4.2 KiB", "38 MiB": `rules`' words.
pub fn size(bytes: i64) -> String {
    rules::project_file::size_words(bytes.max(0))
}

/// One thing that needs the person, on top of Files.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct NeedProps {
    /// Unique on the screen, for element ids.
    pub id: String,
    /// The project's id, for the buttons.
    pub project: String,
    pub text: String,
    /// Up to 20 file names, for many files gone.
    pub names: Vec<String>,
    pub tone: Tone,
    /// The folder choices, word and label from `rules`: [Put the files back] [Yes, they are
    /// deleted]. Empty when this need has no such choice.
    pub choices: Vec<(String, String)>,
    /// [Show both in the folder]: the file's full path.
    pub reveal: Option<String>,
    /// [Share with <team>]: the team's id and the button's label.
    pub share: Option<(String, String)>,
    /// A button of this row is waiting for the core.
    pub busy: bool,
    /// What happened to the last press, when it didn't happen.
    pub said: Option<String>,
    /// Writes are on: the core can be reached.
    pub enabled: bool,
}

/// Repository-level detail inside a Project (Option C visual strip + Repositories tab).
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct ProjectRepoProps {
    pub id: String,
    pub name: String,
    pub is_git: bool,
    pub home_label: String,
    /// `"local + cloud"`, `"cloud"`, `"local · team"`, `"local"`, or `"local folder"`.
    pub mode_tag: String,
    pub remote: Option<String>,
    pub checkouts: Vec<String>,
    pub cloud_agents: Vec<String>,
    pub has_local_checkout: bool,
    /// Team id if this repository belongs to a team.
    pub team_id: Option<String>,
    /// True when the repo can be unlinked directly from this local project.
    pub can_unlink: bool,
    /// Direct link to this repository's Cloud Keys & settings page in the web dashboard.
    pub cloud_keys_url: Option<String>,
    /// Why the team refused its last join, in one line, under its [Share with <team>].
    pub refused: Option<String>,
    /// "Moving to Acme" while a move of it waits for the server.
    pub moving: Option<String>,
    /// Its team's cloud ended: it stops sending and stays readable.
    pub cloud_ended: Option<String>,
    /// It is on this machine only and its project is a team's: what becomes of the files.
    pub files: Option<String>,
}

/// One project of this machine.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ProjectRowProps {
    pub id: String,
    pub name: String,
    /// The folder's full path.
    pub folder: String,
    /// "Up to date", "Waiting to send: 3 files", "Only on this machine".
    pub sentence: String,
    pub tone: Tone,
    /// The switch is shown: the core allows turning following on or off. A project only on
    /// this machine has no switch (`rules::project::local_project_actions`).
    pub has_follow: bool,
    /// "Synced on this machine": the switch as the core says, or as asked while busy.
    pub follow: bool,
    /// The switch's words now, from `rules`.
    pub follow_label: String,
    pub follow_busy: bool,
    pub follow_said: Option<String>,
    pub enabled: bool,
    /// Something of this project needs the person.
    pub needs_you: bool,
    /// Team id if shared with a team.
    pub team_id: Option<String>,
    /// Team name if shared with a team (`None` for local-only).
    pub team_name: Option<String>,
    pub is_local_only: bool,
    /// Repository/folder names linked to this project.
    pub repositories: Vec<String>,
    /// Repository-level details (local checkouts, cloud hooks, git vs plain folder).
    pub repo_details: Vec<ProjectRepoProps>,
    pub repo_count: usize,
    /// Read-only shortcut project names attached to this project's repos.
    pub shortcuts: Vec<String>,
    pub file_count: i64,
    /// "3 not on this machine": files in the bucket whose bytes aren't here.
    pub not_here: Option<String>,
    /// Number of active sessions writing to this project.
    pub active_writing: u32,
    /// Number of active sessions reading this project.
    pub active_reading: u32,
    /// Number of currently Working / Needs-you sessions running in this project's repos.
    pub active_sessions: u32,
}

/// A local-only repository not yet linked to a team project.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct UnlinkedRepoProps {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub is_git: bool,
}

/// A repository tracked on this computer that can be linked into an opened project in one click.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct LinkableRepoProps {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub is_git: bool,
    pub current_project_id: Option<String>,
    pub current_project_name: Option<String>,
}

/// One file of an opened project.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct FileRowProps {
    pub changed_at: i64,
    pub id: String,
    pub path: String,
    /// The word from `rules` ("Waiting to send"), and why when there is a reason.
    pub word: String,
    pub reason: Option<String>,
    pub tone: Tone,
    /// "Only you" for a personal file, else empty.
    pub visibility: String,
    /// "14:05" or "12 Dec".
    pub when: String,
    pub size: String,
    /// Its local history is open below it (or selected in the inspector).
    pub open: bool,
    /// Session id if this file is a session's saved plan.
    pub plan_of: Option<String>,
    /// True if conflict, held back, refused, pending, or incoming.
    pub needs_attention: bool,
    /// It may be ticked to delete (on disk, not read only), and whether it is.
    pub selectable: bool,
    pub selected: bool,
    /// What it is and where its bytes are; `None` from an older core: drawn as before.
    pub stored: Option<crate::media::StoredProps>,
}

/// One row of the deterministic collapsible folder tree inside an opened project.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct FileTreeRowProps {
    pub is_folder: bool,
    pub depth: u32,
    pub name: String,
    pub full_path: String,
    pub expanded: bool,
    pub file_count: u32,
    pub attention_count: u32,
    pub is_personal: bool,
    /// A folder with files that may be deleted: "Delete folder".
    pub deletable: bool,
    pub file: Option<FileRowProps>,
}

#[derive(Default)]
struct TreeNode {
    dirs: BTreeMap<String, TreeNode>,
    files: Vec<FileRowProps>,
}

impl TreeNode {
    fn any_selectable(&self) -> bool {
        self.files.iter().any(|f| f.selectable) || self.dirs.values().any(TreeNode::any_selectable)
    }

    fn counts(&self) -> (u32, u32) {
        let mut total = self.files.len() as u32;
        let mut attn = self.files.iter().filter(|f| f.needs_attention).count() as u32;
        for child in self.dirs.values() {
            let (ct, ca) = child.counts();
            total += ct;
            attn += ca;
        }
        (total, attn)
    }

    fn flatten(
        &self,
        prefix: &str,
        depth: u32,
        collapsed: &BTreeSet<String>,
        force_expand: bool,
        out: &mut Vec<FileTreeRowProps>,
    ) {
        // Order folders with `personal` first, then alphabetical.
        let mut dir_names: Vec<&String> = self.dirs.keys().collect();
        dir_names.sort_by(|a, b| {
            (a.as_str() != "personal", a.as_str()).cmp(&(b.as_str() != "personal", b.as_str()))
        });
        for name in dir_names {
            let child = &self.dirs[name];
            let full = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let (file_count, attention_count) = child.counts();
            let expanded = force_expand || !collapsed.contains(&full);
            let is_personal = full == "personal" || full.starts_with("personal/");
            out.push(FileTreeRowProps {
                is_folder: true,
                depth,
                name: name.clone(),
                full_path: full.clone(),
                expanded,
                file_count,
                attention_count,
                is_personal,
                deletable: child.any_selectable(),
                file: None,
            });
            if expanded {
                child.flatten(&full, depth + 1, collapsed, force_expand, out);
            }
        }
        for f in self.files.iter().cloned() {
            let name = f
                .path
                .rsplit('/')
                .next()
                .unwrap_or(f.path.as_str())
                .to_owned();
            let is_personal = !f.visibility.is_empty() || f.path.starts_with("personal/");
            let attention_count = u32::from(f.needs_attention);
            out.push(FileTreeRowProps {
                is_folder: false,
                depth,
                name,
                full_path: f.path.clone(),
                expanded: false,
                file_count: 1,
                attention_count,
                is_personal,
                deletable: false,
                file: Some(f),
            });
        }
    }
}

/// Builds a flat, deterministic folder-tree representation of project files.
pub fn build_file_tree(
    files: &[FileRowProps],
    collapsed: &BTreeSet<String>,
    force_expand: bool,
) -> Vec<FileTreeRowProps> {
    ordered_tree(files, collapsed, force_expand, FileOrder::Name)
}

fn ordered_tree(
    files: &[FileRowProps],
    collapsed: &BTreeSet<String>,
    force_expand: bool,
    order: FileOrder,
) -> Vec<FileTreeRowProps> {
    let mut root = TreeNode::default();
    let mut sorted: Vec<_> = files.iter().collect();
    sorted.sort_by_cached_key(|f| {
        let name = f.path.rsplit('/').next().unwrap_or_default().to_lowercase();
        let date = match order {
            FileOrder::Recent | FileOrder::Oldest => f.changed_at,
            _ => 0,
        };
        (date, name)
    });
    if matches!(order, FileOrder::Recent | FileOrder::NameDesc) {
        sorted.reverse();
    }
    for f in sorted {
        let parts: Vec<&str> = f.path.split('/').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        let mut node = &mut root;
        for dir in &parts[..parts.len() - 1] {
            node = node.dirs.entry((*dir).to_owned()).or_default();
        }
        node.files.push(f.clone());
    }
    let mut out = Vec::new();
    root.flatten("", 0, collapsed, force_expand, &mut out);
    out
}

/// One version in a file's local history.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct VersionRowProps {
    pub n: i64,
    pub when: String,
    /// "found in the folder", "written by an agent", "saved plan", "from the team".
    pub from: String,
    /// "Saved", "Deleted", "Restored".
    pub kind: String,
    pub size: String,
    /// Its content is still kept here.
    pub kept: bool,
    pub can_restore: bool,
    pub busy: bool,
}

/// In-app preview of a selected project file's contents.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct ContentProps {
    pub loading: bool,
    pub failed: Option<String>,
    /// Full preview text for Copy and Markdown rendering.
    pub text: Option<String>,
    /// Lines rendered in the plain-text viewer (capped for smooth scrolling).
    pub lines: Vec<String>,
    pub line_count: usize,
    pub lines_truncated: bool,
    pub size: String,
    pub binary: bool,
    pub truncated: bool,
    /// True when the file's extension is Markdown (`.md`, `.markdown`, `.mdx`).
    pub is_markdown: bool,
}

fn content_props(load: &Load<LocalFileContent>, path: &str) -> ContentProps {
    const MAX_RENDERED_LINES: usize = 500;
    let is_markdown = is_markdown_path(path);
    if let Some(d) = load.data() {
        let (lines, line_count, lines_truncated) = match &d.text {
            Some(t) if !t.is_empty() => {
                let all: Vec<&str> = t.lines().collect();
                let count = all.len();
                let cut = count > MAX_RENDERED_LINES;
                let shown = all
                    .into_iter()
                    .take(MAX_RENDERED_LINES)
                    .map(str::to_owned)
                    .collect();
                (shown, count, cut)
            }
            _ => (Vec::new(), 0, false),
        };
        return ContentProps {
            loading: false,
            failed: None,
            text: d.text.clone(),
            lines,
            line_count,
            lines_truncated,
            size: size(d.size),
            binary: d.binary,
            truncated: d.truncated,
            is_markdown,
        };
    }
    if let Some(f) = load.failure() {
        return ContentProps {
            loading: false,
            failed: Some(f.message.clone()),
            is_markdown,
            ..ContentProps::default()
        };
    }
    ContentProps {
        loading: true,
        is_markdown,
        ..ContentProps::default()
    }
}

/// A file's content preview and local history.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct HistoryProps {
    pub file: String,
    pub path: String,
    pub tab: InspectorTab,
    pub format: ContentFormat,
    pub full_screen: bool,
    pub content: ContentProps,
    /// True when the file lives in `plans/` / `personal/plans/` or contains checklist steps.
    pub is_plan: bool,
    /// What starts an agent on it: copied for a tool that starts by hand. Filled by the app's
    /// model, which knows whether the plan waits.
    pub start_prompt: String,
    /// Step progress parsed directly from this file's Markdown checklist, if any.
    pub plan_progress: Option<crate::props::PlanProgressProps>,
    pub steps: Vec<crate::props::PlanStepProps>,
    pub versions: Vec<VersionRowProps>,
    pub loading: bool,
    pub failed: Option<String>,
    /// What happened to the last restore, when it didn't happen.
    pub said: Option<String>,
}

/// The way back from an opened project.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ProjectBackProps {
    /// "← Projects"; "← Plans" over a plan opened from that screen.
    pub label: String,
    pub action: crate::props::Action,
}

impl ProjectBackProps {
    pub(crate) fn projects() -> Self {
        Self {
            label: "← Projects".into(),
            action: crate::props::Action::ShowFiles,
        }
    }
}

/// An opened project.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct OpenProjectProps {
    pub web_enabled: Option<bool>,
    pub github_address: String,
    pub github_busy: bool,
    pub github_from: Option<String>,
    pub github_error: Option<String>,
    pub project: ProjectRowProps,
    pub back: ProjectBackProps,
    pub plans: crate::plans::ProjectPlansProps,
    pub tab: ProjectTab,
    pub browser: ProjectBrowser,
    pub repo_picker: Option<RepoPicker>,
    pub repo_query: String,
    pub project_options: bool,

    /// Live and recent sessions running inside any repo linked to this project.
    pub sessions: Vec<crate::props::RowProps>,
    /// Other projects in the same workspace home that a repository here can be moved to.
    pub other_projects: Vec<(String, String)>,
    /// Signed-in teams that a local repository here can join.
    pub available_teams: Vec<(String, String)>,
    /// Last error from moving, unlinking, joining, or leaving a repository.
    pub repo_manage_error: Option<String>,
    /// Coding providers offered to start a plan from the file inspector (`(word, label)`).
    pub start_providers: Vec<(String, String)>,
    /// What each of those providers can be started with, for the ones that take a model or
    /// an effort. Filled by the app's model, which keeps the picks.
    pub start_options: Vec<crate::launch::LaunchOptionsProps>,
    /// Repositories already tracked on this computer that aren't in this project yet.
    pub linkable_repos: Vec<LinkableRepoProps>,
    /// Last error moving a plan/doc to another project.
    pub file_move_error: Option<String>,
    /// Two-step inline confirmation for removing this project.
    pub confirm_delete: bool,
    pub delete_busy: bool,
    pub delete_error: Option<String>,
    /// Web dashboard URL for deleting a team project across the whole team.
    pub project_web_url: Option<String>,
    /// Collapsible folder tree of all matching files.
    pub tree: Vec<FileTreeRowProps>,
    pub view_mode: FilesViewMode,
    pub search: String,
    /// Currently selected file for the right-hand inspector.
    pub selected_file: Option<FileRowProps>,
    pub history: Option<HistoryProps>,
    pub look: LookProps,
    pub empty: Option<String>,
    /// Deleting files, and freeing the team server's space.
    pub space: crate::free_space::SpaceProps,
    /// Adding a file from this machine.
    pub add: crate::media::AddFileProps,
}

/// Files / Projects.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct FilesProps {
    pub search: String,
    pub needs: Vec<NeedProps>,
    pub projects: Vec<ProjectRowProps>,
    pub local_only_repos: Vec<UnlinkedRepoProps>,
    pub open: Option<OpenProjectProps>,
    pub empty: Option<EmptyProps>,
    pub look: LookProps,
    /// The line at the bottom after a share held for its undo: "Sharing shop with Acme · Undo".
    pub undo: Option<crate::sessions::UndoLineProps>,
    /// [Move to a team]: the one list, while signed in and a repository can move.
    pub move_button: Option<String>,
    /// Every transfer of big files on this machine now.
    pub transfers: Vec<crate::media::TransferProps>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(status: u16) -> Failure {
        Failure {
            message: "The folder is still missing.".into(),
            code: Some("bad_input".into()),
            status,
        }
    }

    #[test]
    fn a_button_stays_busy_until_the_read_after_the_answer_is_shown() {
        let a: Act<&str> = Act::Idle.step(ActMove::Send {
            ask: "put_back",
            generation: 4,
        });
        assert!(a.busy());
        // An older read settling changes nothing: it was asked before the answer.
        let a = a.step(ActMove::Read { generation: 3 });
        assert!(a.busy());
        let a = a.step(ActMove::Answered {
            generation: 4,
            result: Ok(()),
            read: 5,
        });
        assert!(
            a.busy(),
            "the core answered, but its new state isn't shown yet"
        );
        let a = a.step(ActMove::Read { generation: 4 });
        assert!(a.busy());
        let a = a.step(ActMove::Read { generation: 5 });
        assert_eq!(
            a,
            Act::Idle,
            "done, and nothing is said beyond the core's state"
        );
    }

    #[test]
    fn an_answer_to_an_older_press_is_dropped() {
        let a: Act<&str> = Act::Idle
            .step(ActMove::Send {
                ask: "on",
                generation: 2,
            })
            .step(ActMove::Answered {
                generation: 1,
                result: Ok(()),
                read: 3,
            });
        assert_eq!(
            a,
            Act::Sent {
                ask: "on",
                generation: 2
            }
        );
    }

    #[test]
    fn a_busy_button_takes_no_second_press() {
        let a: Act<&str> = Act::Idle
            .step(ActMove::Send {
                ask: "on",
                generation: 2,
            })
            .step(ActMove::Send {
                ask: "off",
                generation: 3,
            });
        assert_eq!(a.asked(), Some(&"on"));
        assert_eq!(a.generation(), Some(2));
    }

    #[test]
    fn a_refusal_and_a_409_are_said_once_the_fresh_state_is_shown() {
        for (status, moved) in [(400, false), (409, true)] {
            let a: Act<&str> = Act::Idle
                .step(ActMove::Send {
                    ask: "deleted",
                    generation: 1,
                })
                .step(ActMove::Answered {
                    generation: 1,
                    result: Err(refused(status)),
                    read: 2,
                });
            assert!(a.busy());
            let a = a.step(ActMove::Read { generation: 2 });
            assert!(!a.busy());
            let s = a.sentence().expect("something is said");
            assert_eq!(s.contains("while you looked"), moved, "{s}");
            assert!(
                !s.to_lowercase().contains("saved"),
                "never claims success: {s}"
            );
            // A new press starts again.
            let a = a.step(ActMove::Send {
                ask: "deleted",
                generation: 3,
            });
            assert!(a.busy());
            assert_eq!(a.sentence(), None);
        }
    }

    fn fake_file(path: &str, needs_attention: bool) -> FileRowProps {
        FileRowProps {
            changed_at: 0,
            id: path.into(),
            path: path.into(),
            word: if needs_attention {
                "Conflict".into()
            } else {
                "Up to date".into()
            },
            reason: None,
            tone: if needs_attention {
                Tone::Warn
            } else {
                Tone::Ok
            },
            visibility: if path.starts_with("personal/") {
                "Only you".into()
            } else {
                String::new()
            },
            when: "14:00".into(),
            size: "1.2 KiB".into(),
            open: false,
            plan_of: None,
            needs_attention,
            selectable: true,
            selected: false,
            stored: None,
        }
    }

    #[test]
    fn file_tree_orders_personal_first_and_bubbles_attention_to_collapsed_folders() {
        let files = vec![
            fake_file("README.md", false),
            fake_file("notes/rollout.md", true),
            fake_file("notes/ideas.md", false),
            fake_file("personal/todo.md", false),
            fake_file("plans/2026/checkout.md", true),
        ];
        let mut collapsed = BTreeSet::new();
        collapsed.insert("notes".to_owned());
        let rows = build_file_tree(&files, &collapsed, false);
        let summary: Vec<(&str, bool, u32, u32)> = rows
            .iter()
            .map(|r| (r.name.as_str(), r.is_folder, r.depth, r.attention_count))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("personal", true, 0, 0),
                ("todo.md", false, 1, 0),
                ("notes", true, 0, 1), // collapsed: children hidden, attention count bubbled!
                ("plans", true, 0, 1),
                ("2026", true, 1, 1),
                ("checkout.md", false, 2, 1),
                ("README.md", false, 0, 0),
            ]
        );
        // Searching force-expands collapsed branches.
        let expanded = build_file_tree(&files, &collapsed, true);
        assert!(expanded.iter().any(|r| r.full_path == "notes/rollout.md"));
    }

    #[test]
    fn markdown_path_detection_handles_extensions_and_case() {
        assert!(is_markdown_path("README.md"));
        assert!(is_markdown_path("notes/ROLLOUT.MD"));
        assert!(is_markdown_path("docs/guide.markdown"));
        assert!(is_markdown_path("docs/spec.mdx"));
        assert!(!is_markdown_path("scripts/deploy.sh"));
        assert!(!is_markdown_path("notes/readme.txt"));
        assert!(!is_markdown_path("Makefile"));
    }
}
