//! The menu of the menu bar item or tray icon, built from the entries of the Sessions screen
//! (desktop/experience.md, sections 6 and 10, "Menu bar menu"). `desktop-native` draws these rows
//! as they are and decides nothing.

use std::collections::{BTreeMap, BTreeSet};

use api::{RepositoryId, SessionId};
use hot_ui::HotValue;
use rules::ClosedList;
use rules::Millis;
use rules::attention::Card;
use serde::{Deserialize, Serialize};

use crate::app::AppModel;
use crate::clock::{Offset, day, short_length};
use crate::now::{Group, Row};
use crate::sessions::{Entry, dot_tone};
use crate::style::Tone;

/// What a menu row does when chosen.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub enum MenuAction {
    /// Opens the window on this piece of work (a session id).
    OpenWork(String),
    /// Opens Session Detail directly on the Handover tab for a stopped/quiet session.
    ContinueWork(String),
    OpenNow,
    OpenHistory,
    /// Opens Projects / Files: project files need the person.
    OpenFiles,
    OpenTools,
    /// Opens Settings.
    OpenSettings,
    /// Opens the Add repo modal in the window.
    AddRepo,
    /// Looks for a newer version of rondun.
    CheckForUpdates,
    /// Updates rondun to the version that is ready.
    Update,
    Quit,
    /// Changes how the macOS popover shows the menu; the popover stays open.
    View(ViewChange),
    /// A line that only informs.
    None,
}

/// How the macOS popover lists the working sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkingList {
    /// Under their projects.
    #[default]
    Projects,
    /// One list, newest event first.
    Recent,
}

/// How the person left the macOS popover. The app keeps it in its data folder; [`Self::change`]
/// is the only thing that changes it. What isn't in it follows from nothing else: a project the
/// person never closed is open, whatever its place in the list.
#[derive(Clone, Debug, PartialEq, Eq, Default, HotValue, Serialize, Deserialize)]
#[serde(default)]
pub struct MenuView {
    pub list: WorkingList,
    /// Your turn shows its heading only.
    pub turn_closed: bool,
    /// The projects the person closed, by [`MenuSession::project_id`].
    pub closed: BTreeSet<String>,
}

/// One change of [`MenuView`]. It says what the person asked for, not "the other one", so a
/// second click on a view that wasn't redrawn yet changes nothing more.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub enum ViewChange {
    List(WorkingList),
    Turn { open: bool },
    Project { id: String, open: bool },
}

impl MenuView {
    /// Makes the change. `known` are the projects that exist, when the core has said: the others
    /// are forgotten.
    pub fn change(&mut self, change: ViewChange, known: Option<&BTreeSet<String>>) {
        match change {
            ViewChange::List(list) => self.list = list,
            ViewChange::Turn { open } => self.turn_closed = !open,
            ViewChange::Project { id, open: true } => {
                self.closed.remove(&id);
            }
            ViewChange::Project { id, open: false } => {
                self.closed.insert(id);
            }
        }
        if let Some(known) = known {
            self.closed.retain(|id| known.contains(id));
        }
    }

    pub fn is_open(&self, project_id: &str) -> bool {
        !self.closed.contains(project_id)
    }

    /// The view as the app's file holds it.
    pub fn text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The view in a file; one that can't be read is the view of a first run.
    pub fn read(text: &[u8]) -> MenuView {
        serde_json::from_slice(text).unwrap_or_default()
    }
}

/// Which visual section of the menu bar popover a row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue)]
pub enum MenuSection {
    /// "2 sessions need you": what the number beside the icon counts. The first line of the menu;
    /// the macOS popover says it beside the heading Your turn.
    Headline,
    /// The Sessions screen's Needs you: a session to continue or take over, a plan to approve,
    /// project files. Everything the number counts is here.
    Attention,
    /// The Sessions screen's Your turn: the session waits for the person's next message. Not in
    /// the number. The macOS popover lists these after [`Self::Attention`] under one heading.
    Waiting,
    Active,
    /// Their turn: a teammate's session that waits for its own person, or stopped and not
    /// the person's to take over.
    TheirTurn,
    /// Quiet: no news for a while, nothing asked.
    Quiet,
    #[default]
    Info,
    Footer,
}

/// One provider shown in the macOS menu bar popover header.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct MenuProvider {
    /// Closed word, e.g. `claude-code`, `antigravity`, `codex`, `cursor`.
    pub word: String,
    pub name: String,
    pub connected: bool,
}

