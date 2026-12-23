//! The menu of the menu bar item or tray icon, built from the entries of the Sessions screen
//! (desktop/experience.md, sections 6 and 10, "Menu bar menu"). `desktop-native` draws these rows
//! as they are and decides nothing.

use std::collections::BTreeMap;

use api::SessionId;
use hot_ui::HotValue;
use rules::ClosedList;
use rules::Millis;
use rules::attention::Card;

use crate::app::AppModel;
use crate::clock::{Offset, day};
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
    /// A line that only informs.
    None,
}

/// Which visual section of the menu bar popover a row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue)]
pub enum MenuSection {
    /// "2 sessions need you", the first line: what the number beside the icon counts.
    Headline,
    /// The Sessions screen's Needs you: a session to continue or take over, a plan to approve,
    /// project files. Everything the number counts is here.
    Attention,
    /// The Sessions screen's Your turn: the session waits for the person's next message. Not in
    /// the number.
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

/// Structured session context for the popover. Keep the full detail for tooltips.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct MenuSession {
    pub project: String,
    pub person: Option<String>,
    pub age: String,
    pub reason: Option<String>,
}

/// One row of the menu.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct MenuRow {
    /// One line: "state · title" (Windows and dbusmenu rows have one line).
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
    /// Optional remote/cloud/teammate tag such as `"Cloud"` or `"@ana"`.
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
}

fn work_row(e: &Entry, r: &Row, section: MenuSection, parts: &MenuParts, now: Millis) -> MenuRow {
    let place = if r.project == r.repo_name {
        format!("{} · {}", r.tool, r.project)
    } else {
        format!("{} · {} / {}", r.tool, r.project, r.repo_name)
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
            project: r.project.clone(),
            person: r.person.clone(),
            age: if now - r.last_event_at < Millis(60_000) {
                "now".into()
            } else {
                r.short_since(now)
            },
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
        };
        with_update(menu(&parts, now), self.update.props().menu_rows())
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
pub fn menu(parts: &MenuParts, now: Millis) -> Menu {
    let mut out = Vec::new();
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
            (
                "Open Projects to resolve conflicts or folder issues",
                MenuAction::OpenFiles,
            )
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
            if let Some(r) = &e.row {
                out.push(work_row(e, r, section, parts, now));
            }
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
        let m = menu(&parts(&all, now), Millis(now));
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
        assert_eq!(latest.age, "now");
        assert_eq!(active[0].action, MenuAction::OpenWork("w1".into()));
        assert!(latest.reason.is_none());
        let later = menu(&parts(&all, now), Millis(now + 120_000));
        let aged = later
            .rows
            .iter()
            .find(|r| r.action == active[0].action)
            .unwrap();
        assert_eq!(aged.context.as_ref().unwrap().age, "2m");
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
        let m = with_update(menu(&MenuParts::default(), Millis(0)), rows);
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
        let m = menu(
            &MenuParts {
                needs: (2, 1),
                files_need_you: true,
                ..MenuParts::default()
            },
            Millis(0),
        );
        assert_eq!(m.badge, 3);
        assert_eq!(m.rows[0].text, "2 sessions and 1 project file need you");
    }

    #[test]
    fn an_empty_day_says_so() {
        let m = menu(&MenuParts::default(), Millis(0));
        assert_eq!(m.rows[0].text, "No agent is working");
        assert_eq!(m.badge, 0);
    }
}
