//! The Plans screen where the plans have an order: what a screen reader finds, the keys, the
//! menu of a plan, the line at the bottom, and a narrow window.

use super::*;
use desktop_model::Msg;
use desktop_model::plans::{PlanGestureProps, PlanRowProps, PlansOrder, PlansProps};
use desktop_model::props::ScreenProps;
use gpui_kit::test::ElementSnapshot;
use gpui_kit::{ElementId, Role};

fn props(scene: &Scene) -> PlansProps {
    let ScreenProps::Plans(p) = scene.props().1 else {
        panic!("the Plans screen");
    };
    p
}

fn row(p: &PlansProps, file: &str) -> PlanRowProps {
    let mut rows = p.groups.iter().flat_map(|g| &g.rows);
    rows.find(|r| r.file == file).expect("a row").clone()
}

/// The window of a scene, with keys that are pressed and let go, and what has the focus.
impl Live {
    fn plans(&self) -> PlansProps {
        props(&self.scene.borrow())
    }

    fn elements(&mut self) -> Vec<ElementSnapshot> {
        self.cx
            .update_window(self.window, |_, window, _| window.elements())
            .unwrap()
    }

    fn try_find(&mut self, id: &str) -> Option<ElementSnapshot> {
        let id = gpui_kit::SharedString::from(id.to_owned());
        self.cx
            .update_window(self.window, |_, window, _| window.try_find(id))
            .unwrap()
    }

    fn find(&mut self, id: &str) -> ElementSnapshot {
        self.try_find(id).unwrap_or_else(|| panic!("no {id}"))
    }

    fn press(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.cx
                .update_window(self.window, |_, window, cx| window.press(key, cx))
                .unwrap();
            self.settle();
        }
    }

    fn click(&mut self, id: &str) {
        let id = gpui_kit::SharedString::from(id.to_owned());
        self.cx
            .update_window(self.window, |_, window, cx| window.click(id, cx))
            .unwrap();
        self.settle();
    }

    fn hover(&mut self, id: &str) {
        let id = gpui_kit::SharedString::from(id.to_owned());
        self.cx
            .update_window(self.window, |_, window, cx| window.hover(id, cx))
            .unwrap();
        self.settle();
    }

    /// The innermost part of the list, the header's button or the line at the bottom that has
    /// the focus; empty when it is elsewhere.
    fn focus(&mut self) -> String {
        let ours = |e: &ElementSnapshot| match e.path().last() {
            Some(ElementId::Name(id))
                if id.starts_with("plan-") || id.starts_with("undo") || id == "plans-can-start" =>
            {
                Some((e.path().len(), id.to_string()))
            }
            _ => None,
        };
        let all = self.elements();
        let mut found: Vec<(usize, String)> = all
            .iter()
            .filter_map(|e| Some((ours(e)?, e.focused() == Some(true))))
            .filter_map(|(id, focused)| focused.then_some(id))
            .collect();
        found.sort();
        found.pop().map(|(_, id)| id).unwrap_or_default()
    }

    /// Lets time pass, as the app's clock does.
    fn wait(&mut self, seconds: i64) {
        {
            let mut scene = self.scene.borrow_mut();
            scene.now = scene.now + rules::Millis(seconds * 1000);
            let now = scene.now;
            scene.send(Msg::Tick { now });
        }
        self.apply(Action::ShowPlans);
    }
}

/// What a screen reader reads: a list, its headings, one item for each plan with the lines under
/// it, and names that begin with the words on the screen.
pub fn plans_order() {
    let scene = scenes::plans_order();
    let p = props(&scene);
    check(
        "plans-order",
        scene,
        &[
            "In progress, 7 plans. 2 wait for other plans.",
            "In progress. Move the prices to one table. Working. 4 of 7 steps done. Codex. Now: Copy \
             the old prices over. After this: Show prices with tax, then 2 more. Project shop.",
            "More for Move the prices to one table",
            "I did it: write the chosen typeface into this plan",
            "3 can start. Go to them.",
            "3 need you · 7 in progress",
        ],
    );
    let mut live = Live::open(scenes::plans_order());
    let all = live.elements();
    let of = |role: Role| -> Vec<String> {
        let these = all.iter().filter(|e| e.role() == Some(role));
        these.filter_map(|e| e.label().map(str::to_owned)).collect()
    };
    let headings: Vec<&String> = p.groups.iter().map(|g| &g.spoken).collect();
    let rows = p.groups.iter().flat_map(|g| &g.rows);
    let spoken: Vec<&String> = rows.map(|r| &r.spoken).collect();
    assert_eq!(of(Role::Heading).iter().collect::<Vec<_>>(), headings);
    assert_eq!(of(Role::ListItem).iter().collect::<Vec<_>>(), spoken);
    assert_eq!(live.find("plans-list").role(), Some(Role::List));
    let id = |file: &str| format!("plan-{file}");
    assert_eq!(live.find(&id("prices")).role(), Some(Role::ListItem));
    // One block: the lines under a plan are inside its row.
    let [with, without] = ["prices", "search"].map(|f| live.find(&id(f)).bounds().size.height);
    assert!(with > without + px(18.), "{with:?} {without:?}");
}

