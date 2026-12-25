//! Plans: their groups, rows and header, how they stand to each other, and the change of a plan's
//! order.

use super::*;
use crate::files::FileOrder;
use crate::plans::{PlansOrder, PlansProps};
use crate::props::Action;
use serde_json::{Value, json};

const REPO: &str = "0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a60";

pub(super) fn project(id: &str, name: &str, repos: &[&str], team: Option<&str>) -> Value {
    let mut p = testkit::example("local.project.ok");
    p.as_object_mut().unwrap().remove("server_time");
    p["project"] = json!({"id": id, "name": name});
    p["folder"] = format!("/Users/ana/rondun/projects/{name}").into();
    p["team"] = team.into();
    p["home"] = if team.is_some() { "team" } else { "machine" }.into();
    p["repositories"] = repos
        .iter()
        .map(|r| json!({"id": r, "name": format!("repo-{r}"), "home": "team"}))
        .collect();
    p["stopped"] = Value::Null;
    p
}

/// A plan as the core sends it, the older the higher `n`.
fn plan(n: i64, path: &str, title: &str, steps: (u32, u32, u32), session: Option<&str>) -> Value {
    json!({
        "project": {"id": "p1", "name": "shop"},
        "file": format!("f{n}"),
        "path": path,
        "title": title,
        "visibility": if path.starts_with("personal/") { "personal" } else { "team" },
        "summary": {
            "done": steps.0, "in_progress": steps.1, "pending": steps.2, "dropped": 0,
            "current_step": (steps.1 > 0).then(|| format!("Step {}", steps.0 + 1)),
        },
        "session": session,
        "agents": [],
        "changed_at": T0.0 - n * 60_000,
    })
}

fn with(mut plan: Value, more: Value) -> Value {
    let more = more.as_object().unwrap().clone();
    plan.as_object_mut().unwrap().extend(more);
    plan
}

/// A model whose core lists these sessions, projects and plans.
pub(super) fn listing(words: &[(&str, &str)], projects: &[Value], plans: &[Value]) -> AppModel {
    let mut m = connected(words);
    let out = m.update(Msg::FilesChanged {
        project: api::ProjectId::new("any"),
        now: T0,
    });
    let list = json!({"server_time": T0.0, "projects": projects});
    answer(&mut m, &ask_for(&out, "/local/projects"), list);
    m.update(Msg::Show {
        section: Section::Plans,
        now: T0,
    });
    read(&mut m, plans);
    m
}

/// The plans are read again, and are these.
fn read(m: &mut AppModel, plans: &[Value]) {
    let mut out = Vec::new();
    m.read_plans(&mut out, T0);
    let list = json!({"server_time": T0.0, "plans": plans});
    answer(m, &ask_for(&out, "/local/plans"), list);
}

/// A list as it is drawn: the line above it, its groups with their words, and each row with
/// the lines under it.
fn drawn(p: &PlansProps) -> String {
    let mut out = format!("{}\n", p.header.sentences[0]);
    if let Some(b) = &p.header.can_start {
        out += &format!("[{}] -> {}\n", b.label, b.file);
    }
    for g in &p.groups {
        let agent = g.agent.as_deref().map(|a| format!(" [{a}]"));
        let words = g.words.iter().map(|w| w.text.as_str());
        let words: String = [" "].into_iter().chain(words).collect();
        let count = g.count.map(|n| format!(" {n}")).unwrap_or_default();
        out += &format!(
            "{}{}{count}{}\n",
            g.title,
            agent.unwrap_or_default(),
            if words == " " { "" } else { &words }
        );
        out.extend(g.rows.iter().map(row_drawn));
    }
    out
}

pub(super) fn text(pieces: &[crate::plans::PieceProps]) -> String {
    pieces.iter().map(|p| p.text.as_str()).collect()
}

fn row_drawn(r: &crate::plans::PlanRowProps) -> String {
    let tags = [
        r.session_style.as_ref().map(|s| s.word.clone()),
        r.provenance.clone(),
        Some(r.visibility.clone()).filter(|v| !v.is_empty()),
    ];
    let tags: String = tags
        .into_iter()
        .flatten()
        .map(|t| format!(" [{t}]"))
        .collect();
    let bar = r
        .progress
        .as_ref()
        .map(|p| format!("{}/{}", p.done, p.total));
    let button = match &r.button {
        Some(b) if b.primary => format!("Continue ({:?})", b.agent),
        Some(b) => format!("{} ({})", b.label, b.spoken),
        None => "-".into(),
    };
    let mut out = format!(
        "  {}{tags} | {} {:?} {} | {} | {} | {button}\n",
        r.title,
        r.project,
        r.handed_to,
        text(&r.sentence),
        bar.unwrap_or_default(),
        r.when,
    );
    for u in &r.under {
        let arrow = if u.arrow { "-> " } else { "" };
        out += &format!("    {arrow}{}\n", text(&u.words));
    }
    out
}

