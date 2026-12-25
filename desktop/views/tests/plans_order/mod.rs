//! The Plans screen where the plans have an order: what a screen reader finds, the keys, the
//! menu of a plan, its picker, the line at the bottom, and a narrow window; then the same plans in
//! the tab of their project, and one of them opened there.

use super::*;
use desktop_model::Msg;
use desktop_model::files::{FileOrder, OpenProjectProps};
use desktop_model::plans::{
    PickPlanProps, PlanGestureProps, PlanPickerBody, PlanPickerProps, PlanRowProps, PlansOrder,
    PlansProps,
};
use desktop_model::props::ScreenProps;
use gpui_kit::test::ElementSnapshot;
use gpui_kit::{
    ElementId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput,
    Point, Role,
};
use testkit::core::OrderFailure;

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

fn picker_of(gesture: Option<PlanGestureProps>) -> Option<PlanPickerProps> {
    match gesture {
        Some(PlanGestureProps::Picker(p)) => Some(*p),
        _ => None,
    }
}

/// The plans to choose from.
fn picks(p: PlanPickerProps) -> PickPlanProps {
    match p.body {
        PlanPickerBody::Plans(b) => b,
        PlanPickerBody::Person(_) => panic!("the plans"),
    }
}

/// The sentence of a row, as it is read on the screen.
fn sentence(r: &PlanRowProps) -> String {
    r.sentence.iter().map(|p| p.text.as_str()).collect()
}

/// The project of the plans that are opened here.
const SHOP: &str = "9a0e0000-0000-4000-8000-000000000001";

const UNDO: &str = if cfg!(target_os = "macos") {
    "cmd-z"
} else {
    "ctrl-z"
};

const FIND: &str = if cfg!(target_os = "macos") {
    "cmd-f"
} else {
    "ctrl-f"
};

/// The window of a scene, with keys that are pressed and let go, and what has the focus.
impl Live {
    fn plans(&self) -> PlansProps {
        props(&self.scene.borrow())
    }

    /// The opened project.
    fn tab(&self) -> OpenProjectProps {
        match self.scene.borrow().props().1 {
            ScreenProps::Files(p) => p.open.expect("an opened project"),
            _ => panic!("another screen"),
        }
    }

    fn picker(&self) -> Option<PlanPickerProps> {
        picker_of(match self.scene.borrow().props().1 {
            ScreenProps::Plans(p) => p.gesture,
            ScreenProps::Files(p) => p.open?.plans.gesture,
            _ => None,
        })
    }

    /// The line of the picker that the keys are at.
    fn picked(&self) -> Option<String> {
        let b = picks(self.picker()?);
        let mut all = b.lines.into_iter().chain(b.person);
        Some(all.find(|l| l.at)?.name)
    }

    fn text(&self, plan: &str) -> String {
        self.scene.borrow().core.plan_text(plan)
    }

    /// The title of the group in which a plan stands on the Plans screen.
    fn group(&self, file: &str) -> String {
        let p = self.plans();
        let mut groups = p.groups.into_iter();
        let of = groups.find(|g| g.rows.iter().any(|r| r.file == file));
        of.expect("a group").title
    }

    /// The same in the tab of its project.
    fn group_in_tab(&self, file: &str) -> String {
        let mut groups = self.tab().plans.groups.into_iter();
        let of = groups.find(|g| g.rows.iter().any(|r| r.file == file));
        of.expect("a group").title
    }

    /// The colours inside an element, so far from its edges.
    fn colours(&mut self, id: &str, from_edge: f32) -> Vec<[u8; 4]> {
        let b = self.find(id).bounds();
        let image = (self.cx.capture_screenshot(self.window)).expect("offscreen drawing");
        let (width, _) = self.scene.borrow().size();
        let scale = image.width() as f32 / width;
        let at = |to: gpui_kit::Pixels, by: f32| ((f32::from(to) + by) * scale) as u32;
        let (left, right) = (at(b.left(), from_edge), at(b.right(), -from_edge));
        let (top, bottom) = (at(b.top(), from_edge), at(b.bottom(), -from_edge));
        let rows = (top..bottom).flat_map(|y| (left..right).map(move |x| (x, y)));
        rows.map(|(x, y)| image.get_pixel(x, y).0).collect()
    }

    /// Types into what has the focus.
    fn write(&mut self, text: &str) {
        self.cx
            .update_window(self.window, |_, window, cx| window.input(text, cx))
            .unwrap();
        self.settle();
    }

    /// Chooses a line of the open menu with the keys.
    fn choose(&mut self, words: &str) {
        let at = |live: &Live| match live.scene.borrow().props().1 {
            ScreenProps::Plans(p) => p.gesture,
            ScreenProps::Files(p) => p.open.and_then(|o| o.plans.gesture),
            _ => None,
        };
        for _ in 0..12 {
            let Some(PlanGestureProps::Menu(m)) = at(self) else {
                panic!("no menu is open");
            };
            if m.lines.iter().any(|l| l.at && l.words == words) {
                return self.press("enter");
            }
            self.press("down");
        }
        panic!("no line says {words}");
    }