/// Every state of a plan has its row, and a sentence about order is never cut.
pub fn plans_order_states() {
    let scene = scenes::plans_order_states();
    let p = props(&scene);
    let places: Vec<&str> = p.groups.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(
        places,
        [
            "Needs you",
            "In progress",
            "Can start",
            "Waits",
            "Not started",
            "Done"
        ]
    );
    check("plans-order-states", scene, &[]);
    // The one that waits for three has two lines, where one that waits for one has one.
    let mut live = Live::open(scenes::plans_order_states());
    let [three, one] = ["plan-portugal", "plan-mail"].map(|id| live.find(id).bounds().size.height);
    assert!(three > one + px(15.), "{three:?} {one:?}");
}

pub fn plans_order_circle() {
    let scene = scenes::plans_order_circle();
    let p = props(&scene);
    let mut headings = p.groups.iter().map(|g| &g.spoken);
    let heading = headings.find(|h| h.contains("wait for each other"));
    let heading = heading.expect("a heading that says so");
    check(
        "plans-order-circle",
        scene,
        &[
            heading,
            "Do this first: A barcode on every shelf. Takes away its wait for Print labels from the browser.",
        ],
    );
}

pub fn plans_order_done() {
    let scene = scenes::plans_order_done();
    let p = props(&scene);
    assert_eq!(p.header.can_start, None);
    check_without("plans-order-done", scene, &["Plans"], &["Start"]);
}

/// Up and Down go from plan to plan, and Return opens one.
pub fn plans_order_keys() {
    let mut live = Live::open(scenes::plans_order_small());
    assert_eq!(
        live.focus(),
        "plan-orders",
        "the keys are at the first plan"
    );
    live.press("down");
    assert_eq!(live.focus(), "plan-hours");
    live.press("down down down");
    assert_eq!(live.focus(), "plan-page", "the end holds");
    live.press("up");
    assert_eq!(live.focus(), "plan-mail");
    // Typing in the search leaves the arrows to the field.
    live.press("cmd-f down");
    assert_eq!(live.focus(), "");
    assert_eq!(live.plans().stop.as_deref(), Some("mail"));
    live.click("plan-hours");
    let opened = |live: &Live| matches!(live.scene.borrow().props().1, ScreenProps::Files(_));
    assert!(opened(&live));
    live.apply(Action::BackToPlans);
    assert_eq!(live.focus(), "plan-hours", "back at the row it came from");
    live.press("enter");
    assert!(opened(&live));
    // What lies over the screen has the keys: no plan under it moves or opens.
    let mut live = Live::open(scenes::plans_order_small());
    live.click("team-switcher");
    assert!(live.scene.borrow().props().0.team_menu_open);
    assert_eq!(live.focus(), "");
    live.press("down enter");
    assert_eq!(live.plans().stop.as_deref(), Some("orders"));
    assert!(!opened(&live));
    live.press("escape");
    assert_eq!(live.focus(), "plan-orders", "and then it has them again");
}

/// The list is one stop of Tab. From a plan Tab goes to its "…", its button, and out.
pub fn plans_order_tab() {
    let mut live = Live::open(scenes::plans_order_told());
    live.apply(Action::PlanAt("hours".into()));
    assert_eq!(live.focus(), "plan-hours");
    live.press("tab");
    assert_eq!(live.focus(), "plan-more-hours");
    live.press("tab");
    assert_eq!(live.focus(), "plan-button-hours");
    live.press("tab");
    assert_eq!(live.focus(), "undo");
    let mut rows = Vec::new();
    for _ in 0..30 {
        live.press("tab");
        let at = live.focus();
        let plain = ["plan-more-", "plan-button-", "plans-", "undo"];
        if at.starts_with("plan-") && !plain.iter().any(|p| at.starts_with(p)) {
            rows.push(at);
        } else if at == "undo" {
            break;
        }
    }
    assert_eq!(rows, ["plan-hours"], "one row in the whole round");
}