/// Plans of every kind without a line about order.
fn without_order() -> AppModel {
    let turn = |s: &str, agent: &str| json!({"session": s, "agent": agent, "at": T0.0 - 9_000});
    let notes = json!({"project": {"id": "p2", "name": "notes"}});
    let codex = json!({"agents": ["codex"]});
    let words = [
        ("stopped", "stopped"),
        ("working", "working"),
        ("quiet", "quiet"),
        ("waiting", "waiting"),
        ("ended", "ended"),
        ("quiet", "unknown"),
    ];
    let plans = [
        with(
            plan(
                1,
                "plans/checkout.md",
                "Checkout fails when the cart is empty",
                (3, 1, 2),
                Some("stopped"),
            ),
            json!({"agents": ["claude-code"]}),
        ),
        plan(
            2,
            "personal/plans/card.md",
            "Pay with a card",
            (0, 0, 0),
            None,
        ),
        with(
            plan(
                3,
                "plans/order-online.md",
                "shop: order online",
                (2, 1, 3),
                Some("working"),
            ),
            json!({"turns": [turn("a", "claude-code"), turn("working", "codex")]}),
        ),
        with(
            plan(
                4,
                "plans/mail.md",
                "Send a mail when the order is ready",
                (0, 0, 4),
                None,
            ),
            codex.clone(),
        ),
        plan(
            5,
            "plans/till.md",
            "The till on the Mac",
            (4, 0, 3),
            Some("quiet"),
        ),
        with(
            plan(
                6,
                "plans/menu.md",
                "Move the menu out of the page",
                (5, 0, 0),
                Some("waiting"),
            ),
            codex.clone(),
        ),
        with(
            plan(7, "plans/ideas.md", "Ideas", (0, 0, 0), Some("waiting")),
            notes.clone(),
        ),
        plan(
            8,
            "plans/prices.md",
            "Move the prices to one table",
            (1, 1, 2),
            Some("gone"),
        ),
        with(
            plan(
                9,
                "plans/words.md",
                "Words for the empty pages",
                (0, 0, 3),
                Some("ended"),
            ),
            notes,
        ),
        plan(
            10,
            "plans/labels.md",
            "Labels on the shelves",
            (0, 0, 2),
            Some("unknown"),
        ),
    ];
    let mut m = listing(
        &words,
        &[
            project("p1", "shop", &[REPO], None),
            project("p2", "notes", &[], None),
        ],
        &plans,
    );
    let repo = m.boards.keys().next().unwrap().clone();
    let board = m.boards.get_mut(&repo).and_then(Load::data_mut).unwrap();
    board.sessions[5].word = testkit::core::unknown("dreaming");
    m
}

/// What `without_order` looked like before plans had an order, by status.
const BEFORE: &str = r#"10 plans · 2 need you · 3 in progress
Needs you 2
  Checkout fails when the cart is empty [Stopped: usage limit] | shop [] Claude Code · Now: Step 4 | 3/6 | 11:59 | Continue (Some("claude-code"))
  The till on the Mac [Quiet since 11:29] | shop [] Written by hand | 4/7 | 11:55 | Continue (None)
In progress 3
  shop: order online [Working] | shop ["codex"] Claude Code, then Codex · Now: Step 3 | 2/6 | 11:57 | -
  Ideas [Your turn] | notes [] Written by hand |  | 11:53 | -
  Move the prices to one table | shop [] Written by hand · Now: Step 2 | 1/4 | 11:52 | Start (Start Move the prices to one table with Claude Code)
Not started 4
  Pay with a card [Only you] | shop [] Written by hand |  | 11:58 | Start (Start Pay with a card with Claude Code)
  Send a mail when the order is ready | shop [] Codex | 0/4 | 11:56 | Start (Start Send a mail when the order is ready with Claude Code)
  Words for the empty pages | notes [] Written by hand | 0/3 | 11:51 | Start (Start Words for the empty pages with Claude Code)
  Labels on the shelves [dreaming] | shop [] Written by hand | 0/2 | 11:50 | -
Done 1
  Move the menu out of the page | shop [] Codex | 5/5 | 11:54 | -
"#;

/// The titles of its groups by tool and by project, with the plans in each.
const BEFORE_BY: &str = "\
Claude Code: Checkout fails when the cart is empty, shop: order online
Codex: Send a mail when the order is ready, Move the menu out of the page
Written by hand: Pay with a card, The till on the Mac, Ideas, Move the prices to one table, \
Words for the empty pages, Labels on the shelves
notes: Ideas, Words for the empty pages
shop: Checkout fails when the cart is empty, Pay with a card, shop: order online, \
Send a mail when the order is ready, The till on the Mac, Move the menu out of the page, \
Move the prices to one table, Labels on the shelves
";