/// Structured session context for the popover. Keep the full detail for tooltips. A teammate's
/// session names the person in [`MenuRow::provenance`].
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct MenuSession {
    /// The id of the project, or of the repository when it is in none. Rows are grouped by it
    /// and never by the name: two teams may each have a project called "web".
    pub project_id: String,
    /// The project's name, with its team's when another project in the menu has the same.
    pub project: String,
    /// When the last event came. The popover says how long ago ([`age`]) when it draws, so the
    /// menu itself doesn't change with the clock.
    pub last_event_at: Millis,
    pub reason: Option<String>,
}

/// One project of the working sessions, as the macOS popover heads it.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct MenuProject {
    pub id: String,
    pub name: String,
}

/// Where a repository's sessions are listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuPlace {
    /// [`MenuSession::project_id`].
    pub id: String,
    /// The project's team by name; `None` on this computer only.
    pub team: Option<String>,
}

/// One row of the menu.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct MenuRow {
    /// The session's title, or what the line says.
    pub text: String,
    /// A second line where the system shows one (macOS): provider and project.
    pub detail: String,
    pub context: Option<MenuSession>,
    /// The mark's tone, for systems that draw a coloured dot.
    pub tone: Option<Tone>,
    /// Provider word for icon/badge rendering on macOS, if this row is a session.
    pub agent: Option<String>,
    /// Compact plan step count such as `"3/6"`, if this session has a saved plan.
    pub plan_badge: Option<String>,
    /// Where it runs or whose it is, such as `"Cloud"` or `"@Ana"`.
    pub provenance: Option<String>,
    /// Optional quick-continue action for Attention rows (opens Handover tab).
    pub continue_action: Option<MenuAction>,
    /// Which section of the popover this row sits in.
    pub section: MenuSection,
    pub action: MenuAction,
    /// A separator goes above this row.
    pub separated: bool,
}

/// The whole menu: its rows, popover header metadata, and the number beside the icon.
#[derive(Clone, Debug, PartialEq, Eq, Default, HotValue)]
pub struct Menu {
    pub rows: Vec<MenuRow>,
    /// What needs the person, from the core's counts; 0 shows no number.
    pub badge: u32,
    /// Active team or workspace name shown in the macOS popover header.
    pub active_team: Option<String>,
    /// The four providers and their connection status for the macOS popover header.
    pub providers: Vec<MenuProvider>,
    /// The projects of the working rows, in the order they show.
    pub projects: Vec<MenuProject>,
    /// How the person left the macOS popover.
    pub view: MenuView,
}

impl Menu {
    /// This menu with its sessions and projects where `drawn` has them, and the new ones after
    /// them: nothing moves under the pointer in a popover that is open, whichever session has the
    /// newest event. A session that changed its section is new there.
    pub fn in_order_of(mut self, drawn: &Menu) -> Menu {
        let place = |r: &MenuRow| {
            // The rows that are no session keep their place before or after the sessions.
            r.session().map(|id| {
                drawn
                    .rows
                    .iter()
                    .position(|d| d.section == r.section && d.session() == Some(id))
                    .unwrap_or(usize::MAX)
            })
        };
        for section in self.rows.chunk_by_mut(|a, b| a.section == b.section) {
            section.sort_by_cached_key(place);
        }
        self.projects.sort_by_cached_key(|p| {
            drawn
                .projects
                .iter()
                .position(|d| d.id == p.id)
                .unwrap_or(usize::MAX)
        });
        self
    }

    /// Whether the two differ in nothing but the time of the last events, which only changes how
    /// long ago the popover says they came.
    pub fn differs_only_in_ages(&self, other: &Menu) -> bool {
        let untimed = |m: &Menu| {
            let mut m = m.clone();
            for c in m.rows.iter_mut().filter_map(|r| r.context.as_mut()) {
                c.last_event_at = Millis::ZERO;
            }
            m
        };
        untimed(self) == untimed(other)
    }
}

impl MenuRow {
    /// The session the row opens, when it is one.
    pub fn session(&self) -> Option<&str> {
        match &self.action {
            MenuAction::OpenWork(id) => Some(id),
            _ => None,
        }
    }
}