/// Return on "…" opens the menu at its first line. Up and Down choose, Return does it, Escape
/// leaves it, and the focus is on the plan again, wherever its row is then.
pub fn plans_order_menu() {
    let scene = scenes::plans_order_menu();
    let menu = |p: PlansProps| match p.gesture {
        Some(PlanGestureProps::Menu(m)) => Some(m),
        _ => None,
    };
    let lines = menu(props(&scene)).expect("the menu").lines;
    let words: Vec<&str> = lines.iter().map(|l| l.words.as_str()).collect();
    check("plans-order-menu", scene, &words);

    let mut live = Live::open(scenes::plans_order_small());
    let at = |live: &Live| {
        let m = menu(live.plans())?;
        Some(m.lines.into_iter().find(|l| l.at)?.words)
    };
    live.press("down down tab enter");
    assert_eq!(at(&live).as_deref(), Some("Open plan"));
    assert_eq!(live.focus(), "plan-menu");
    assert_eq!(live.find("plan-menu").role(), Some(Role::Menu));
    let chosen = |live: &mut Live| {
        let all = live.elements();
        let mut lines = all.iter().filter(|e| e.selected() == Some(true));
        let chosen = lines.find(|e| e.role() == Some(Role::MenuItem));
        chosen.and_then(|e| e.label().map(str::to_owned))
    };
    assert_eq!(chosen(&mut live).as_deref(), Some("Open plan"));
    // No row moves, and Tab stays in the menu.
    live.press("up tab down");
    assert_eq!(live.plans().stop.as_deref(), Some("mail"));
    assert_eq!(live.focus(), "plan-menu");
    live.press("escape");
    assert_eq!((at(&live), live.focus()), (None, "plan-mail".into()));

    live.press("tab enter");
    while at(&live).as_deref() != Some("Remove wait for Order online") {
        live.press("down");
    }
    assert_eq!(chosen(&mut live), at(&live));
    live.press("enter");
    assert_eq!(at(&live), None);
    let text = |live: &Live| live.scene.borrow().core.plan_text("mail");
    assert!(!text(&live).contains("order-online.md"), "{}", text(&live));
    let p = live.plans();
    let can = p.groups.iter().find(|g| g.title == "Can start").unwrap();
    assert!(can.rows.iter().any(|r| r.file == "mail"));
    assert_eq!(live.focus(), "plan-mail", "in its new place");
    // Command Z takes it back while the line shows.
    assert!(p.undo.is_some());
    live.press(if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    });
    assert!(text(&live).contains("order-online.md"));
    assert_eq!(live.focus(), "plan-mail");
}

/// The mouse: "…" opens the menu, and a press beside it or on "…" again closes it.
pub fn plans_order_menu_pressed() {
    let mut live = Live::open(scenes::plans_order_small());
    live.click("plan-more-mail");
    let [more, menu] = ["plan-more-mail", "plan-menu"].map(|id| live.find(id).bounds());
    assert_eq!(menu.right(), more.right());
    assert!(menu.top() >= more.bottom());
    live.click("plan-more-mail");
    assert_eq!(live.plans().gesture, None);
    // The last row of the window: the menu stays in it.
    live.click("plan-more-page");
    assert!(live.find("plan-menu").bounds().bottom() <= px(660.));
    live.click("plan-menu-0");
    let opened = matches!(live.scene.borrow().props().1, ScreenProps::Files(_));
    assert!(opened, "the first line opens the plan");
}

/// "I did it" goes with its press: the focus is on the plan, not on the button that came in
/// its place, so that a second Return starts nothing.
pub fn plans_order_did_it() {
    let mut live = Live::open(scenes::plans_order());
    live.apply(Action::PlanAt("typeface".into()));
    live.press("tab tab");
    assert_eq!(live.focus(), "plan-button-typeface");
    live.press("enter");
    let label = row(&live.plans(), "typeface").button.unwrap().label;
    assert_eq!(label, "Start");
    assert_eq!(live.focus(), "plan-typeface");
}

/// "N can start" leads to the first plan that can, and brings it into view.
pub fn plans_order_can_start() {
    let mut live = Live::open(scenes::plans_order());
    let [button, title] = ["plans-can-start", "plans-count"].map(|id| live.find(id).bounds());
    assert!(button.left() > title.right() && button.left() < title.right() + px(12.));
    live.click("plans-can-start");
    assert_eq!(live.focus(), "plan-tokens");
    assert_eq!(live.plans().stop.as_deref(), Some("tokens"));
    let list = live.find("plans-list").bounds();
    let [heading, row] = ["plans-group-Can start", "plan-tokens"].map(|id| live.find(id).bounds());
    assert!(heading.top() >= list.top(), "{heading:?} {list:?}");
    assert!(row.bottom() <= list.bottom());
    // By project it is the first row that can start.
    live.apply(Action::SetPlansOrder(PlansOrder::ByProject));
    live.click("plans-can-start");
    let first = live.plans().header.can_start.unwrap().file;
    assert_eq!(live.focus(), format!("plan-{first}"));
}