/// What changed for everybody, also without an order.
const CHANGED: [(&str, &str); 4] = [
    ("shop: order online", "Order online"),
    ("Written by hand · Now:", "Now:"),
    // Nobody else can read this workspace.
    (" [Only you]", ""),
    // It has begun and nobody works on it.
    (
        "Start (Start Move the prices to one table with Claude Code)",
        "Continue (Continue Move the prices to one table in a new Claude Code session)",
    ),
];

#[test]
fn without_an_order_the_list_is_what_it_was_but_for_four_changes() {
    let changed = |before: &str| {
        let changes = CHANGED.iter();
        changes.fold(before.to_owned(), |t, (old, new)| t.replace(old, new))
    };
    let mut m = without_order();
    let p = m.plans_props(T0);
    assert_eq!(drawn(&p), changed(BEFORE));
    // One line, which is cut where there is no room, and no word behind a title.
    assert_eq!(p.header.sentences.len(), 1);
    assert!(p.header.can_start.is_none());
    let mut by = String::new();
    for order in [PlansOrder::ByProvider, PlansOrder::ByProject] {
        m.update(Msg::SetPlansOrder(order));
        let p = m.plans_props(T0);
        assert_eq!(
            p.header.sentences,
            ["10 plans · 2 need you · 3 in progress"]
        );
        for g in &p.groups {
            assert_eq!((g.count, g.words.len()), (Some(g.rows.len()), 0));
            let titles: Vec<&str> = g.rows.iter().map(|r| r.title.as_str()).collect();
            by += &format!("{}: {}\n", g.title, titles.join(", "));
        }
        // The same rows as by status, only elsewhere.
        let rows = |p: &PlansProps| {
            let rows = p.groups.iter().flat_map(|g| &g.rows).map(row_drawn);
            rows.collect::<std::collections::BTreeSet<_>>()
        };
        let here = rows(&p);
        m.update(Msg::SetPlansOrder(PlansOrder::ByStatus));
        assert_eq!(here, rows(&m.plans_props(T0)));
    }
    assert_eq!(by, changed(BEFORE_BY));
    m.update(Msg::SetPlansSearch("the".into()));
    let p = m.plans_props(T0);
    assert_eq!(p.header.sentences, ["7 plans · 2 need you · 1 in progress"]);
}

const FOLDER: &str = "/Users/ana/rondun/projects/shop";

/// Ana, signed in, in one team.
pub(super) fn ana(alone: bool) -> api::local::AccountAnswer {
    let mut me = testkit::example("me");
    me["person"]["name"] = "Ana Ruiz".into();
    me["teams"][0]["id"] = "t1".into();
    me["teams"][0]["is_personal"] = alone.into();
    me["teams"].as_array_mut().unwrap().truncate(1);
    api::local::AccountAnswer::SignedIn {
        server: "https://api.example.com".into(),
        me: serde_json::from_value(me).unwrap(),
    }
}

/// A plan with these lines about its order.
fn says(plan: Value, lines: &[&str]) -> Value {
    with(
        plan,
        json!({"order": {"lines": lines, "folder": FOLDER, "saved_by_session": false}}),
    )
}

/// The shop: the mail waits for the order, the question for the mail, and the launch has two
/// parts, one of which somebody works on.
fn the_shop() -> Vec<Value> {
    vec![
        says(
            plan(
                1,
                "plans/order-online.md",
                "shop: order online",
                (2, 1, 3),
                None,
            ),
            &[],
        ),
        says(
            plan(
                2,
                "plans/mail.md",
                "Send a mail when the order is ready",
                (0, 0, 4),
                None,
            ),
            &["Waits for: plans/order-online.md"],
        ),
        says(
            plan(3, "plans/ask.md", "Ask how it tasted", (0, 0, 2), None),
            &["Waits for: plans/mail.md"],
        ),
        says(
            plan(4, "plans/launch.md", "Spring launch", (0, 0, 0), None),
            &[],
        ),
        says(
            plan(
                5,
                "plans/launch-home.md",
                "Spring launch: the home page",
                (1, 0, 3),
                Some("working"),
            ),
            &["Part of: plans/launch.md"],
        ),
        says(
            plan(
                6,
                "plans/launch-mail.md",
                "Spring launch: the mail to customers",
                (0, 0, 2),
                None,
            ),
            &["Part of: plans/launch.md"],
        ),
        says(
            plan(
                7,
                "plans/hours.md",
                "Opening hours on holidays",
                (0, 0, 2),
                None,
            ),
            &["Waits for: plans/till.md"],
        ),
        says(
            plan(8, "plans/till.md", "The till on the Mac", (3, 0, 0), None),
            &[],
        ),
    ]
}

fn shop() -> [Value; 1] {
    [project("p1", "shop", &[REPO], None)]
}