/// "now", "12m", "3h 40m": how long ago the last event came, for the popover's narrow column.
pub fn age(last_event_at: Millis, now: Millis) -> String {
    let ago = now - last_event_at;
    if ago < Millis(60_000) {
        "now".into()
    } else {
        short_length(ago)
    }
}

/// The id of the project a repository's sessions are listed under, and its name as the menu says
/// it: with the team's when two projects of the menu have the same name.
fn projects_of(parts: &MenuParts) -> BTreeMap<&RepositoryId, MenuProject> {
    let listed: BTreeMap<&RepositoryId, (&str, &str, Option<&str>)> = parts
        .entries
        .iter()
        .filter_map(|e| e.row.as_ref())
        .map(|r| {
            let place = parts.places.get(&r.repository);
            let id = place.map_or(r.repository.as_str(), |p| p.id.as_str());
            let team = place.and_then(|p| p.team.as_deref());
            (&r.repository, (r.project.as_str(), id, team))
        })
        .collect();
    let shared = |name: &str, id: &str| listed.values().any(|(n, i, _)| *n == name && *i != id);
    listed
        .iter()
        .map(|(repository, (name, id, team))| {
            let project = MenuProject {
                id: (*id).to_owned(),
                name: if shared(name, id) {
                    format!("{name} · {}", team.unwrap_or("Local only"))
                } else {
                    (*name).to_owned()
                },
            };
            (*repository, project)
        })
        .collect()
}

fn work_row(
    e: &Entry,
    r: &Row,
    section: MenuSection,
    parts: &MenuParts,
    project: &MenuProject,
) -> MenuRow {
    let place = if r.project == r.repo_name {
        format!("{} · {}", r.tool, project.name)
    } else {
        format!("{} · {} / {}", r.tool, project.name, r.repo_name)
    };
    // A teammate's session names the person first.
    let detail = match &r.person {
        Some(name) => format!("{name} · {place}"),
        None => place,
    };
    let plan = e.card == Some(Card::PlanToApprove);
    let reason = (section == MenuSection::Attention).then(|| {
        if plan {
            Card::PlanToApprove.label().to_owned()
        } else {
            r.style.word.clone()
        }
    });
    let continue_action =
        (section == MenuSection::Attention && !plan && parts.offers_continue && r.can_continue())
            .then(|| MenuAction::ContinueWork(r.session.0.clone()));
    MenuRow {
        text: r.title.clone(),
        context: Some(MenuSession {
            project_id: project.id.clone(),
            project: project.name.clone(),
            last_event_at: r.last_event_at,
            reason: reason.clone(),
        }),
        detail: match reason {
            Some(reason) => format!("{reason} · {detail}"),
            None => detail,
        },
        tone: Some(if plan {
            dot_tone(e.dot())
        } else {
            r.style.tone
        }),
        agent: Some(r.session_view.agent.as_str().to_owned()),
        plan_badge: parts.plan_badges.get(&r.session).cloned(),
        provenance: parts.provenances.get(&r.session).cloned(),
        continue_action,
        section,
        action: MenuAction::OpenWork(r.session.0.clone()),
        separated: false,
    }
}

fn line(text: String, section: MenuSection, action: MenuAction, separated: bool) -> MenuRow {
    MenuRow {
        text,
        detail: String::new(),
        tone: None,
        agent: None,
        plan_badge: None,
        context: None,
        provenance: None,
        continue_action: None,
        section,
        action,
        separated,
    }
}

/// What the menu says, before it is put in rows.
#[derive(Clone, Debug, Default)]
pub struct MenuParts {
    /// The entries of the Sessions screen for every team's sessions, in its order
    /// ([`AppModel::session_entries`]).
    pub entries: Vec<Entry>,
    /// What the number beside the icon counts ([`AppModel::needs_you_parts`]): sessions, plans to
    /// approve among them, and project files.
    pub needs: (u32, u32),
    /// Project files need a decision that is made on the Projects screen.
    pub files_need_you: bool,
    pub ended_today: usize,
    /// The one-click Continue is offered ([`AppModel::offers_continue`]).
    pub offers_continue: bool,
    pub active_team: Option<String>,
    pub providers: Vec<MenuProvider>,
    pub plan_badges: BTreeMap<SessionId, String>,
    pub provenances: BTreeMap<SessionId, String>,
    /// The project of each repository, or the repository itself when it is in none.
    pub places: BTreeMap<RepositoryId, MenuPlace>,
    pub view: MenuView,
}

