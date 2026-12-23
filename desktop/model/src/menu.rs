//! The menu of the menu bar item or tray icon, built from the same rows as Now
//! (desktop/experience.md, sections 6 and 10, "Menu bar menu"). `desktop-native` draws these rows
//! as they are and decides nothing.

use hot_ui::HotValue;
use rules::Millis;

use crate::clock::{Offset, day};
use crate::now::{Group, Row};
use crate::style::Tone;

/// At most this many working rows; the rest are one "N more working…" line.
pub const MAX_WORKING: usize = 3;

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
    /// "2 sessions need you", the first line. The macOS popover says it with its Needs you
    /// heading and does not draw this line.
    Headline,
    Attention,
    /// Your turn: the session waits for the person's next message.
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

fn work_row(
    r: &Row,
    now: Millis,
    section: MenuSection,
    plan_badge: Option<String>,
    provenance: Option<String>,
) -> MenuRow {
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
    let continue_action = (section == MenuSection::Attention && r.can_continue())
        .then(|| MenuAction::ContinueWork(r.session.0.clone()));
    MenuRow {
        text: r.title.clone(),
        context: Some(MenuSession {
            project: r.project.clone(),
            reason: (section == MenuSection::Attention).then(|| r.style.word.clone()),
            person: r.person.clone(),
            age: if now - r.last_event_at < Millis(60_000) {
                "now".into()
            } else {
                r.short_since(now)
            },
        }),
        detail: if section == MenuSection::Attention {
            format!("{} · {detail}", r.style.word)
        } else {
            detail
        },
        tone: Some(r.style.tone),
        agent: Some(r.session_view.agent.as_str().to_owned()),
        plan_badge,
        provenance,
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

/// The busy-day rule: everything that needs you; at most three that work, then "N more
/// working…"; one line for those that wait for the next message; "N ended today"; History.
/// `rows` are every row (Now and History); `badge` is the core's count.
/// The menu without its Continue buttons (a pilot's baseline week).
pub fn without_continue(mut m: Menu) -> Menu {
    for r in &mut m.rows {
        r.continue_action = None;
    }
    m
}

pub fn menu(rows: &[Row], badge: u32, now: Millis, offset: Offset) -> Menu {
    menu_with_files(rows, badge, now, offset, false)
}

/// The menu, with one line on top when project files need a decision.
pub fn menu_with_files(
    rows: &[Row],
    badge: u32,
    now: Millis,
    offset: Offset,
    files_need_you: bool,
) -> Menu {
    let sessions = rows.iter().filter(|r| r.group == Group::NeedsYou).count() as u32;
    let mut m = menu_rich(
        rows,
        (sessions, 0),
        now,
        offset,
        files_need_you,
        None,
        Vec::new(),
        &std::collections::BTreeMap::new(),
        &std::collections::BTreeMap::new(),
    );
    m.badge = badge;
    m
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

/// The full menu with workspace header, provider strip, provenance tags, and per-session plan
/// badges for the macOS popover (while remaining a clean flat list on Linux and Windows).
/// `needs`: what Sessions' Needs you group holds, sessions (plans to approve among them) and
/// project files; their sum is the number beside the icon.
#[allow(clippy::too_many_arguments)]
pub fn menu_rich(
    rows: &[Row],
    needs: (u32, u32),
    now: Millis,
    offset: Offset,
    files_need_you: bool,
    active_team: Option<String>,
    providers: Vec<MenuProvider>,
    plan_badges: &std::collections::BTreeMap<api::SessionId, String>,
    provenances: &std::collections::BTreeMap<api::SessionId, String>,
) -> Menu {
    let mut out = Vec::new();
    if let Some(text) = headline(needs.0, needs.1) {
        out.push(line(
            text,
            MenuSection::Headline,
            MenuAction::OpenNow,
            false,
        ));
    }
    if files_need_you {
        out.push(MenuRow {
            text: "Project files need you".into(),
            detail: "Open Projects to resolve conflicts or folder issues".into(),
            tone: Some(Tone::Warn),
            agent: None,
            plan_badge: None,
            context: None,
            provenance: None,
            continue_action: None,
            section: MenuSection::Attention,
            action: MenuAction::OpenFiles,
            separated: false,
        });
    }
    let mut by_time: Vec<&Row> = rows.iter().collect();
    by_time.sort_by_key(|r| std::cmp::Reverse(r.last_event_at));
    for r in by_time
        .iter()
        .filter(|r| r.group == Group::NeedsYou || r.group == Group::Other)
    {
        out.push(work_row(
            r,
            now,
            MenuSection::Attention,
            plan_badges.get(&r.session).cloned(),
            provenances.get(&r.session).cloned(),
        ));
    }
    // The order of the Sessions screen: Your turn, Working, Their turn, Quiet.
    for (group, section) in [
        (Group::YourTurn, MenuSection::Waiting),
        (Group::Working, MenuSection::Active),
        (Group::TheirTurn, MenuSection::TheirTurn),
        (Group::Quiet, MenuSection::Quiet),
    ] {
        for r in by_time.iter().filter(|r| r.group == group) {
            out.push(work_row(
                r,
                now,
                section,
                plan_badges.get(&r.session).cloned(),
                provenances.get(&r.session).cloned(),
            ));
        }
    }
    if out
        .iter()
        .all(|r| r.action == MenuAction::OpenFiles || r.section == MenuSection::Headline)
    {
        out.push(line(
            "No agent is working".into(),
            MenuSection::Info,
            MenuAction::None,
            false,
        ));
    }
    let today = day(now, offset);
    let ended = rows
        .iter()
        .filter(|r| r.group == Group::Ended)
        .filter(|r| day(r.ended_at.unwrap_or(r.last_event_at), offset) == today)
        .count();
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
        badge: needs.0 + needs.1,
        active_team,
        providers,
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
        let m = menu(&all, 2, Millis(now), Offset(0));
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
        let later = menu(&all, 2, Millis(now + 120_000), Offset(0));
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
        let m = with_update(menu(&[], 0, Millis(0), Offset(0)), rows);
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
        let m = menu_rich(
            &[],
            (2, 1),
            Millis(0),
            Offset(0),
            true,
            None,
            Vec::new(),
            &Default::default(),
            &Default::default(),
        );
        assert_eq!(m.badge, 3);
        assert_eq!(m.rows[0].text, "2 sessions and 1 project file need you");
    }

    #[test]
    fn an_empty_day_says_so() {
        let m = menu(&[], 0, Millis(0), Offset(0));
        assert_eq!(m.rows[0].text, "No agent is working");
        assert_eq!(m.badge, 0);
    }
}