fn shop_with(plans: &[Value]) -> AppModel {
    listing(&[("working", "working")], &shop(), plans)
}

#[test]
fn with_an_order_the_plans_stand_in_six_groups() {
    let m = shop_with(&the_shop());
    let p = m.plans_props(T0);
    assert_eq!(
        drawn(&p),
        r#"6 plans · 2 in progress
[2 can start] -> f6
In progress 2 Neither waits for the other.
  Order online | shop [] Now: Step 3 | 2/6 | 11:59 | Continue (Continue Order online in a new Claude Code session)
    -> After this: Send a mail when the order is ready, then 1 more
  Spring launch [Working] | shop [] Written by hand |  | 11:56 | -
    Parts: The home page (worked on now), The mail to customers (can start)
Can start 2 Neither waits for the other.
  Spring launch: the mail to customers | shop [] Part of Spring launch | 0/2 | 11:54 | Start (Start Spring launch: the mail to customers with Claude Code)
  Opening hours on holidays | shop [] The till on the Mac is done | 0/2 | 11:53 | Start (Start Opening hours on holidays with Claude Code)
Waits 2
  Send a mail when the order is ready | shop [] Waits for Order online, 2 of 6 done | 0/4 | 11:58 | -
  Ask how it tasted | shop [] Waits for Send a mail when the order is ready | 0/2 | 11:57 | -
Done 1
  The till on the Mac | shop [] Written by hand | 3/3 | 11:52 | -
"#
    );
    // What has no room is left out whole, and the button never.
    assert_eq!(
        p.header.sentences,
        ["6 plans · 2 in progress", "2 in progress", ""]
    );
    let button = p.header.can_start.as_ref().unwrap();
    assert_eq!(button.spoken, "2 can start. Go to them.");
    assert_eq!(
        p.groups[1].spoken,
        "Can start, 2 plans. Neither waits for the other."
    );
    let row = |title: &str| {
        let mut rows = p.groups.iter().flat_map(|g| &g.rows);
        rows.find(|r| r.title == title).unwrap().clone()
    };
    assert_eq!(
        row("Order online").spoken,
        "In progress. Order online. 2 of 6 steps done. Now: Step 3. After this: Send a mail when \
         the order is ready, then 1 more. Project shop."
    );
    assert_eq!(
        row("Spring launch").spoken,
        "In progress. Spring launch. Working. Written by hand. Parts: The home page (worked on \
         now), The mail to customers (can start). Project shop."
    );
    // A sentence about order wraps; the other one is cut, and a narrow list says it otherwise.
    let (mail, order) = (
        row("Send a mail when the order is ready"),
        row("Order online"),
    );
    assert_eq!((mail.wraps, mail.narrow), (true, None));
    assert_eq!(
        (order.wraps, order.narrow.as_deref()),
        (false, Some("2 of 6 done · Now: Step 3"))
    );
    let name = &mail.sentence[1];
    assert_eq!((name.text.as_str(), name.name), ("Order online", true));
    // A press leads to the plan among the others, also when a session works on it.
    let mut plans = the_shop();
    plans[0]["session"] = "working".into();
    let p = shop_with(&plans).plans_props(T0);
    assert_eq!(
        p.groups[0].rows[0].open,
        Action::OpenPlanFile("p1".into(), "f1".into())
    );
}

#[test]
fn by_tool_and_in_a_search_every_plan_has_a_row() {
    let mut m = shop_with(&the_shop());
    m.update(Msg::SetPlansOrder(PlansOrder::ByProject));
    let p = m.plans_props(T0);
    assert_eq!(p.groups.len(), 1);
    assert_eq!(p.groups[0].spoken, "shop, 8 plans.");
    assert_eq!(p.groups[0].rows.len(), 8);
    assert_eq!(p.header.sentences[0], "6 plans · 2 in progress");
    // The button leads to the first row shown that can start.
    assert_eq!(p.header.can_start.unwrap().file, "f6");
    m.update(Msg::SetPlansOrder(PlansOrder::ByStatus));
    m.update(Msg::SetPlansSearch("launch".into()));
    assert_eq!(
        drawn(&m.plans_props(T0)),
        r#"3 plans · 2 in progress
[1 can start] -> f6
In progress 2
  Spring launch [Working] | shop [] Written by hand |  | 11:56 | -
    Parts: The home page (worked on now), The mail to customers (can start)
  Spring launch: the home page [Working] | shop [] Written by hand | 1/4 | 11:55 | -
Can start 1
  Spring launch: the mail to customers | shop [] Part of Spring launch | 0/2 | 11:54 | Start (Start Spring launch: the mail to customers with Claude Code)
"#
    );
}