impl AppModel {
    /// The menu of the menu bar item or tray icon, as things are at `now`.
    pub fn menu(&self, now: Millis) -> Menu {
        let rows = self.rows();
        let parts = MenuParts {
            entries: self.session_entries(&rows),
            needs: self.needs_you_parts(),
            files_need_you: self.files_need().is_some(),
            ended_today: ended_today(&rows, now, self.offset),
            offers_continue: self.offers_continue(),
            active_team: self.active_team_name(),
            providers: self.menu_providers(),
            plan_badges: self.plan_badges(),
            provenances: self.session_provenances(),
            places: self.menu_places(&rows),
            view: self.menu_view.clone(),
        };
        with_update(menu(&parts), self.update.props().menu_rows())
    }

    fn menu_places(&self, rows: &[Row]) -> BTreeMap<RepositoryId, MenuPlace> {
        let projects = self.files.by_repository();
        let team_name = |id: &api::TeamId| {
            let me = self.account.signed_in()?;
            Some(me.teams.iter().find(|t| &t.id == id)?.name.clone())
        };
        rows.iter()
            .map(|r| {
                let place = match projects.get(&r.repository) {
                    Some(v) => MenuPlace {
                        id: v.project.id.as_str().to_owned(),
                        team: v
                            .team_name
                            .clone()
                            .or_else(|| v.team.as_ref().and_then(team_name)),
                    },
                    None => MenuPlace {
                        id: r.repository.as_str().to_owned(),
                        team: self.repo_team(&r.repository).as_ref().and_then(team_name),
                    },
                };
                (r.repository.clone(), place)
            })
            .collect()
    }

    /// Every id a session may be listed under ([`MenuPlace::id`]); `None` until the core and the
    /// sign-in have said which projects and repositories there are.
    pub(crate) fn known_places(&self) -> Option<BTreeSet<String>> {
        let projects = &self.files.projects.data()?.projects;
        let local = &self.repositories.data()?.repositories;
        let teams = self.account.repositories()?;
        Some(
            projects
                .iter()
                .map(|v| v.project.id.as_str())
                .chain(local.iter().map(|r| r.repository.id.as_str()))
                .chain(teams.into_iter().map(RepositoryId::as_str))
                .map(str::to_owned)
                .collect(),
        )
    }
}

/// How many sessions ended on the local day of `now`.
fn ended_today(rows: &[Row], now: Millis, offset: Offset) -> usize {
    rows.iter()
        .filter(|r| r.group == Group::Ended)
        .filter(|r| day(r.ended_at.unwrap_or(r.last_event_at), offset) == day(now, offset))
        .count()
}

/// "2 sessions need you", "2 sessions and 1 project file need you": the first line, which
/// says what the number beside the icon counts.
fn headline(sessions: u32, files: u32) -> Option<String> {
    let count = |n: u32, one: &str, many: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let s = count(sessions, "session", "sessions");
    let f = count(files, "project file", "project files");
    match (sessions, files) {
        (0, 0) => None,
        (1, 0) => Some(format!("{s} needs you")),
        (0, 1) => Some(format!("{f} needs you")),
        (_, 0) => Some(format!("{s} need you")),
        (0, _) => Some(format!("{f} need you")),
        _ => Some(format!("{s} and {f} need you")),
    }
}