/// Sixty plans: the row that the keys are at is in view, and its title is cut, not its tag.
pub fn plans_order_long() {
    let scene = scenes::plans_order_long();
    let titles = props(&scene).groups[0].rows[0].title.chars().count();
    assert_eq!(titles, 90);
    check("plans-order-long", scene, &[]);
    let mut live = Live::open(scenes::plans_order_long());
    let in_view = |live: &mut Live| {
        let at = format!("plan-{}", live.plans().stop.unwrap());
        assert_eq!(live.focus(), at);
        let (row, list) = (live.find(&at).bounds(), live.find("plans-list").bounds());
        assert!(
            row.top() >= list.top() && row.bottom() <= list.bottom(),
            "{at}: {row:?} in {list:?}"
        );
    };
    for _ in 0..9 {
        live.press("down");
        in_view(&mut live);
    }
    for _ in 0..4 {
        live.press("up");
        in_view(&mut live);
    }
}

/// The line that says what a change did stays while it is pointed at or has the focus, and
/// Escape closes it.
pub fn plans_order_told() {
    let line = "Send a mail when the order is ready now waits for Order online.";
    check(
        "plans-order-told",
        scenes::plans_order_told(),
        &[line, "Undo"],
    );
    let mut live = Live::open(scenes::plans_order_told());
    live.hover("undo-line");
    live.wait(20);
    assert_eq!(live.find("undo-line").label(), Some(line));
    live.hover("plan-orders");
    live.wait(5);
    assert!(live.plans().undo.is_some(), "what was left of its time");
    live.wait(5);
    assert_eq!(live.plans().undo, None);

    let mut live = Live::open(scenes::plans_order_told());
    live.apply(Action::PlanAt("mail".into()));
    live.press("tab tab");
    assert_eq!(live.focus(), "undo");
    live.wait(20);
    assert!(live.plans().undo.is_some());
    live.press("escape");
    assert_eq!(live.plans().undo, None);
    assert_eq!(live.focus(), "plan-mail");
}

/// Return on Undo is that button's: the session that is selected on Sessions does not open.
pub fn undo_line_return() {
    let mut live = Live::open(scenes::now_aside());
    let undo = |live: &Live| match live.scene.borrow().props().1 {
        ScreenProps::Now(p) => p.undo.is_some(),
        _ => panic!("another screen"),
    };
    assert!(undo(&live));
    while live.focus() != "undo" {
        live.press("tab");
    }
    live.press("enter");
    assert!(!undo(&live));
}

/// What was not saved wraps, stays, and has a mark that closes it.
pub fn plans_order_not_saved() {
    check(
        "plans-order-not-saved",
        scenes::plans_order_not_saved(),
        &["Close"],
    );
    let mut live = Live::open(scenes::plans_order_not_saved_narrow());
    let line = live.find("undo-line");
    assert_eq!(line.role(), Some(Role::Alert));
    assert!(line.bounds().size.height > px(50.), "{:?}", line.bounds());
    live.wait(60);
    assert!(live.plans().undo.is_some());
    live.click("undo-close");
    assert_eq!(live.plans().undo, None);
}

/// 620 wide: titles and sentences wrap, the bar and the time are gone, and everything is inside
/// the window.
pub fn plans_order_narrow() {
    check(
        "plans-order-narrow",
        scenes::plans_order_narrow(),
        &["3 can start. Go to them.", "By project"],
    );
    let mut live = Live::open(scenes::plans_order_narrow());
    for e in live.elements() {
        let b = e.bounds();
        assert!(b.left() >= px(0.) && b.right() <= px(620.), "{e:?}");
    }
    assert_eq!(live.try_find("plans-count").map(|_| ()), None);
    let [more, button] =
        ["plan-more-checkout", "plan-button-checkout"].map(|id| live.find(id).bounds());
    assert!(more.right() < button.left() && more.top() == button.top());
    let row = live.find("plan-checkout").bounds();
    assert!(
        row.size.height > px(80.),
        "the title has two lines: {row:?}"
    );
    live.click("plan-more-checkout");
    let menu = live.find("plan-menu").bounds();
    assert!(
        menu.left() >= px(228.) && menu.right() <= px(620.),
        "{menu:?}"
    );
}