#[test]
fn a_project_without_an_order_stays_as_it_is_beside_one_with() {
    let notes = json!({"project": {"id": "p2", "name": "notes"}});
    let mut plans = the_shop();
    plans.push(with(
        plan(9, "plans/ideas.md", "Ideas", (0, 0, 3), None),
        notes.clone(),
    ));
    plans.push(with(
        plan(10, "plans/words.md", "Words", (1, 0, 3), Some("waiting")),
        notes,
    ));
    let m = listing(
        &[("waiting", "waiting"), ("working", "working")],
        &[shop()[0].clone(), project("p2", "notes", &[], None)],
        &plans,
    );
    let p = m.plans_props(T0);
    let g = p.groups.iter().find(|g| g.title == "Not started").unwrap();
    assert_eq!(
        text(&g.words),
        "No order written, so rondun can’t tell if it can start."
    );
    assert_eq!(g.rows[0].title, "Ideas");
    // Its session, as before.
    let words = p
        .groups
        .iter()
        .flat_map(|g| &g.rows)
        .find(|r| r.title == "Words");
    assert_eq!(words.unwrap().open, Action::OpenWork("waiting".into()));
}

#[test]
fn a_quiet_session_and_one_that_went_on_elsewhere_start_nothing_twice() {
    // A session that holds no work went quiet: its plan goes on in a new one.
    let begun = |n, session| {
        plan(
            n,
            &format!("plans/{n}.md"),
            "Labels",
            (1, 0, 2),
            Some(session),
        )
    };
    let mut m = listing(
        &[("quiet", "a"), ("stopped", "b")],
        &shop(),
        &[begun(1, "a"), begun(2, "b")],
    );
    let repo = m.boards.keys().next().unwrap().clone();
    let board = m.boards.get_mut(&repo).and_then(Load::data_mut).unwrap();
    board.sessions[0].item = None;
    let buttons = |m: &AppModel| -> Vec<Option<(String, bool)>> {
        let p = m.plans_props(T0);
        let rows = p.groups.into_iter().flat_map(|g| g.rows);
        rows.map(|r| r.button.map(|b| (b.label, b.primary)))
            .collect()
    };
    let button = |primary| Some(("Continue".to_owned(), primary));
    assert_eq!(buttons(&m), [button(true), button(false)]);
    // The core went away: the stopped one can't be continued from here now.
    m.update(Msg::Disconnected { now: T0 });
    assert_eq!(buttons(&m), [None, button(false)]);
}

#[test]
fn only_you_is_said_where_others_could_read_it() {
    let personal = [plan(
        1,
        "personal/plans/card.md",
        "Pay with a card",
        (0, 0, 2),
        None,
    )];
    let row = |team: Option<&str>, personal_team: bool| {
        let mut m = listing(&[], &[project("p1", "shop", &[], team)], &personal);
        account_read(&mut m, ana(personal_team));
        m.plans_props(T0).groups[0].rows[0].clone()
    };
    let shown = row(Some("t1"), false);
    assert_eq!(
        (shown.visibility.as_str(), shown.private),
        ("Only you", true)
    );
    assert!(
        shown.spoken.ends_with("Project shop. Only you."),
        "{}",
        shown.spoken
    );
    for alone in [row(None, false), row(Some("t1"), true)] {
        assert_eq!((alone.visibility.as_str(), alone.private), ("", true));
        assert!(alone.spoken.ends_with("Project shop."), "{}", alone.spoken);
    }
}

/// The project's tab after the row of a plan on the Plans screen was pressed.
fn opened(m: &mut AppModel, file: &str) -> crate::files::OpenProjectProps {
    press(m, Action::OpenPlanFile("p1".into(), file.into()));
    tab(m)
}

pub(super) fn press(m: &mut AppModel, action: Action) -> Vec<Out> {
    let msg = action.msg(m.now, || "id".into()).expect("a message");
    m.update(msg)
}

fn tab(m: &AppModel) -> crate::files::OpenProjectProps {
    let crate::props::ScreenProps::Files(p) = m.screen_props(T0) else {
        panic!("not Projects: {:?}", m.screen);
    };
    p.open.expect("an open project")
}

#[test]
fn the_tab_of_a_project_begins_with_its_order() {
    let mut m = shop_with(&the_shop());
    let p = opened(&mut m, "f2").plans;
    assert!(p.has_order && p.sort.is_none());
    let groups: Vec<&str> = p.groups.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(groups, ["In progress", "Can start", "Waits", "Done"]);
    assert_eq!(p.header.sentences[0], "6 plans · 2 in progress");
    // The same sentences and lines, the bar in the place of the step, and no buttons.
    let online = &p.groups[0].rows[0];
    assert!(online.sentence.is_empty() && online.progress.is_some());
    assert_eq!(online.under.len(), 1);
    assert_eq!(
        text(&p.groups[2].rows[0].sentence),
        "Waits for Order online, 2 of 6 done"
    );
    let rows = || p.groups.iter().flat_map(|g| &g.rows);
    assert!(rows().all(|r| r.button.is_none() && r.state.is_none()));
    assert_eq!(p.files.len(), 8, "Docs leaves the parts out too");

    // By name each plan has a row and says where it stands.
    press(&mut m, Action::SetFileOrder(FileOrder::Name));
    let p = tab(&m).plans;
    assert_eq!(p.sort, Some(FileOrder::Name));
    assert_eq!(p.groups.len(), 1);
    assert_eq!(p.groups[0].rows.len(), 8);
    assert_eq!(p.groups[0].rows[0].title, "Ask how it tasted");
    let state = p.groups[0].rows[0].state.clone().unwrap();
    assert_eq!((state.words.as_str(), state.note), ("Waits", None));
    press(&mut m, Action::ShowPlanOrder);
    assert_eq!(tab(&m).plans.sort, None);
}