/// The menu: what the number counts, the sections of the Sessions screen in its order, "N ended
/// today" and History, then the app's own lines. macOS draws it as a popover, Linux and Windows
/// as a flat list.
pub fn menu(parts: &MenuParts) -> Menu {
    let mut out = Vec::new();
    let named = projects_of(parts);
    let mut projects: Vec<MenuProject> = Vec::new();
    let (sessions, files) = parts.needs;
    if let Some(text) = headline(sessions, files) {
        out.push(line(
            text,
            MenuSection::Headline,
            MenuAction::OpenNow,
            false,
        ));
    }
    // One row for all project files. An offer to share, and a repository a team already has, are
    // answered on Sessions; the rest on Projects.
    if parts.files_need_you || files > 0 {
        let (detail, action) = if parts.files_need_you {
            ("Open Projects to decide", MenuAction::OpenFiles)
        } else {
            ("Open Sessions to answer", MenuAction::OpenNow)
        };
        out.push(MenuRow {
            detail: detail.into(),
            tone: Some(Tone::Warn),
            ..line(
                "Project files need you".into(),
                MenuSection::Attention,
                action,
                false,
            )
        });
    }
    // A word this version doesn't know may need the person: it is listed with what does.
    for (group, section) in [
        (Group::NeedsYou, MenuSection::Attention),
        (Group::Other, MenuSection::Attention),
        (Group::YourTurn, MenuSection::Waiting),
        (Group::Working, MenuSection::Active),
        (Group::TheirTurn, MenuSection::TheirTurn),
        (Group::Quiet, MenuSection::Quiet),
    ] {
        for e in parts.entries.iter().filter(|e| e.group == group) {
            let Some(r) = &e.row else { continue };
            let Some(project) = named.get(&r.repository) else {
                continue;
            };
            if section == MenuSection::Active && projects.iter().all(|p| p.id != project.id) {
                projects.push(project.clone());
            }
            out.push(work_row(e, r, section, parts, project));
        }
    }
    if out.iter().all(|r| r.context.is_none()) {
        out.push(line(
            "No agent is working".into(),
            MenuSection::Info,
            MenuAction::None,
            false,
        ));
    }
    let ended = parts.ended_today;
    if ended > 0 {
        out.push(line(
            format!("{ended} ended today"),
            MenuSection::Info,
            MenuAction::OpenHistory,
            true,
        ));
    }
    out.push(line(
        "History".into(),
        MenuSection::Info,
        MenuAction::OpenHistory,
        ended == 0,
    ));
    out.push(line(
        "+ Add repo…".into(),
        MenuSection::Footer,
        MenuAction::AddRepo,
        true,
    ));
    out.push(line(
        "Open rondun".into(),
        MenuSection::Footer,
        MenuAction::OpenNow,
        false,
    ));
    out.push(line(
        "Providers".into(),
        MenuSection::Footer,
        MenuAction::OpenTools,
        false,
    ));
    out.push(line(
        "Settings".into(),
        MenuSection::Footer,
        MenuAction::OpenSettings,
        false,
    ));
    out.push(line(
        "Quit rondun".into(),
        MenuSection::Footer,
        MenuAction::Quit,
        true,
    ));
    Menu {
        rows: out,
        badge: sessions + files,
        active_team: parts.active_team.clone(),
        providers: parts.providers.clone(),
        projects,
        view: parts.view.clone(),
    }
}