    /// Presses a line of the open menu.
    fn press_line(&mut self, words: &str) {
        let all = self.elements();
        let mut lines = all.iter().filter(|e| e.role() == Some(Role::MenuItem));
        let line = lines.find(|e| e.label() == Some(words)).expect("the line");
        let Some(ElementId::Name(id)) = line.path().last() else {
            panic!("a line with a name");
        };
        self.click(id.as_ref());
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

    pub(super) fn find(&mut self, id: &str) -> ElementSnapshot {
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

    /// Tab until this has the focus.
    fn tab_to(&mut self, id: &str) {
        for _ in 0..60 {
            if self.focus() == id {
                return;
            }
            self.press("tab");
        }
        panic!("Tab does not reach {id}");
    }

    fn click(&mut self, id: &str) {
        let id = gpui_kit::SharedString::from(id.to_owned());
        self.cx
            .update_window(self.window, |_, window, cx| window.click(id, cx))
            .unwrap();
        self.settle();
    }

    /// A click so far from the upper left corner.
    fn click_at(&mut self, id: &str, x: f32, y: f32) {
        let id = gpui_kit::SharedString::from(id.to_owned());
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.click_at(id, gpui_kit::point(px(x), px(y)), cx)
            })
            .unwrap();
        self.settle();
    }

    /// A double click on the middle of an element. The second click falls on whatever the first
    /// one put there.
    fn double_click(&mut self, id: &str) {
        let position = self.find(id).bounds().center();
        self.click_of_two(1, position);
        self.click_of_two(2, position);
    }

    /// The first or the second click of a double click.
    pub(super) fn click_of_two(&mut self, click_count: usize, position: Point<Pixels>) {
        let (button, modifiers) = (MouseButton::Left, Default::default());
        let to = MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        };
        let down = MouseDownEvent {
            button,
            position,
            modifiers,
            click_count,
            first_mouse: false,
        };
        let up = MouseUpEvent {
            button,
            position,
            modifiers,
            click_count,
        };
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.dispatch_event(PlatformInput::MouseMove(to), cx);
                window.dispatch_event(PlatformInput::MouseDown(down), cx);
                window.dispatch_event(PlatformInput::MouseUp(up), cx);
            })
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
                if ["plan-", "project-plan-", "undo"]
                    .iter()
                    .any(|p| id.starts_with(p))
                    || id == "plans-can-start" =>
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
    live.press(FIND);
    live.press("down");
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