#[test]
fn a_project_without_an_order_has_the_tab_it_had() {
    let mut m = without_order();
    let p = opened(&mut m, "f2").plans;
    assert!(!p.has_order);
    assert_eq!(p.sort, Some(FileOrder::Recent));
    assert_eq!(p.header.sentences, ["8 plans · 2 need you · 2 in progress"]);
    let states: Vec<String> = (p.groups[0].rows.iter())
        .map(|r| {
            let s = r.state.clone().unwrap();
            let bar = r
                .progress
                .as_ref()
                .map(|p| format!("{}/{}", p.done, p.total));
            format!("{} {}", s.words, bar.or(s.note).unwrap())
        })
        .collect();
    assert_eq!(
        states,
        [
            "Needs you 3/6",
            "Untracked No checklist",
            "In progress 2/6",
            "Not started 0/4",
            "Needs you 4/7",
            "Done 5/5",
            "In progress 1/4",
            "Not started 0/2"
        ]
    );
    let plan = p.opened.unwrap();
    assert!(plan.rows.is_empty(), "no box: {:?}", plan.rows);
}

/// The box as it is drawn: a name that leads to a plan stands with that plan's file.
fn boxed(p: &crate::plans::PlanOpenedProps) -> String {
    let words = |pieces: &[crate::plans::PieceProps]| -> String {
        let link = |p: &crate::plans::PieceProps| match &p.open {
            Some(Action::OpenPlanFile(_, file)) => format!("{}<{file}>", p.text),
            _ => p.text.clone(),
        };
        pieces.iter().map(link).collect()
    };
    let mut out = String::new();
    for row in &p.rows {
        out += &format!("{}\n", row.title.as_deref().unwrap_or("!"));
        for item in &row.items {
            out += &format!("  {}\n", words(&item.words));
            out.extend(item.under.iter().map(|u| format!("    {}\n", words(u))));
        }
        out.extend(row.says.iter().map(|s| format!("  ({})\n", words(s))));
    }
    out
}

#[test]
fn the_opened_plan_says_how_it_stands_and_leads_to_the_others() {
    let mut m = shop_with(&the_shop());
    let ask = opened(&mut m, "f3").plans.opened.unwrap();
    assert_eq!(ask.title, "Ask how it tasted");
    assert_eq!(ask.state.words, "Waits");
    assert!(ask.button.is_none());
    assert_eq!(
        boxed(&ask),
        "Waits for
  Send a mail when the order is ready<f2>
    Waits
    First Order online<f1>
"
    );
    assert_eq!(
        ask.rows[0].spoken,
        "Waits for. Send a mail when the order is ready. Waits. First Order online."
    );
    // A name opens that plan in the same place, and the way back stays.
    let home = opened(&mut m, "f5");
    assert_eq!(home.back.label, "← Plans");
    let home = home.plans.opened.unwrap();
    assert_eq!(home.title, "Spring launch: the home page");
    assert_eq!(home.state.words, "In progress");
    // A part without a row of its own is drawn under its whole.
    assert_eq!(
        (ask.row.as_deref(), home.row.as_deref()),
        (Some("f3"), Some("f4"))
    );
    assert_eq!(
        boxed(&home),
        "Beside it
  Order online<f1>
  (rondun can’t tell whether they change the same files.)
Part of
  Spring launch<f4>
"
    );
    // The full title stands on top, and Start where its row has it in the list.
    let mail = opened(&mut m, "f6").plans.opened.unwrap();
    let button = mail.button.expect("Start");
    assert_eq!(
        button.spoken,
        "Start Spring launch: the mail to customers with Claude Code"
    );
    let online = opened(&mut m, "f1").plans.opened.unwrap();
    assert_eq!(online.title, "shop: order online");
    assert_eq!(online.button.expect("Continue").label, "Continue");
}