/// The menu with the update's rows ([`crate::updates::UpdateProps::menu_rows`]) above Quit.
pub fn with_update(mut menu: Menu, rows: Vec<MenuRow>) -> Menu {
    let at = menu
        .rows
        .iter()
        .position(|r| r.action == MenuAction::Quit)
        .unwrap_or(menu.rows.len());
    menu.rows.splice(at..at, rows);
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::now::rows;
    use api::requests::Board;
    use api::views::SessionView;

    fn session(word: &str, id: &str, at: i64) -> SessionView {
        let mut v = testkit::example(&format!("session.{word}"));
        v.as_object_mut().unwrap().remove("server_time");
        let mut s: SessionView = serde_json::from_value(v).unwrap();
        s.id = api::SessionId::new(id);
        s.last_event_at = api::Time(at);
        if let Some(e) = s.ended_at.as_mut() {
            *e = api::Time(at);
        }
        s
    }

    /// The parts of a menu of these rows, none with a plan.
    fn parts(rows: &[Row], now: i64) -> MenuParts {
        let mut by_time = rows.to_vec();
        by_time.sort_by_key(|r| std::cmp::Reverse(r.last_event_at));
        let entries: Vec<Entry> = by_time
            .into_iter()
            .filter(|r| r.group != Group::Ended)
            .map(|r| Entry::of_session(r, None))
            .collect();
        let needs = entries
            .iter()
            .filter(|e| e.group == Group::NeedsYou)
            .count() as u32;
        MenuParts {
            entries,
            needs: (needs, 0),
            ended_today: ended_today(rows, Millis(now), Offset(0)),
            offers_continue: true,
            ..MenuParts::default()
        }
    }

    #[test]
    fn a_busy_day_menu_keeps_what_needs_you_and_folds_the_rest() {
        let now = 1_797_163_200_000;
        let mut b: Board = serde_json::from_value(testkit::example("board")).unwrap();
        let mut q_unclaimed = session("quiet", "q1", now - 11);
        q_unclaimed.item = None;
        b.sessions = vec![
            session("stopped", "s1", now - 1),
            session("quiet", "s2", now - 2),
            session("working", "w1", now - 3),
            session("working", "w2", now - 4),
            session("working", "w3", now - 5),
            session("working", "w4", now - 6),
            session("working", "w5", now - 7),
            session("waiting", "y1", now - 8),
            session("waiting", "y2", now - 9),
            session("ended", "e1", now - 10),
            q_unclaimed,
        ];
        let all = rows([&b], Offset(0), &Default::default());
        let m = menu(&parts(&all, now));
        let attn: Vec<_> = m
            .rows
            .iter()
            .filter(|r| r.section == MenuSection::Attention)
            .collect();
        let active: Vec<_> = m
            .rows
            .iter()
            .filter(|r| r.section == MenuSection::Active)
            .collect();
        let waiting: Vec<_> = m
            .rows
            .iter()
            .filter(|r| r.section == MenuSection::Waiting)
            .collect();
        let quiet: Vec<_> = m
            .rows
            .iter()
            .filter(|r| r.section == MenuSection::Quiet)
            .collect();
        assert_eq!(attn.len(), 2);
        assert!(attn[0].detail.starts_with("Stopped"));
        assert!(attn[1].detail.starts_with("Quiet since"));
        assert_eq!(
            attn[0].continue_action,
            Some(MenuAction::ContinueWork("s1".into()))
        );
        // All 5 working sessions, the 2 that wait and the quiet one that holds no work.
        assert_eq!(active.len(), 5);
        let latest = active[0].context.as_ref().unwrap();
        assert_eq!(age(latest.last_event_at, Millis(now)), "now");
        assert_eq!(age(latest.last_event_at, Millis(now + 120_000)), "2m");
        assert_eq!(active[0].action, MenuAction::OpenWork("w1".into()));
        assert!(latest.reason.is_none());
        assert_eq!(waiting.len(), 2);
        assert_eq!(quiet.len(), 1);
        // The order of Sessions: Needs you, Your turn, Working, Quiet.
        let order: Vec<MenuSection> = m
            .rows
            .iter()
            .map(|r| r.section)
            .filter(|s| !matches!(s, MenuSection::Info | MenuSection::Footer))
            .collect::<Vec<_>>()
            .chunk_by(|a, b| a == b)
            .map(|c| c[0])
            .collect();
        assert_eq!(
            order,
            [
                MenuSection::Headline,
                MenuSection::Attention,
                MenuSection::Waiting,
                MenuSection::Active,
                MenuSection::Quiet
            ]
        );
        assert_eq!(m.rows[0].text, "2 sessions need you");
        assert!(waiting.iter().all(|r| r.continue_action.is_none()));
        assert!(m.rows.iter().any(|r| r.text == "1 ended today"));
        assert!(m.rows.iter().any(|r| r.text == "History"));
        assert_eq!(m.badge, 2);
        assert_eq!(m.rows[1].action, MenuAction::OpenWork("s1".into()));
    }

    #[test]
    fn the_update_rows_go_above_quit() {
        let rows = vec![line(
            "rondun 0.1.3 is ready".into(),
            MenuSection::Footer,
            MenuAction::OpenSettings,
            true,
        )];
        let m = with_update(menu(&MenuParts::default()), rows);
        let n = m.rows.len();
        assert_eq!(m.rows[n - 2].text, "rondun 0.1.3 is ready");
        assert_eq!(m.rows[n - 1].action, MenuAction::Quit);
    }

    #[test]
    fn the_first_line_says_what_the_number_counts() {
        assert_eq!(headline(0, 0), None);
        assert_eq!(headline(1, 0).unwrap(), "1 session needs you");
        assert_eq!(headline(3, 0).unwrap(), "3 sessions need you");
        assert_eq!(headline(0, 1).unwrap(), "1 project file needs you");
        assert_eq!(
            headline(2, 1).unwrap(),
            "2 sessions and 1 project file need you"
        );
        let m = menu(&MenuParts {
            needs: (2, 1),
            files_need_you: true,
            ..MenuParts::default()
        });
        assert_eq!(m.badge, 3);
        assert_eq!(m.rows[0].text, "2 sessions and 1 project file need you");
    }

    #[test]
    fn an_empty_day_says_so() {
        let m = menu(&MenuParts::default());
        assert_eq!(m.rows[0].text, "No agent is working");
        assert_eq!(m.badge, 0);
    }

    /// A menu of working sessions, newest first, each as (project, session).
    fn working(sessions: &[(&str, &str)], at: i64) -> Menu {
        let mut b: Board = serde_json::from_value(testkit::example("board")).unwrap();
        b.sessions = Vec::new();
        let mut parts = MenuParts::default();
        for (i, (project, id)) in sessions.iter().enumerate() {
            b.repository.id = RepositoryId::new(format!("repo-{project}"));
            b.repository.name = (*project).to_owned();
            b.sessions = vec![session("working", id, at - i as i64)];
            let row = rows([&b], Offset(0), &Default::default()).remove(0);
            parts.entries.push(Entry::of_session(row, None));
        }
        menu(&parts)
    }

    fn ids(m: &Menu) -> Vec<&str> {
        m.rows.iter().filter_map(MenuRow::session).collect()
    }

    fn projects(m: &Menu) -> Vec<&str> {
        m.projects.iter().map(|p| p.name.as_str()).collect()
    }

    #[test]
    fn an_open_menu_keeps_its_order_whichever_session_is_newest() {
        let drawn = working(&[("alpha", "a1"), ("alpha", "a2"), ("beta", "b1")], 5_000);
        // Beta gets the newest event, a session of gamma starts, and a1 goes away.
        let next = working(&[("beta", "b1"), ("gamma", "c1"), ("alpha", "a2")], 9_000);
        assert_eq!(projects(&next), ["beta", "gamma", "alpha"]);
        let kept = next.in_order_of(&drawn);
        assert_eq!(projects(&kept), ["alpha", "beta", "gamma"]);
        assert_eq!(ids(&kept), ["a2", "b1", "c1"]);
        // The app's own lines stay as they are.
        let lines = |m: &Menu| {
            let lines = m.rows.iter().filter(|r| r.context.is_none());
            lines.map(|r| r.text.clone()).collect::<Vec<_>>()
        };
        assert_eq!(lines(&kept), lines(&drawn));
    }

    #[test]
    fn a_newer_event_alone_changes_only_an_age() {
        let one = working(&[("alpha", "a1"), ("beta", "b1")], 5_000);
        let later = working(&[("alpha", "a1"), ("beta", "b1")], 9_000);
        assert_ne!(one, later);
        assert!(one.differs_only_in_ages(&later));
        assert!(!one.differs_only_in_ages(&working(&[("alpha", "a1")], 5_000)));
    }

    #[test]
    fn the_view_is_what_the_person_chose_and_nothing_else() {
        let project = |id: &str, open| ViewChange::Project {
            id: id.into(),
            open,
        };
        let mut v = MenuView::default();
        assert!(v.is_open("alpha") && v.is_open("never seen"));
        v.change(project("alpha", false), None);
        // The same click again, on a view that wasn't redrawn yet.
        v.change(project("alpha", false), None);
        v.change(ViewChange::List(WorkingList::Recent), None);
        v.change(ViewChange::Turn { open: false }, None);
        assert!(!v.is_open("alpha") && v.is_open("beta"));
        assert_eq!((v.list, v.turn_closed), (WorkingList::Recent, true));
        assert_eq!(MenuView::read(v.text().as_bytes()), v);
        v.change(project("alpha", true), None);
        v.change(ViewChange::Turn { open: true }, None);
        v.change(ViewChange::List(WorkingList::Projects), None);
        assert_eq!(v, MenuView::default());
    }

    #[test]
    fn a_change_forgets_the_projects_that_are_gone_once_the_core_has_said() {
        let mut v = MenuView::default();
        let close = |id: &str| ViewChange::Project {
            id: id.into(),
            open: false,
        };
        v.change(close("gone"), None);
        v.change(close("alpha"), None);
        assert!(!v.is_open("gone"));
        let known = BTreeSet::from(["alpha".to_owned(), "beta".to_owned()]);
        v.change(close("beta"), Some(&known));
        assert_eq!(v.closed, known);
    }

    #[test]
    fn a_view_that_cannot_be_read_is_the_first_runs() {
        for text in ["", "{", "[]", r#"{"list":"later"}"#] {
            assert_eq!(MenuView::read(text.as_bytes()), MenuView::default());
        }
        // One field is enough; the others are a first run's.
        let v = MenuView::read(br#"{"closed":["p1"],"new":1}"#);
        assert!(!v.is_open("p1"));
        assert_eq!(v.list, WorkingList::Projects);
    }
}