/// A name of any length: the menu keeps its width, cuts the name, and reads it aloud whole.
pub fn plans_order_menu_long() {
    check(
        "plans-order-menu-long",
        scenes::plans_order_menu_long(),
        &[],
    );
    let mut live = Live::open(scenes::plans_order_menu_long());
    let title = row(&live.plans(), "prices").title;
    let menu = live.find("plan-menu").bounds();
    assert!(menu.size.width <= px(320.), "{menu:?}");
    let words = format!("Remove wait for {title}");
    let all = live.elements();
    let line = all.iter().find(|e| e.label() == Some(words.as_str()));
    let line = line.expect("the line").bounds();
    assert!(line.right() < menu.right() && line.size.height == px(28.));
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

/// A double click does what one click does: nothing that comes in the place of what was pressed
/// is pressed too.
pub fn plans_order_double_click() {
    // "I did it", where Start comes, and what comes then is one terminal.
    let mut live = Live::open(scenes::plans_order());
    live.double_click("plan-button-typeface");
    let label = row(&live.plans(), "typeface").button.unwrap().label;
    assert_eq!(label, "Start");
    assert_eq!(live.scene.borrow().terminals, 0);
    live.double_click("plan-button-typeface");
    assert_eq!(live.scene.borrow().terminals, 1);

    // "Do this first", where the row of another plan comes.
    let mut live = Live::open(scenes::plans_order_circle());
    live.double_click("plan-button-shelf");
    assert_eq!(live.group("shelf"), "Can start");
    let changed = |live: &Live, file: &str| live.text(file).contains("Waits for: nothing");
    assert!(changed(&live, "shelf") && !changed(&live, "print"));

    // A line of the menu, where the picker opens, and "…".
    let mut live = Live::open(scenes::plans_order_small());
    live.double_click("plan-more-mail");
    assert!(live.plans().gesture.is_some());
    let add = "plan-menu-1";
    assert_eq!(live.find(add).label(), Some("Add a wait…"));
    live.double_click(add);
    assert!(live.picker().is_some(), "no plan was picked");

    // In the box of the opened plan the button of the next wait comes.
    let mut live = Live::open(scenes::plans_order_two_things());
    live.double_click("plan-box-I did it: buy the card reader");
    let text = live.text("reader");
    assert!(!text.contains("buy the card reader"), "{text}");
    assert!(text.contains("the owner: sign the contract"), "{text}");
}

/// A double click on a row of a project's tab shows the plan full screen, if both clicks fell on
/// that row.
pub fn plans_order_full_screen() {
    let opened = |live: &Live| {
        let file = live.tab().history.expect("an opened plan");
        (file.file, file.full_screen)
    };
    // A row of the big list opens its plan in the tab. There the second click falls on the row of
    // another plan, or on nothing.
    let mut on_others = 0;
    let rows = props(&scenes::plans_order()).groups;
    for file in rows.iter().flat_map(|g| &g.rows).map(|r| &r.file) {
        let mut live = Live::open(scenes::plans_order());
        let at = live.find(&format!("plan-{file}")).bounds().center();
        if !live.find("plans-list").bounds().contains(&at) {
            continue;
        }
        live.double_click(&format!("plan-{file}"));
        assert_eq!(opened(&live), (file.clone(), false));
        let all = live.elements();
        on_others += usize::from(all.iter().any(|e| {
            let Some(ElementId::Name(id)) = e.path().last() else {
                return false;
            };
            let other = id.strip_prefix("project-plan-");
            other.is_some_and(|o| o != "list" && o != file) && e.bounds().contains(&at)
        }));
    }
    assert!(on_others > 2, "{on_others}");

    // Both on one row, whatever was clicked before.
    let mut live = Live::open(scenes::plans_order_opened());
    let mut files = live.tab().plans.groups.into_iter().flat_map(|g| g.rows);
    let [one, two] = [(); 2].map(|()| files.next().expect("two plans").file);
    let row = |file: &str| format!("project-plan-{file}");
    live.click(&row(&one));
    live.double_click(&row(&two));
    assert_eq!(opened(&live), (two.clone(), true));

    // The first on something else, after a click on that row.
    let mut live = Live::open(scenes::plans_order_opened());
    live.click(&row(&one));
    let above = live.find("plans-count").bounds().center();
    let [first, second] = [&one, &two].map(|file| live.find(&row(file)).bounds().center());
    live.click_of_two(1, above);
    live.click_of_two(2, first);
    assert_eq!(opened(&live), (one.clone(), false));
    live.click_of_two(1, first);
    live.click_of_two(2, second);
    assert_eq!(opened(&live), (one, false));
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
    // How wide a text is differs a little between systems: the count is there only where it fits.
    if let Some(count) = live.try_find("plans-count") {
        let next = live.find("plans-can-start").bounds();
        assert!(count.bounds().right() < next.left(), "{count:?} {next:?}");
    }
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

/// The picker as a screen reader finds it: a dialog, its search, a list of plans with one line
/// chosen, and the grey ones with their reasons.
pub fn plans_order_picker() {
    let scene = scenes::plans_order_picker();
    let p = picker_of(props(&scene).gesture).expect("the picker");
    let spoken = p.spoken.clone();
    let b = picks(p);
    let mut words = vec![spoken.as_str()];
    words.extend(b.lines.iter().chain(&b.person).map(|l| l.spoken.as_str()));
    check("plans-order-picker", scene, &words);
    assert!(b.lines.iter().any(|l| !l.can), "one can't be chosen");

    let mut live = Live::open(scenes::plans_order_picker());
    assert_eq!(live.find("plan-picker").role(), Some(Role::Dialog));
    assert_eq!(live.find("plan-pick-lines").role(), Some(Role::ListBox));
    let chosen = |live: &mut Live| -> Vec<String> {
        let all = live.elements();
        let lines = all
            .iter()
            .filter(|e| e.role() == Some(Role::ListBoxOption) && e.selected() == Some(true));
        lines.filter_map(|e| e.label().map(str::to_owned)).collect()
    };
    assert_eq!(chosen(&mut live), [b.lines[0].spoken.clone()]);
    live.press("down");
    assert_eq!(chosen(&mut live), [b.lines[1].spoken.clone()]);
    // Under the button of its row, at that one's right edge.
    let [picker, start] = ["plan-picker", "plan-button-mail"].map(|id| live.find(id).bounds());
    assert_eq!(picker.right(), start.right());
    assert!(picker.top() > start.bottom() && picker.top() < start.bottom() + px(10.));

    let part = scenes::plans_order_picker_part();
    let p = picker_of(props(&part).gesture).expect("the picker");
    assert_eq!(p.title, "Which plan does it belong to?");
    let b = picks(p);
    assert_eq!(b.person, None, "a plan is no part of what a person does");
    let words: Vec<&str> = b.lines.iter().map(|l| l.spoken.as_str()).collect();
    check("plans-order-picker-part", part, &words);
}

/// The whole of it with the keys: "…", "Add a wait…", a few letters, Return. The plan moves to
/// where it stands now with the focus on it, and Command Z takes it back.
pub fn plans_order_wait_by_keys() {
    let mut live = Live::open(scenes::plans_order_free());
    let before = live.text("mail");
    live.press("down tab enter");
    live.choose("Add a wait…");
    let p = live.picker().expect("the picker");
    assert_eq!(p.title, "What must be done first?");
    // The field has the focus at once, and keeps it while the arrows go through the plans.
    live.press("down down down down down");
    assert_eq!(live.picked().as_deref(), Some("Something a person does…"));
    live.press("up up");
    assert_eq!(live.picked().as_deref(), Some("Opening hours on holidays"));
    live.write("online");
    let b = picks(live.picker().unwrap());
    assert_eq!(b.search, "online");
    assert_eq!(live.picked().as_deref(), Some("Order online"));
    // Tab stays in the picker.
    for _ in 0..4 {
        live.press("tab");
        let all = live.elements();
        let inside = |e: &&ElementSnapshot| {
            let name = ElementId::Name("plan-picker".into());
            e.focused() == Some(true) && e.path().contains(&name)
        };
        assert!(all.iter().any(|e| inside(&e)), "the focus left the picker");
    }
    live.press(FIND);
    live.press("enter");
    assert_eq!(live.picker(), None);
    assert!(
        live.text("mail").contains("Waits for: "),
        "{}",
        live.text("mail")
    );
    assert_eq!(live.group("mail"), "Waits");
    assert_eq!(live.focus(), "plan-mail", "in its new place");
    live.press(UNDO);
    assert_eq!(live.text("mail"), before);
    assert_eq!(
        (live.group("mail").as_str(), live.focus().as_str()),
        ("Can start", "plan-mail")
    );

    // Escape empties the search, then closes the picker.
    live.press("tab enter");
    live.choose("Add a wait…");
    let panel = live.find("plan-picker").bounds();
    live.write("xyz");
    let b = picks(live.picker().unwrap());
    assert_eq!(b.message.as_deref(), Some("No plan has this name."));
    assert_eq!(
        live.find("plan-picker").bounds(),
        panel,
        "it stays as it is"
    );
    live.press("enter");
    assert!(live.picker().is_some(), "Return chooses nothing here");
    live.press("escape");
    assert_eq!(picks(live.picker().unwrap()).search, "");
    live.press("escape");
    assert_eq!((live.picker(), live.focus()), (None, "plan-mail".into()));
    // Return on a plan that can't be chosen does nothing.
    live.press("tab enter");
    live.choose("Add a wait…");
    live.press("down down");
    assert_eq!(live.picked().as_deref(), Some("Ask how it tasted"));
    live.press("enter");
    assert!(live.picker().is_some());
    assert_eq!(live.text("mail"), before);
}

/// The same with the mouse alone: "…", the line, the plan, and Undo.
pub fn plans_order_wait_pressed() {
    let mut live = Live::open(scenes::plans_order_free());
    let before = live.text("mail");
    live.click("plan-more-mail");
    live.press_line("Add a wait…");
    // A press on a grey line, or on the panel itself, does nothing.
    live.click("plan-pick-taste");
    live.click_at("plan-picker", 20., 14.);
    assert!(live.picker().is_some());
    assert_eq!(live.text("mail"), before);
    // Only the line that is pointed at has a ground: not the one of the keys, below or above it.
    let ground = |live: &mut Live, line: &str| live.colours(line, 4.)[0];
    let (chosen, plain) = (
        ground(&mut live, "plan-pick-orders"),
        ground(&mut live, "plan-pick-hours"),
    );
    assert_ne!(chosen, plain);
    for line in ["plan-pick-hours", "plan-pick-person"] {
        live.hover(line);
        assert_eq!(ground(&mut live, line), chosen, "{line}");
        assert_eq!(ground(&mut live, "plan-pick-orders"), plain, "{line}");
    }
    live.click("plan-pick-orders");
    assert_eq!(live.picker(), None);
    assert_eq!(live.group("mail"), "Waits");
    live.click("undo");
    assert_eq!(live.text("mail"), before);
    assert_eq!(live.group("mail"), "Can start");
    // A press beside it closes it.
    live.click("plan-more-mail");
    live.press_line("Add a wait…");
    live.click("plan-orders");
    assert_eq!(live.picker(), None);
    assert_eq!(live.text("mail"), before);
    // It is made a part of another plan, and is under it.
    live.click("plan-more-mail");
    live.press_line("Make it part of…");
    live.click("plan-pick-hours");
    assert!(
        live.text("mail").contains("Part of: "),
        "{}",
        live.text("mail")
    );
    let hours = row(&live.plans(), "hours");
    let under = hours
        .under
        .iter()
        .flat_map(|u| &u.words)
        .map(|p| p.text.as_str());
    let under: String = under.collect();
    assert!(
        under.contains("Send a mail when the order is ready"),
        "{under}"
    );
}

/// What a person does: the form in the place of the plans, by keys and then by mouse.
pub fn plans_order_person() {
    let scene = scenes::plans_order_picker_person();
    check(
        "plans-order-picker-person",
        scene,
        &["Who: You", "What", "Back", "Save"],
    );
    let what = |live: &Live| match live.picker()?.body {
        PlanPickerBody::Person(b) => Some(b.what),
        PlanPickerBody::Plans(_) => None,
    };
    let mut live = Live::open(scenes::plans_order_free());
    live.press("down tab enter");
    live.choose("Add a wait…");
    live.press("down down down enter");
    assert_eq!(what(&live).as_deref(), Some(""), "the form");
    // Nothing is said yet, so there is nothing to save.
    live.press("enter");
    assert_eq!(what(&live).as_deref(), Some(""));
    live.write("write the address into this plan");
    assert_eq!(
        what(&live).as_deref(),
        Some("write the address into this plan"),
        "the field has the focus"
    );
    live.press("enter");
    assert_eq!(live.picker(), None);
    assert_eq!(live.group("mail"), "Needs you");
    assert_eq!(live.focus(), "plan-mail");
    let mail = row(&live.plans(), "mail");
    assert_eq!(mail.button.unwrap().label, "I did it");
    live.press("tab tab enter");
    assert_eq!(live.group("mail"), "Can start");
    assert_eq!(live.focus(), "plan-mail");

    // Return on Back goes back; it saves nothing.
    let mut live = Live::open(scenes::plans_order_picker_person());
    let before = live.text("mail");
    live.tab_to("plan-pick-back");
    live.press("enter");
    assert_eq!(what(&live), None);
    assert!(live.picker().is_some());
    assert_eq!(live.text("mail"), before);
    // The mouse: the plans again, then the person, a word, Save.
    live.click("plan-pick-person");
    live.write("call the post office");
    live.click("plan-pick-save");
    assert_eq!(live.group("mail"), "Needs you");
    assert!(live.text("mail").contains("call the post office"));
    live.click("plan-button-mail");
    assert_eq!(live.group("mail"), "Can start");
}

/// In a shared plan somebody else of the team can do it.
pub fn plans_order_person_of_the_team() {
    let mut live = Live::open(scenes::plans_order());
    live.apply(Action::PlanAt("tokens".into()));
    live.press("tab enter");
    live.choose("Add a wait…");
    live.click("plan-pick-person");
    let who = |live: &Live| -> Vec<(String, bool)> {
        match live.picker().expect("the picker").body {
            PlanPickerBody::Person(b) => b.who.into_iter().map(|w| (w.name, w.chosen)).collect(),
            PlanPickerBody::Plans(_) => panic!("the form"),
        }
    };
    assert_eq!(who(&live), [("You".into(), true), ("Bob".into(), false)]);
    // Its list opens over the picker, by the keys and by the mouse, and has the arrows then.
    live.tab_to("plan-pick-who");
    live.press("enter down down enter");
    assert!(who(&live)[1].1, "{:?}", who(&live));
    live.click("plan-pick-who");
    live.press("down enter");
    assert!(who(&live)[0].1, "{:?}", who(&live));
    live.click("plan-pick-who");
    live.press("down down enter");
    // The button has the focus again, and Tab goes on to the field.
    assert_eq!(live.focus(), "plan-pick-who");
    live.press("tab");
    live.write("choose the names");
    live.tab_to("plan-pick-save");
    live.press("enter");
    let text = live.text("tokens");
    assert!(text.contains("Waits for: @Bob: choose the names"), "{text}");
    assert_eq!(live.group("tokens"), "Waits");
    assert_eq!(live.focus(), "plan-tokens");
}

/// Sixty plans: the line that the keys are at is in view, the panel is inside the window and
/// stays where it is while the search makes it shorter. One plan alone: only a person is left.
pub fn plans_order_picker_long() {
    check(
        "plans-order-picker-long",
        scenes::plans_order_picker_long(),
        &[],
    );
    let mut live = Live::open(scenes::plans_order_picker_long());
    let count = picks(live.picker().unwrap()).lines.len();
    assert_eq!(count, 59, "all but itself");
    let in_view = |live: &mut Live| {
        let b = picks(live.picker().unwrap());
        let at = b.lines.iter().find(|l| l.at).and_then(|l| l.file.clone());
        let at = format!("plan-pick-{}", at.expect("a plan"));
        let (line, list) = (
            live.find(&at).bounds(),
            live.find("plan-pick-lines").bounds(),
        );
        assert!(
            line.top() >= list.top() && line.bottom() <= list.bottom(),
            "{at}: {line:?} in {list:?}"
        );
    };
    let first = live.find("plan-picker").bounds();
    assert!(
        first.top() >= px(8.) && first.bottom() <= px(660.) - px(8.),
        "{first:?}"
    );
    for _ in 0..20 {
        live.press("down");
        in_view(&mut live);
    }
    for _ in 0..12 {
        live.press("up");
        in_view(&mut live);
    }
    // Back at the first plan in sight, with the panel where it was.
    live.write("shelf 5");
    in_view(&mut live);
    assert_eq!(live.picked().as_deref(), Some("Number shelf 5"));
    assert_eq!(live.find("plan-picker").bounds(), first);
    live.press("up enter");
    assert!(live.text("shelf-4").contains("Waits for: "));

    let alone = scenes::plans_order_picker_alone();
    let b = picks(picker_of(props(&alone).gesture).unwrap());
    assert!(b.lines.is_empty() && b.message.is_none());
    check(
        "plans-order-picker-alone",
        alone,
        &["Something a person does…"],
    );
    let mut live = Live::open(scenes::plans_order_picker_alone());
    live.write("bread");
    assert!(picks(live.picker().unwrap()).message.is_some());
    live.press("down enter");
    live.write("ask the town");
    live.press("enter");
    assert_eq!(live.group("hours"), "Needs you");
}

/// 620 wide: the picker has the width of the list, at the right edge of the row's button.
pub fn plans_order_picker_narrow() {
    check(
        "plans-order-picker-narrow",
        scenes::plans_order_picker_narrow(),
        &[],
    );
    let mut live = Live::open(scenes::plans_order_picker_narrow());
    let [picker, button] = ["plan-picker", "plan-button-mail"].map(|id| live.find(id).bounds());
    assert_eq!(picker.right(), button.right());
    assert!(picker.left() >= px(228.), "{picker:?}");
}

/// What the app won't write says why, and the picker or the row is as it was.
pub fn plans_order_refused() {
    let mut live = Live::open(scenes::plans_order_free());
    let before = live.text("mail");
    (live.scene.borrow().core).fail_next_order(OrderFailure::NotWritten);
    live.press("down tab enter");
    live.choose("Add a wait…");
    live.press("enter");
    let line = live.plans().undo.expect("the line that says why");
    assert_eq!(live.find("undo-line").role(), Some(Role::Alert));
    assert_eq!(live.text("mail"), before);
    assert_eq!(live.group("mail"), "Can start");
    assert_eq!(live.focus(), "plan-mail", "{line:?}");
    // The same again is written.
    live.press("tab enter");
    live.choose("Add a wait…");
    live.press("enter");
    assert_eq!(live.group("mail"), "Waits");
}

/// Two plans that wait for each other: "Do this first" on one of them ends it.
pub fn plans_order_do_this_first() {
    let circle = |live: &Live| {
        let p = live.plans();
        let mut groups = p.groups.iter();
        groups.any(|g| g.title == "Waits" && g.spoken.contains("wait for each other"))
    };
    let mut live = Live::open(scenes::plans_order_circle());
    assert!(circle(&live));
    live.apply(Action::PlanAt("shelf".into()));
    live.press("tab tab");
    assert_eq!(live.focus(), "plan-button-shelf");
    live.press("enter");
    assert_eq!(live.group("shelf"), "Can start");
    assert_eq!(live.focus(), "plan-shelf");
    assert_eq!(
        sentence(&row(&live.plans(), "print")),
        "Waits for A barcode on every shelf"
    );
    // The mouse ends the other one too: its two plans wait through a part.
    live.click("plan-button-refund");
    assert!(!circle(&live));
    live.click("undo");
    assert!(circle(&live));
}

/// The tab of a project with an order: its groups, one stop of Tab, and no buttons on the rows.
pub fn project_plans_order() {
    let mut live = Live::open(scenes::plans_order_opened());
    live.apply(Action::OpenProject(SHOP.into()));
    let p = live.tab().plans;
    assert!(p.has_order && p.sort.is_none() && p.opened.is_none());
    let all = live.elements();
    let of = |role: Role| -> Vec<String> {
        let these = all.iter().filter(|e| e.role() == Some(role));
        these.filter_map(|e| e.label().map(str::to_owned)).collect()
    };
    let headings: Vec<&String> = p.groups.iter().map(|g| &g.spoken).collect();
    let spoken = p.groups.iter().flat_map(|g| &g.rows).map(|r| &r.spoken);
    let spoken: Vec<&String> = spoken.collect();
    assert_eq!(of(Role::Heading).iter().collect::<Vec<_>>(), headings);
    assert_eq!(of(Role::ListItem).iter().collect::<Vec<_>>(), spoken);
    let ids = |e: &ElementSnapshot| match e.path().last() {
        Some(ElementId::Name(id)) => id.starts_with("plan-more-") || id.starts_with("plan-button-"),
        _ => false,
    };
    assert!(!all.iter().any(ids), "the rows here have no buttons");

    // The keys go from plan to plan, and Return opens one beside the list.
    live.click("project-plan-orders");
    assert_eq!(live.tab().plans.opened.unwrap().file, "orders");
    let icons = live.colours("project-plan-icons", 8.);
    live.press("down down");
    assert_eq!(live.focus(), "project-plan-icons");
    assert!(
        live.colours("project-plan-icons", 8.) == icons,
        "its ring covers nothing of the row"
    );
    live.press("enter");
    assert_eq!(live.tab().plans.opened.unwrap().file, "icons");
    assert_eq!(live.focus(), "project-plan-icons");
    let mut rows = Vec::new();
    for _ in 0..40 {
        live.press("tab");
        let at = live.focus();
        if at.starts_with("project-plan-") {
            rows.push(at);
            break;
        }
    }
    assert_eq!(rows, ["project-plan-icons"], "one row in the whole round");

    // Order, Name and Updated: by name each plan has a row that says where it stands.
    for (id, sort) in [
        ("files-order-name", Some(FileOrder::Name)),
        ("files-order-date", Some(FileOrder::Recent)),
        ("files-order-plan", None),
    ] {
        live.click(id);
        assert_eq!(live.tab().plans.sort, sort);
    }

    // A project where nothing waits has the two it had.
    let mut live = Live::open(scenes::project_plans());
    assert!(!live.tab().plans.has_order);
    assert!(live.try_find("files-order-plan").is_none());
    assert!(live.try_find("files-order-name").is_some());
}

/// An opened plan: the box says how it stands to the others, and each name leads to its plan.
/// The way back is to the row it was opened from.
pub fn plans_order_opened() {
    let scene = scenes::plans_order_opened();
    let label = "Spring launch, from the first letter to the open door";
    check(
        "plans-order-opened",
        scene,
        &[
            label,
            "Waits for. Order online. In progress, 52 of 101 done.",
            "Order online",
            "Parts. Photos of the products. A letter to the neighbours.",
            "Photos of the products",
            "Open full plan",
        ],
    );
    let mut live = Live::open(scenes::plans_order_opened());
    let links = |live: &mut Live| -> Vec<(String, String)> {
        let all = live.elements();
        let links = all.iter().filter(|e| e.role() == Some(Role::Link));
        links
            .filter_map(|e| match e.path().last() {
                Some(ElementId::Name(id)) => Some((id.to_string(), e.label()?.to_owned())),
                _ => None,
            })
            .collect()
    };
    let all = links(&mut live);
    let names: Vec<&str> = all.iter().map(|(_, name)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Order online",
            "Photos of the products",
            "A letter to the neighbours"
        ]
    );
    // By mouse to a part, and by keys from there to its whole.
    live.click(&all[1].0);
    let opened = |live: &Live| live.tab().plans.opened.expect("an opened plan");
    assert_eq!(opened(&live).file, "photos");
    let whole = links(&mut live);
    assert_eq!(whole[0].1, label);
    live.tab_to(&whole[0].0);
    live.press("enter");
    assert_eq!(opened(&live).file, "spring");

    // The button of the wait, and the menu and the picker of the plan that is open.
    let mut live = Live::open(scenes::plans_order_opened());
    let before = live.text("spring");
    live.click("plan-more-spring");
    live.press_line("Add a wait…");
    let [picker, more] = ["plan-picker", "plan-more-spring"].map(|id| live.find(id).bounds());
    assert_eq!(picker.right(), more.right());
    live.write("icons");
    live.press("enter");
    let waits = opened(&live).rows[0].items.len();
    assert_eq!(waits, 2);
    live.press(UNDO);
    assert_eq!(live.text("spring"), before);
    let remove = opened(&live).rows[0].items[0].button.clone().unwrap();
    live.click(&format!("plan-box-{}", remove.spoken));
    assert!(live.text("spring").contains("Waits for: nothing"));
    assert_eq!(live.group_in_tab("spring"), "Can start");

    // Back on Plans the keys are at the plan it was opened from.
    live.apply(Action::BackToPlans);
    assert_eq!(live.focus(), "plan-spring");
}

/// The buttons of the box with the keys: what they did is there at once, the focus is on the
/// row of the plan, and a second Return does nothing more.
pub fn plans_order_box_buttons() {
    let press = |live: &mut Live, id: &str| {
        live.tab_to(id);
        live.press("enter");
    };
    let mut live = Live::open(scenes::plans_order_box("reader"));
    press(&mut live, "plan-box-I did it: buy the card reader");
    assert_eq!(live.group_in_tab("reader"), "Can start");
    assert_eq!(live.focus(), "project-plan-reader");
    let text = live.text("reader");
    assert!(text.contains("done: buy the card reader"), "{text}");

    let mut live = Live::open(scenes::plans_order_box("shelf"));
    let first = live.tab().plans.opened.unwrap().rows[0].items[0].clone();
    let first = first.button.expect("Do this first");
    assert_eq!(first.label, "Do this first");
    press(&mut live, &format!("plan-box-{}", first.spoken));
    assert_eq!(live.group_in_tab("shelf"), "Can start");
    assert_eq!(live.focus(), "project-plan-shelf");
    live.press(UNDO);
    assert_eq!(live.group_in_tab("shelf"), "Waits");

    // A part is taken out of its whole, and has its own row.
    let mut live = Live::open(scenes::plans_order_box("neighbours"));
    let remove = live.tab().plans.opened.unwrap();
    let remove = remove.rows.iter().flat_map(|r| &r.items);
    let remove = remove.filter_map(|i| i.button.as_ref()).next().unwrap();
    assert_eq!(remove.label, "Remove");
    press(&mut live, &format!("plan-box-{}", remove.spoken));
    assert_eq!(live.group_in_tab("neighbours"), "Not started");
    assert_eq!(live.focus(), "project-plan-neighbours");
}

/// A plan of a team that waits for one which only its owner sees, with a wait to remove.
pub fn plans_order_shared() {
    check(
        "plans-order-shared",
        scenes::plans_order_shared(),
        &["Waits for. @Ana: a private plan. Only Ana can see that plan and say when it is done."],
    );
}

/// 620 wide: the opened plan stands under its row, and a part under the row of its whole.
pub fn plans_order_opened_narrow() {
    check(
        "plans-order-opened-narrow",
        scenes::plans_order_opened_narrow(),
        &["Parts. Photos of the products. A letter to the neighbours."],
    );
    let mut live = Live::open(scenes::plans_order_opened_narrow());
    for (plan, under) in [("spring", "spring"), ("refunds", "orders")] {
        live.apply(Action::OpenPlanFile(SHOP.into(), plan.into()));
        let row = live.find(&format!("project-plan-{under}")).bounds();
        let panel = live.find("plan-opened").bounds();
        assert_eq!(panel.top(), row.bottom(), "{plan}");
        assert!(
            panel.left() >= px(228.) && panel.right() <= px(620.),
            "{panel:?}"
        );
    }
    // The words that have no room beside a title begin under it.
    let [one, two] = ["Waits", "Not started"].map(|g| format!("plans-group-{g}"));
    let title = |live: &mut Live, id: &str| {
        let all = live.colours(id, 2.);
        let width = (f32::from(live.find(id).bounds().size.width - px(4.)) * 2.) as usize;
        let mut ink = (all.iter().enumerate()).filter(|(at, c)| at % width < 100 && **c != all[0]);
        ink.next().expect("a title").0 / width
    };
    let [one, two] = [one, two].map(|id| title(&mut live, &id));
    assert!(one.abs_diff(two) < 4, "{one} {two}");
}

/// Each plan of every state, opened: nothing in the box leaves the panel, and what can be pressed
/// has a name of its own.
pub fn plans_order_boxes() {
    let mut live = Live::open(scenes::plans_order_box("spring"));
    let p = live.tab().plans;
    let files = p
        .groups
        .iter()
        .flat_map(|g| &g.rows)
        .map(|r| r.file.clone());
    let files: Vec<String> = files.collect();
    assert!(files.len() > 25, "{files:?}");
    for file in files
        .iter()
        .map(String::as_str)
        .chain(["home", "poster", "neighbours"])
    {
        live.apply(Action::OpenPlanFile(SHOP.into(), file.into()));
        let opened = live.tab().plans.opened.expect("an opened plan");
        assert_eq!(opened.file, file);
        let panel = live.find("plan-opened").bounds();
        let mut names = std::collections::HashSet::new();
        for e in live.elements() {
            let Some(ElementId::Name(id)) = e.path().last() else {
                continue;
            };
            if !(id.starts_with("plan-link-") || id.starts_with("plan-box-")) {
                continue;
            }
            names.insert(id.clone());
            let b = e.bounds();
            assert!(
                b.left() >= panel.left() && b.right() <= panel.right(),
                "{file}: {e:?}"
            );
        }
        let items: Vec<_> = opened.rows.iter().flat_map(|r| &r.items).collect();
        let pieces = items
            .iter()
            .flat_map(|i| i.words.iter().chain(i.under.iter().flatten()));
        let of = |start: &str| names.iter().filter(|n| n.starts_with(start)).count();
        // Two of one name would be found as one.
        assert_eq!(
            of("plan-link-"),
            pieces.filter(|p| p.open.is_some()).count(),
            "{file}: every name leads to its plan"
        );
        let buttons = items.iter().filter(|i| i.button.is_some()).count();
        assert_eq!(of("plan-box-"), buttons, "{file}");
    }
}