/// Beside its state stands only what starts an agent. What ends a wait stands at that wait.
#[test]
fn a_button_that_ends_a_wait_is_in_the_box_alone() {
    let mut plans = the_shop();
    let card = plan(
        9,
        "personal/plans/card.md",
        "Pay with a card",
        (0, 0, 0),
        None,
    );
    plans.push(says(card, &["Waits for: the owner: buy the card reader"]));
    let shelf = plan(10, "plans/shelf.md", "Number the shelves", (0, 0, 4), None);
    plans.push(says(shelf, &["Waits for: plans/labels.md"]));
    let labels = plan(11, "plans/labels.md", "Print labels", (0, 0, 5), None);
    plans.push(says(labels, &["Waits for: plans/shelf.md"]));
    let mut m = shop_with(&plans);
    for (file, label) in [("f9", "I did it"), ("f10", "Do this first")] {
        let list = m.plans_props(T0).groups;
        let row = list.iter().flat_map(|g| &g.rows).find(|r| r.file == file);
        let in_list = row.and_then(|r| r.button.as_ref()).map(|b| &*b.label);
        assert_eq!(in_list, Some(label));
        let p = opened(&mut m, file).plans.opened.unwrap();
        assert_eq!(p.button, None);
        let in_box = p.rows[0].items[0].button.as_ref().map(|b| &*b.label);
        assert_eq!(in_box, Some(label));
        press(&mut m, Action::BackToPlans);
    }
}

#[test]
fn the_panel_leaves_out_the_lines_that_its_box_says() {
    let mut m = shop_with(&the_shop());
    let open = |m: &mut AppModel, text: &str| {
        let out = press(m, Action::OpenPlanFile("p1".into(), "f3".into()));
        let mut body = testkit::example("local.file_versions");
        body["text"] = text.into();
        body["size"] = text.len().into();
        answer(m, &ask_for(&out, "/content"), body);
        let p = tab(m);
        let whole = p.history.expect("the file").content.text;
        assert_eq!(whole.as_deref(), Some(text), "the full plan has them");
        p.plans.opened.expect("the plan").text
    };
    assert_eq!(
        open(
            &mut m,
            "# Ask\n\nWaits for: plans/mail.md\r\n  Part of: plans/launch/README.md\n\nOne question.\n\n\
             ## Later\n\nWaits for: plans/mail.md\n"
        )
        .as_deref(),
        Some("# Ask\n\n\nOne question.\n\n## Later\n\nWaits for: plans/mail.md\n")
    );
    let plain = "# Ask\n\nIt waits for: nobody.\n";
    assert_eq!(open(&mut m, plain).as_deref(), Some(plain));

    // A core that knows no order sends a plan without a box, so nothing is taken away.
    let mut plans = the_shop();
    plans[2].as_object_mut().unwrap().remove("order");
    read(&mut m, &plans);
    let text = "# Ask\n\nWaits for: plans/mail.md\n";
    assert_eq!(open(&mut m, text).as_deref(), Some(text));
}

#[test]
fn the_way_back_from_a_plan_leads_to_its_row() {
    let mut m = shop_with(&the_shop());
    assert_eq!(
        m.plans_props(T0).stop.as_deref(),
        Some("f1"),
        "the first row"
    );
    for back in [Action::BackToPlans, Action::DismissOverlay] {
        opened(&mut m, "f3");
        // On to another one, by its name in the box.
        let p = opened(&mut m, "f2");
        assert_eq!(p.back.action, Action::BackToPlans);
        assert_eq!(p.plans.stop.as_deref(), Some("f2"));
        press(&mut m, back);
        assert_eq!(m.screen, Screen::Section(Section::Plans));
        assert_eq!(m.plans_props(T0).stop.as_deref(), Some("f3"));
    }
    // A project opened from elsewhere leads to the projects, and Escape leaves it open.
    opened(&mut m, "f3");
    press(&mut m, Action::OpenProject("p1".into()));
    assert_eq!(tab(&m).back.label, "← Projects");
    press(&mut m, Action::DismissOverlay);
    assert_eq!(tab(&m).back.action, Action::ShowFiles);
}

#[test]
fn the_keys_go_from_plan_to_plan() {
    let mut m = shop_with(&the_shop());
    let stop = |m: &AppModel| m.plans_props(T0).stop.unwrap();
    let mut way = Vec::new();
    for down in [true, true, true, false] {
        press(&mut m, Action::StepPlan { down });
        way.push(stop(&m));
    }
    assert_eq!(way, ["f4", "f6", "f7", "f6"]);
    // The ends hold.
    press(&mut m, Action::PlanAt("f8".into()));
    press(&mut m, Action::StepPlan { down: true });
    assert_eq!(stop(&m), "f8");
    // A part that lost its row is under its whole, and a plan that is gone is nowhere.
    press(&mut m, Action::PlanAt("f5".into()));
    assert_eq!(stop(&m), "f4");
    press(&mut m, Action::PlanAt("gone".into()));
    assert_eq!(stop(&m), "f1");
}

const NOT_FREE: &str =
    "This plan is not free yet. The lines under its title say what it waits for.";

/// The core names the first open step of a plan that nobody has begun. Nothing goes on there.
#[test]
fn a_plan_that_nobody_has_begun_says_no_step_it_is_at() {
    let mut plan = plan(1, "plans/hours.md", "Opening hours", (0, 0, 2), None);
    plan["summary"]["current_step"] = "Ask the staff".into();
    let row = |plan: &Value| {
        let m = shop_with(std::slice::from_ref(plan));
        m.plans_props(T0).groups[0].rows[0].clone()
    };
    let not_begun = row(&plan);
    assert_eq!(text(&not_begun.sentence), "Written by hand");
    assert_eq!(not_begun.narrow.as_deref(), None);
    assert!(!not_begun.spoken.contains("Now"), "{}", not_begun.spoken);
    plan["agents"] = json!(["codex"]);
    assert_eq!(text(&row(&plan).sentence), "Codex");

    plan["summary"]["done"] = 1.into();
    let begun = row(&plan);
    assert_eq!(text(&begun.sentence), "Codex · Now: Ask the staff");
    let narrow = Some("1 of 3 done · Now: Ask the staff");
    assert_eq!(begun.narrow.as_deref(), narrow);
}

#[test]
fn whoever_starts_a_plan_that_waits_is_told_through_every_door() {
    let mut m = shop_with(&the_shop());
    let start = |m: &mut AppModel, path: &str, tool: Agent| {
        let out = press(
            m,
            Action::StartPlanWithProvider {
                project: "p1".into(),
                file_path: path.into(),
                provider: tool.as_str().into(),
            },
        );
        out.into_iter()
            .find_map(|o| match o {
                Out::OpenTerminal { command, .. } => Some(command),
                Out::Copy(prompt) => Some(prompt),
                _ => None,
            })
            .expect("a prompt")
    };
    for tool in [Agent::ClaudeCode, Agent::Codex, Agent::Antigravity] {
        let told = start(&mut m, "plans/mail.md", tool);
        assert!(told.contains(NOT_FREE), "{told}");
        // No title from a file, and nothing that Windows Terminal splits at.
        assert!(
            !told.contains("Order online") && !told.contains(';'),
            "{told}"
        );
        let free = start(&mut m, "plans/hours.md", tool);
        assert!(!free.contains(NOT_FREE), "{free}");
    }
    // A plan that has begun and still waits, and a part whose whole waits.
    let mut plans = the_shop();
    plans[1]["summary"]["done"] = 1.into();
    plans[3] = says(plans[3].clone(), &["Waits for: plans/order-online.md"]);
    read(&mut m, &plans);
    for path in ["plans/mail.md", "plans/launch-mail.md"] {
        assert!(start(&mut m, path, Agent::ClaudeCode).contains(NOT_FREE));
    }
    // The prompt that the panel of the file gives to copy.
    let prompt = |m: &mut AppModel, file: &str, path: &str| {
        let out = press(m, Action::OpenPlanFile("p1".into(), file.into()));
        let mut versions = testkit::example("local.file_versions");
        versions["file"]["path"] = path.into();
        answer(m, &ask_for(&out, &format!("/{file}/versions")), versions);
        tab(m).history.unwrap().start_prompt
    };
    assert!(prompt(&mut m, "f2", "plans/mail.md").contains(NOT_FREE));
    // A plan with parts and no steps: its work is in the parts.
    let mut plans = the_shop();
    read(&mut m, &plans);
    let in_parts = "The work of this plan is in its parts";
    let whole = start(&mut m, "plans/launch.md", Agent::ClaudeCode);
    assert!(whole.contains(in_parts), "{whole}");
    // No title from a file, and nothing that Windows Terminal splits at.
    let titles = !whole.contains("home page") && !whole.contains("Spring");
    assert!(titles && !whole.contains(';'), "{whole}");
    assert!(prompt(&mut m, "f4", "plans/launch.md").contains(in_parts));
    // With a step of its own it is worked on as any plan.
    plans[3]["summary"]["pending"] = 1.into();
    read(&mut m, &plans);
    assert!(!start(&mut m, "plans/launch.md", Agent::ClaudeCode).contains(in_parts));
    // One that waits is told so, and gets no checklist: it would then be the whole's only work.
    plans[3]["summary"]["pending"] = 0.into();
    plans[3] = says(plans[3].clone(), &["Waits for: plans/order-online.md"]);
    read(&mut m, &plans);
    let whole = start(&mut m, "plans/launch.md", Agent::ClaudeCode);
    assert!(
        whole.contains(NOT_FREE) && !whole.contains("add one"),
        "{whole}"
    );
    let free = prompt(&mut m, "f1", "plans/order-online.md");
    assert!(free.starts_with("Read and implement the plan at"));
    assert!(!free.contains(NOT_FREE));
}
