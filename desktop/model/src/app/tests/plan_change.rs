//! A person changes the order of plans: the menu, the pickers, the change on its way, what is
//! told after it, and Undo. testkit's fake core answers, by the same rules as the real one.

use super::plans::{ana, listing, press, project, text};
use super::*;
use crate::plans::{
    PickPersonProps, PickPlanProps, PlanAsk, PlanGestureProps, PlanMenuProps, PlanOpenedProps,
    PlanPickerBody, PlanPickerProps, PlanRowProps, PlansOrder,
};
use crate::props::Action;
use crate::sessions::{SessionsKey, UndoLineProps};
use rules::plan_order as words;
use serde_json::{Value, json};
use std::collections::VecDeque;
use testkit::core::{FakeCore, OrderFailure};

const ONLINE: &str = "# Order online\n\n- [x] Basket\n- [x] Prices\n- [ ] Pay\n";
const MAIL: &str = "# Send a mail when it is ready\n\n- [ ] Write it\n";
const ASK: &str = "# Ask how it tasted\n\nWaits for: plans/mail.md\n\n- [ ] Ask\n";
const HOURS: &str = "# Opening hours on holidays\n";

const SHOP: [(&str, &str, &str); 4] = [
    ("f1", "plans/online.md", ONLINE),
    ("f2", "plans/mail.md", MAIL),
    ("f3", "plans/ask.md", ASK),
    ("f4", "plans/hours.md", HOURS),
];

/// The app beside a core that has these plans.
struct Shop {
    m: AppModel,
    core: std::sync::Arc<FakeCore>,
}

fn at(minutes_ago: i64) -> api::Time {
    api::Time(T0.0 - minutes_ago * 60_000)
}

fn shop(files: &[(&str, &str, &str)]) -> Shop {
    shop_in(
        files,
        listing(&[], &[project("p1", "shop", &[], None)], &[]),
    )
}

fn shop_in(files: &[(&str, &str, &str)], m: AppModel) -> Shop {
    let core = FakeCore::demo(T0.into());
    for (n, (file, path, text)) in files.iter().enumerate() {
        core.put_plan(("p1", "shop"), file, path, text, at(n as i64 + 1));
    }
    let mut s = Shop { m, core };
    s.read();
    s
}

impl Shop {
    /// The core answers these requests, and those that the app sends after them.
    fn answers(&mut self, out: &[Out]) {
        let mut waiting = VecDeque::from(asks(out));
        while let Some(ask) = waiting.pop_front() {
            waiting.extend(asks(&self.answers_one(&ask)));
        }
    }

    fn answers_one(&mut self, ask: &Ask) -> Vec<Out> {
        let (status, body) = self.core.answer(&api::socket::SocketRequest {
            id: ask.id,
            method: ask.method,
            path: ask.path.clone(),
            body: ask.body.clone(),
        });
        let id = ask.id;
        let now = T0;
        self.m.update(Msg::Answer {
            id,
            status,
            body,
            now,
        })
    }

    /// The app reads the plans again.
    fn read(&mut self) {
        let mut out = Vec::new();
        self.m.read_plans(&mut out, T0);
        self.answers(&out);
    }

    fn press(&mut self, action: Action) -> Vec<Out> {
        press(&mut self.m, action)
    }

    /// Presses something, and the core answers.
    fn does(&mut self, action: Action) {
        let out = self.press(action);
        self.answers(&out);
    }

    fn row(&self, file: &str) -> PlanRowProps {
        let groups = self.m.plans_props(T0).groups;
        let mut rows = groups.into_iter().flat_map(|g| g.rows);
        rows.find(|r| r.file == file).expect("a row")
    }

    /// The group and the sentence of a plan.
    fn stands(&self, file: &str) -> String {
        let groups = self.m.plans_props(T0).groups;
        let g = groups
            .iter()
            .find(|g| g.rows.iter().any(|r| r.file == file));
        let title = g.expect("a group").title.clone();
        format!("{title}: {}", text(&self.row(file).sentence))
    }

    /// The titles of the groups with their plans, from the top.
    fn order(&self) -> Vec<(String, Vec<String>)> {
        let groups = self.m.plans_props(T0).groups.into_iter();
        groups
            .map(|g| (g.title, g.rows.into_iter().map(|r| r.file).collect()))
            .collect()
    }

    fn line(&self) -> Option<UndoLineProps> {
        self.m.plans_props(T0).undo
    }

    /// The dark line with its button, and a cross for its close mark.
    fn told(&self) -> String {
        let Some(line) = self.line() else {
            return "-".into();
        };
        let button = line.button.map(|b| format!(" [{}]", b.label));
        let close = if line.close.is_some() { " x" } else { "" };
        assert_eq!(line.alert, !close.is_empty());
        format!("{}{}{close}", line.text, button.unwrap_or_default())
    }

    fn open_menu(&mut self, file: &str) -> PlanMenuProps {
        let more = self.row(file).more.expect("…");
        assert!(self.press(more.action).is_empty());
        self.menu().expect("a menu")
    }

    fn menu(&self) -> Option<PlanMenuProps> {
        match self.m.plans_props(T0).gesture {
            Some(PlanGestureProps::Menu(menu)) => Some(menu),
            _ => None,
        }
    }

    /// Opens the menu of a plan and presses one of its lines.
    fn choose(&mut self, file: &str, words: &str) -> Vec<Out> {
        let menu = self.open_menu(file);
        let line = menu.lines.into_iter().find(|l| l.words == words);
        self.press(line.expect(words).action)
    }

    fn picker(&self) -> Option<PlanPickerProps> {
        match self.m.plans_props(T0).gesture {
            Some(PlanGestureProps::Picker(picker)) => Some(*picker),
            _ => None,
        }
    }

    fn plans(&self) -> PickPlanProps {
        match self.picker().expect("a picker").body {
            PlanPickerBody::Plans(plans) => plans,
            PlanPickerBody::Person(_) => panic!("the list of plans"),
        }
    }

    fn person(&self) -> PickPersonProps {
        match self.picker().expect("a picker").body {
            PlanPickerBody::Person(person) => person,
            PlanPickerBody::Plans(_) => panic!("Who and What"),
        }
    }

    /// The lines of the picker: `>` at the one the keys are at, `(…)` around what is grey.
    fn picks(&self) -> Vec<String> {
        let plans = self.plans();
        let lines = plans.lines.iter().chain(&plans.person);
        lines
            .map(|l| {
                let at = if l.at { "> " } else { "" };
                let words = match l.under.as_str() {
                    "" => l.name.clone(),
                    under => format!("{}: {under}", l.name),
                };
                match l.action {
                    Some(_) => format!("{at}{words}"),
                    None => format!("{at}({words})"),
                }
            })
            .collect()
    }

    fn returns(&mut self) -> Vec<Out> {
        let action = self.picker().expect("a picker").on_return;
        self.press(action.expect("something to choose"))
    }

    fn opened(&self) -> PlanOpenedProps {
        let project = self.m.project_plans_props(T0);
        project.opened.expect("an opened plan")
    }
}

fn menu_words(menu: &PlanMenuProps) -> String {
    let words = menu.lines.iter().map(|l| {
        let begins = if l.begins { "| " } else { "" };
        let at = if l.at { "> " } else { "" };
        format!("{begins}{at}{}", l.words)
    });
    words.collect::<Vec<_>>().join(" · ")
}

#[test]
fn a_wait_is_added_from_the_menu_and_undone() {
    let mut s = shop(&SHOP);
    assert_eq!(s.stands("f2"), "Can start: Written by hand");
    assert_eq!(
        s.row("f2").more.expect("…").spoken,
        "More for Send a mail when it is ready"
    );
    let menu = s.open_menu("f2");
    assert_eq!(
        menu_words(&menu),
        "> Open plan · | Add a wait… · Make it part of…"
    );
    assert!(s.press(menu.lines[1].action.clone()).is_empty());

    let picker = s.picker().expect("a picker");
    assert_eq!(picker.title, "What must be done first?");
    assert_eq!(
        text(&picker.about),
        "Send a mail when it is ready waits for…"
    );
    assert!(picker.about[0].name && !picker.about[1].name);
    let spoken = "What must be done first? Send a mail when it is ready waits for…";
    assert_eq!(picker.spoken, spoken);
    let lines = [
        "> Order online: In progress, 2 of 3 done",
        "Opening hours on holidays: Not started",
        "(Ask how it tasted: Already waits for this one)",
        "Something a person does…",
    ];
    assert_eq!(s.picks(), lines);
    let grey = "Ask how it tasted. Can’t be chosen: already waits for this one.";
    assert_eq!(s.plans().lines[2].spoken, grey);
    assert_eq!(
        s.plans().lines[0].spoken,
        "Order online. In progress, 2 of 3 done."
    );

    let out = s.returns();
    let ask = ask_for(&out, "/files/f2/order");
    assert_eq!(ask.path, "/v0/local/projects/p1/files/f2/order");
    assert_eq!(ask.body, Some(json!({"change": "wait_for", "plan": "f1"})));
    // It closed; the plan stays the one the keys are at.
    assert!(s.picker().is_none());
    assert_eq!(s.m.plans_props(T0).stop.as_deref(), Some("f2"));
    assert_eq!(s.told(), "-");
    s.answers(&out);

    assert_eq!(s.stands("f2"), "Waits: Waits for Order online, 2 of 3 done");
    assert_eq!(
        s.told(),
        "Send a mail when it is ready now waits for Order online. [Undo]"
    );
    assert_eq!(s.m.plans_props(T0).stop.as_deref(), Some("f2"));

    let out = s.press(Action::Undo);
    let ask = ask_for(&out, "/files/f2/restore");
    assert_eq!(s.told(), "-");
    assert!(!s.m.can_change_plans(), "one at a time");
    s.answers(&[Out::Ask(ask)]);
    assert_eq!(s.core.plan_text("f2"), MAIL);
    assert_eq!(s.stands("f2"), "Can start: Written by hand");
    assert_eq!(s.told(), "-");
    assert!(s.m.can_change_plans());
}

#[test]
fn each_change_is_told_as_it_was_saved() {
    let two = "# Paper bags\n\nWaits for: the owner: buy bags, @luis: print them\n";
    let alone = "# Card readers\n\nWaits for: the owner: buy the card reader\n";
    let mut s = shop(&[
        ("f1", "plans/online.md", "# Order online\n"),
        ("f2", "personal/plans/bags.md", two),
        ("f3", "personal/plans/cards.md", alone),
        (
            "f4",
            "plans/ask.md",
            "# Ask how it tasted\n\nWaits for: plans/online.md\n",
        ),
        ("f5", "plans/spring.md", "# Spring launch\n"),
    ]);
    // "I did it" on the row.
    let button = s.row("f3").button.expect("a button");
    assert_eq!((button.label.as_str(), button.enabled), ("I did it", true));
    assert_eq!(button.spoken, "I did it: buy the card reader");
    s.does(button.action);
    assert_eq!(
        s.told(),
        "Done: buy the card reader. Card readers can start. [Undo]"
    );
    assert_eq!(s.stands("f3"), "Can start: Done: buy the card reader");

    let out = s.choose("f4", "Make it part of…");
    assert!(out.is_empty());
    assert_eq!(s.picker().unwrap().title, "Which plan does it belong to?");
    assert!(s.plans().person.is_none());
    let spring = s
        .plans()
        .lines
        .into_iter()
        .find(|l| l.name == "Spring launch");
    s.does(spring.unwrap().action.expect("it can be chosen"));
    assert_eq!(
        s.told(),
        "Ask how it tasted is now part of Spring launch. [Undo]"
    );
    // Under Status a part has its place in the row of its whole.
    s.press(Action::SetPlansOrder(PlansOrder::ByProject));
    let out = s.choose("f4", "Remove from Spring launch");
    s.answers(&out);
    assert_eq!(
        s.told(),
        "Ask how it tasted is no longer part of Spring launch. [Undo]"
    );

    let out = s.choose("f1", "Mark done");
    let body = ask_for(&out, "/order").body;
    assert_eq!(body, Some(json!({"change": "done", "day": "2026-12-13"})));
    s.answers(&out);
    assert_eq!(
        s.told(),
        "Order online is marked done. Ask how it tasted can start. [Undo]"
    );
    let out = s.choose("f1", "Not done after all");
    s.answers(&out);
    assert_eq!(s.told(), "Order online is not done after all. [Undo]");
    let out = s.choose("f4", "Remove wait for Order online");
    s.answers(&out);
    assert_eq!(
        s.told(),
        "Ask how it tasted no longer waits for Order online. [Undo]"
    );
    assert_eq!(
        s.core.plan_text("f4"),
        "# Ask how it tasted\n\nWaits for: nothing\n"
    );
}

#[test]
fn a_plan_in_a_circle_is_put_first() {
    let mut s = shop(&[
        (
            "f1",
            "plans/labels.md",
            "# Print labels\n\nWaits for: plans/codes.md\n",
        ),
        (
            "f2",
            "plans/codes.md",
            "# A barcode on every shelf\n\nWaits for: plans/labels.md\n",
        ),
    ]);
    let button = s.row("f2").button.expect("a button");
    assert_eq!(button.label, "Do this first");
    let spoken = "Do this first: A barcode on every shelf. Takes away its wait for Print labels.";
    assert_eq!(button.spoken, spoken);
    s.does(button.action);
    assert_eq!(
        s.told(),
        "A barcode on every shelf no longer waits for Print labels. [Undo]"
    );
    assert_eq!(s.stands("f2"), "Can start: Written by hand");
}

#[test]
fn the_opened_plan_has_the_same_menu_and_buttons_in_its_box() {
    let mut s = shop(&SHOP);
    s.press(Action::OpenPlanFile("p1".into(), "f3".into()));
    let opened = s.opened();
    let more = opened.more.expect("…");
    let row = &opened.rows[0];
    let button = row.items[0].button.clone().expect("a button");
    assert_eq!(row.title.as_deref(), Some("Waits for"));
    assert_eq!(button.label, "Remove wait");
    assert_eq!(
        button.spoken,
        "Remove wait for Send a mail when it is ready"
    );
    // No row of the tab has a menu or a button.
    let tab = s.m.project_plans_props(T0);
    let mut rows = tab.groups.iter().flat_map(|g| &g.rows);
    assert!(rows.all(|r| r.more.is_none() && r.button.is_none()));

    s.press(more.action);
    let Some(PlanGestureProps::Menu(menu)) = s.m.project_plans_props(T0).gesture else {
        panic!("a menu");
    };
    let full = Action::OpenFileFullScreen("p1".into(), "f3".into());
    assert_eq!(menu.lines[0].action, full);
    assert_eq!(menu.on_return, Some(full));

    s.does(button.action);
    assert_eq!(
        s.told(),
        "Ask how it tasted no longer waits for Send a mail when it is ready. [Undo]"
    );
    assert!(s.m.project_plans_props(T0).gesture.is_none());
    assert_eq!(s.opened().state.words, "Can start");
}

#[test]
fn a_part_is_taken_out_of_its_whole_in_the_box() {
    let part = "# Ask how it tasted\n\nPart of: plans/spring.md\n";
    let mut s = shop(&[
        ("f1", "plans/spring.md", "# Spring launch\n"),
        ("f2", "plans/ask.md", part),
    ]);
    s.press(Action::OpenPlanFile("p1".into(), "f2".into()));
    let rows = s.opened().rows;
    let mut buttons = rows
        .iter()
        .flat_map(|r| &r.items)
        .filter_map(|i| i.button.clone());
    let button = buttons.next().expect("a button");
    assert_eq!(button.label, "Remove");
    assert_eq!(button.spoken, "Remove from Spring launch");
    s.does(button.action);
    let told = "Ask how it tasted is no longer part of Spring launch. [Undo]";
    assert_eq!(s.told(), told);
    s.does(Action::Undo);
    assert_eq!(s.core.plan_text("f2"), part);
}

#[test]
fn a_session_that_saves_the_plan_and_an_older_core_leave_nothing_to_change() {
    let mut s = shop(&SHOP);
    s.core.session_saves_plan("f3");
    s.read();
    let menu = s.open_menu("f3");
    assert_eq!(menu_words(&menu), "> Open plan · | Start anyway");
    s.press(Action::OpenPlanFile("p1".into(), "f3".into()));
    let rows = s.opened().rows;
    assert!(
        rows.iter()
            .flat_map(|r| &r.items)
            .all(|i| i.button.is_none())
    );

    // A core that sends no lines knows no such change.
    let mut plan = testkit::example("local.plans")["plans"][0].clone();
    plan["project"] = json!({"id": "p1", "name": "shop"});
    plan["file"] = json!("f1");
    plan.as_object_mut().unwrap().remove("order");
    let mut out = Vec::new();
    s.m.read_plans(&mut out, T0);
    let plans = json!({"server_time": T0.0, "plans": [plan]});
    answer(&mut s.m, &ask_for(&out, "/local/plans"), plans);
    s.press(Action::ShowPlans);
    assert_eq!(s.row("f1").more, None);
    assert!(s.press(change("f1", PlanAsk::Done)).is_empty());
}

fn change(file: &str, ask: PlanAsk) -> Action {
    Action::ChangePlan {
        project: "p1".into(),
        file: file.into(),
        ask,
    }
}

#[test]
fn the_keys_go_through_the_menu_and_the_picker() {
    let mut s = shop(&SHOP);
    let step = |s: &mut Shop, down| assert!(s.press(Action::StepPlanGesture { down }).is_empty());
    s.open_menu("f2");
    step(&mut s, true);
    let menu = s.menu().unwrap();
    assert_eq!(
        menu_words(&menu),
        "Open plan · | > Add a wait… · Make it part of…"
    );
    s.press(menu.on_return.unwrap());

    // What can't be chosen is reached too, and Return does nothing there.
    step(&mut s, true);
    step(&mut s, true);
    assert_eq!(
        s.picks()[2],
        "> (Ask how it tasted: Already waits for this one)"
    );
    assert_eq!(s.picker().unwrap().on_return, None);
    step(&mut s, true);
    step(&mut s, true);
    assert_eq!(s.picks()[3], "> Something a person does…");
    let back = Some(Action::PickPerson { open: true });
    assert_eq!(s.picker().unwrap().on_return, back);

    // A search puts the keys at the first that can be chosen.
    s.press(Action::SetPlanPickSearch("HOL".into()));
    let found = [
        "> Opening hours on holidays: Not started",
        "Something a person does…",
    ];
    assert_eq!(s.picks(), found);
    s.press(Action::SetPlanPickSearch("bread".into()));
    assert_eq!(s.picks(), ["Something a person does…"]);
    assert_eq!(s.plans().message.as_deref(), Some(words::NO_PLAN_FOUND));
    assert_eq!(s.picker().unwrap().on_return, None);
    // The only plan of a project: nothing was looked for.
    let mut alone = shop(&SHOP[..1]);
    alone.choose("f1", "Add a wait…");
    assert_eq!(alone.picks(), ["Something a person does…"]);
    assert_eq!(alone.plans().message, None);

    // "…" again and Escape close it.
    s.press(Action::DismissOverlay);
    assert!(s.picker().is_none());
    s.open_menu("f2");
    s.press(s.row("f2").more.unwrap().action);
    assert!(s.menu().is_none());
}

#[test]
fn no_row_moves_under_a_menu_or_a_picker() {
    let mut s = shop(&SHOP);
    let before = s.order();
    s.open_menu("f2");
    assert!(s.row("f2").marked && !s.row("f1").marked);
    s.press(s.menu().unwrap().lines[1].action.clone());
    // Meanwhile an agent works on two plans, and writes another one.
    s.core.put_plan(
        ("p1", "shop"),
        "f3",
        "plans/ask.md",
        "# Ask how it tasted\n\n- [x] Ask\n- [ ] Read\n",
        at(0),
    );
    s.core.put_plan(
        ("p1", "shop"),
        "f5",
        "plans/stock.md",
        "# Count the stock\n",
        at(0),
    );
    s.read();
    assert_eq!(s.order(), before);
    assert_eq!(
        s.row("f3").progress.map(|p| p.done),
        Some(1),
        "as it is now"
    );
    let picks = s.picks();
    assert_eq!(
        picks[0], "> Order online: In progress, 2 of 3 done",
        "the choice stays"
    );
    assert!(
        picks.contains(&"Count the stock: Not started".to_owned()),
        "{picks:?}"
    );
    s.press(Action::DismissOverlay);
    assert_ne!(s.order(), before);
    assert_eq!(s.stands("f3"), "In progress: Now: Read");
    assert!(!s.row("f2").marked);
}

#[test]
fn a_plan_that_goes_away_meanwhile_is_not_chosen() {
    let mut s = shop(&SHOP);
    s.choose("f2", "Add a wait…");
    // The chosen one is gone: nothing else takes its place.
    s.core.remove_plan("f1");
    s.read();
    assert_eq!(s.plans().message.as_deref(), Some(words::PICKED_IS_GONE));
    assert!(s.plans().lines.iter().all(|l| !l.at));
    assert_eq!(s.picker().unwrap().on_return, None);
    s.press(Action::StepPlanGesture { down: true });
    assert_eq!(s.plans().message, None);
    assert!(s.picks()[0].starts_with("> Opening hours"));

    // A new name is the same plan. The picker's own plan is gone: it closes and says so.
    s.core
        .put_plan(("p1", "shop"), "f2", "plans/post.md", MAIL, at(0));
    s.read();
    assert!(s.picker().is_some());
    s.core.remove_plan("f2");
    s.read();
    assert!(s.picker().is_none());
    assert_eq!(s.told(), format!("{} x", words::MOVED_OR_RENAMED));

    // A menu only closes.
    s.press(Action::CloseUndoLine);
    s.open_menu("f4");
    s.core.remove_plan("f4");
    s.read();
    assert!(s.menu().is_none());
    assert_eq!(s.told(), "-");
}

#[test]
fn it_closes_when_the_person_looks_at_something_else() {
    let looks: [Action; 4] = [
        Action::SetPlansSearch("mail".into()),
        Action::SetPlansOrder(PlansOrder::ByProject),
        Action::SelectLocalWorkspace,
        Action::ShowNow,
    ];
    for look in looks {
        let mut s = shop(&SHOP);
        s.open_menu("f2");
        s.press(look.clone());
        assert!(s.m.plan_gesture.is_none(), "{look:?}");
    }
    let looks: [Action; 3] = [
        Action::OpenFileFullScreen("p1".into(), "f2".into()),
        Action::OpenPlanFile("p1".into(), "f1".into()),
        Action::ShowPlans,
    ];
    for look in looks {
        let mut s = shop(&SHOP);
        s.press(Action::OpenPlanFile("p1".into(), "f2".into()));
        s.press(s.opened().more.expect("…").action);
        assert!(s.m.plan_gesture.is_some());
        s.press(look.clone());
        assert!(s.m.plan_gesture.is_none(), "{look:?}");
    }
    // "Start anyway" opens a terminal: the menu is closed after it.
    let mut s = shop(&SHOP);
    s.choose("f3", "Start anyway");
    assert!(s.menu().is_none());
}

#[test]
fn one_change_is_sent_at_a_time() {
    let mut s = shop(&SHOP);
    let first = s.press(change("f2", PlanAsk::WaitForPlan("f1".into())));
    assert_eq!(asks(&first).len(), 1);
    // Another row is pressed, and the same one again.
    assert!(s.press(change("f4", PlanAsk::Done)).is_empty());
    assert!(
        s.press(change("f2", PlanAsk::WaitForPlan("f1".into())))
            .is_empty()
    );
    let menu = s.open_menu("f4");
    let off = menu
        .lines
        .iter()
        .filter(|l| !l.enabled)
        .map(|l| l.words.as_str());
    assert_eq!(
        off.collect::<Vec<_>>(),
        ["Add a wait…", "Make it part of…", "Mark done"]
    );

    assert!(s.press(menu.lines[1].action.clone()).is_empty());
    assert!(s.picker().is_none() && s.menu().is_some());

    // The answer is told although a menu is open. Until the plans are read again nothing else
    // is sent, but Undo is: the core compares the file.
    let read = s.answers_one(&asks(&first)[0]);
    assert!(s.menu().is_some());
    assert_eq!(
        s.told(),
        "Send a mail when it is ready now waits for Order online. [Undo]"
    );
    assert!(s.press(change("f4", PlanAsk::Done)).is_empty());
    s.answers(&read);
    let out = s.press(change("f4", PlanAsk::Done));
    assert_eq!(asks(&out).len(), 1);
    // The next change closes the line of the one before.
    assert_eq!(s.told(), "-");
    let read = s.answers_one(&asks(&out)[0]);
    let undo = s.press(Action::Undo);
    s.answers(&undo);
    s.answers(&read);
    assert_eq!(s.core.plan_text("f4"), HOURS);
    assert!(s.m.can_change_plans());
}

#[test]
fn an_older_answer_changes_nothing() {
    let mut s = shop(&SHOP);
    // The plans were asked for before the change, and that answer comes last.
    let mut old = Vec::new();
    s.m.read_plans(&mut old, T0);
    let list = s.core.answer(&api::socket::SocketRequest {
        id: 1,
        method: Method::Get,
        path: "/v0/local/plans".into(),
        body: None,
    });
    let sent = s.press(change("f2", PlanAsk::WaitForPlan("f1".into())));
    let read = s.answers_one(&asks(&sent)[0]);
    answer(&mut s.m, &ask_for(&old, "/local/plans"), list.1);
    assert_eq!(s.stands("f2"), "Waits: Waits for Order online, 2 of 3 done");
    assert!(!s.m.can_change_plans(), "the newer read is on its way");
    s.answers(&read);
    assert_eq!(s.stands("f2"), "Waits: Waits for Order online, 2 of 3 done");
    // The answer to a change comes a second time.
    let ask = &asks(&sent)[0];
    s.press(Action::CloseUndoLine);
    let refused = Msg::Answer {
        id: ask.id,
        status: 409,
        body: Value::Null,
        now: T0,
    };
    assert!(s.m.update(refused).is_empty());
    assert_eq!(s.told(), "-");
}

#[test]
fn why_it_was_not_saved_is_told_once_the_plans_are_read_again() {
    let mut s = shop(&SHOP);
    let wait = || change("f2", PlanAsk::WaitForPlan("f1".into()));
    s.core.fail_next_order(OrderFailure::Changed);
    let out = s.press(wait());
    let read = s.answers_one(&asks(&out)[0]);
    assert_eq!(s.told(), "-", "not before the time of the change is known");
    s.core
        .put_plan(("p1", "shop"), "f2", "plans/mail.md", MAIL, at(58));
    s.answers(&read);
    let wanted = "Not saved: Send a mail when it is ready waits for Order online.";
    assert_eq!(
        s.told(),
        format!("{wanted} The plan was changed at 11:02. [Open plan] x")
    );
    let open = s.line().unwrap().button.unwrap().action;
    assert_eq!(open, Action::OpenPlanFile("p1".into(), "f2".into()));
    assert!(s.row("f2").marked);
    // It stays, until it is closed or the next change begins.
    s.m.update(Msg::Tick {
        now: T0 + Millis(600_000),
    });
    assert_ne!(s.told(), "-");
    s.core.fail_next_order(OrderFailure::NotWritten);
    let out = s.press(wait());
    assert_eq!(s.told(), "-");
    s.answers(&out);
    assert_eq!(
        s.told(),
        format!("{wanted} The file can’t be written. [Open plan] x")
    );
    s.press(Action::CloseUndoLine);
    assert_eq!(s.told(), "-");
    assert!(!s.row("f2").marked);

    // Another plan began to wait meanwhile, which the app doesn't know yet.
    s.core.put_plan(
        ("p1", "shop"),
        "f4",
        "plans/hours.md",
        "# Opening hours on holidays\n\nWaits for: plans/mail.md\n",
        at(3),
    );
    s.does(change("f2", PlanAsk::WaitForPlan("f4".into())));
    let why = "Not saved: Send a mail when it is ready waits for Opening hours on holidays. \
               Opening hours on holidays: already waits for this one. [Open plan] x";
    assert_eq!(s.told(), why);

    // The chosen plan is gone, and the app doesn't know it yet.
    s.core.remove_plan("f4");
    s.does(change("f2", PlanAsk::WaitForPlan("f4".into())));
    let why = format!("{} [Open plan] x", words::PICKED_IS_GONE);
    assert!(s.told().ends_with(&why), "{}", s.told());

    // The plan itself is gone: there is nothing to open.
    s.core.remove_plan("f3");
    s.does(change("f3", PlanAsk::NoWait("plans/mail.md".into())));
    let why = "Not saved: Ask how it tasted no longer waits for Send a mail when it is ready. \
               This plan was moved or renamed. x";
    assert_eq!(s.told(), why);
}

#[test]
fn an_undo_before_the_plans_are_read_again_is_told_too() {
    let mut s = shop(&SHOP);
    let out = s.press(change("f2", PlanAsk::WaitForPlan("f1".into())));
    let read = s.answers_one(&asks(&out)[0]);
    let out = s.press(Action::Undo);
    s.answers(&read);
    assert!(!s.m.can_change_plans(), "the Undo is on its way");
    // An editor wrote the file in between.
    let text = "# Send a mail when it is ready\n\nWaits for: plans/online.md\n";
    s.core
        .put_plan(("p1", "shop"), "f2", "plans/mail.md", text, at(58));
    s.answers(&out);
    let why = "Not saved: Send a mail when it is ready no longer waits for Order online. \
               The plan was changed at 11:02. [Open plan] x";
    assert_eq!(s.told(), why);
    assert!(s.m.can_change_plans());
}

#[test]
fn an_undo_that_comes_too_late_says_so() {
    let mut s = shop(&SHOP);
    s.does(change("f2", PlanAsk::WaitForPlan("f1".into())));
    // A step is ticked in these six seconds.
    let ticked = "# Send a mail when it is ready\n\nWaits for: plans/online.md\n\n- [x] Write it\n- [ ] Send it\n";
    s.core
        .put_plan(("p1", "shop"), "f2", "plans/mail.md", ticked, at(58));
    s.does(Action::Undo);
    let why = "Not saved: Send a mail when it is ready no longer waits for Order online. \
               The plan was changed at 11:02. [Open plan] x";
    assert_eq!(s.told(), why);
    assert_eq!(s.core.plan_text("f2"), ticked);

    // What somebody did is waited for again.
    let bags = "# Paper bags\n\nWaits for: the owner: buy bags\n";
    s.core
        .put_plan(("p1", "shop"), "f6", "personal/plans/bags.md", bags, at(1));
    s.read();
    s.does(change("f6", PlanAsk::DidIt("the owner: buy bags".into())));
    s.core.put_plan(
        ("p1", "shop"),
        "f6",
        "personal/plans/bags.md",
        "# Bags\n",
        at(57),
    );
    s.does(Action::Undo);
    let why = "Not saved: Paper bags waits for you: buy bags. The plan was changed at 11:03. \
               [Open plan] x";
    assert_eq!(s.told(), why);

    // Somebody took the plan away: there is nothing to open.
    s.does(change("f3", PlanAsk::NoWait("plans/mail.md".into())));
    s.core.remove_plan("f3");
    s.does(Action::Undo);
    let why = "Not saved: Ask how it tasted waits for Send a mail when it is ready. \
               This plan was moved or renamed. x";
    assert_eq!(s.told(), why);
}

#[test]
fn without_an_answer_the_plans_say_whether_it_was_saved() {
    let connect = |s: &mut Shop| {
        let out = s.m.update(Msg::Connected {
            core_version: "0.1.0".into(),
            compatible: true,
            now: T0,
        });
        s.answers(&[Out::Ask(ask_for(&out, "/local/plans"))]);
    };
    for written in [true, false] {
        let mut s = shop(&SHOP);
        let out = s.press(change("f2", PlanAsk::WaitForPlan("f1".into())));
        if written {
            let ask = &asks(&out)[0];
            s.core.answer(&api::socket::SocketRequest {
                id: ask.id,
                method: ask.method,
                path: ask.path.clone(),
                body: ask.body.clone(),
            });
        }
        // A read of the plans is lost with it, and says nothing about the change.
        s.m.read_plans(&mut Vec::new(), T0);
        assert!(asks(&s.m.update(Msg::Disconnected { now: T0 })).is_empty());
        assert_eq!(s.told(), "-", "nobody knows it yet");
        assert!(!s.m.can_change_plans());
        connect(&mut s);
        let told = match written {
            // Without Undo: the core's answer had it.
            true => "Send a mail when it is ready now waits for Order online.".to_owned(),
            false => format!(
                "Not saved: Send a mail when it is ready waits for Order online. {} [Open plan] x",
                Failure::lost().message
            ),
        };
        assert_eq!(s.told(), told);
        assert!(s.m.can_change_plans());
    }

    // The same for an Undo: one that was done is told by the row.
    let mut s = shop(&SHOP);
    s.does(change("f2", PlanAsk::WaitForPlan("f1".into())));
    let out = s.press(Action::Undo);
    let ask = asks(&out).remove(0);
    s.core.answer(&api::socket::SocketRequest {
        id: ask.id,
        method: ask.method,
        path: ask.path,
        body: ask.body,
    });
    s.m.update(Msg::Disconnected { now: T0 });
    connect(&mut s);
    assert_eq!(s.told(), "-");
    assert_eq!(s.stands("f2"), "Can start: Written by hand");
}

#[test]
fn the_same_change_twice_is_told_without_undo() {
    let mut s = shop(&SHOP);
    // An agent wrote the line already, and the app has not read it yet.
    let mail = "# Send a mail when it is ready\n\nWaits for: plans/online.md\n";
    s.core
        .put_plan(("p1", "shop"), "f2", "plans/mail.md", mail, at(0));
    s.does(change("f2", PlanAsk::WaitForPlan("f1".into())));
    assert_eq!(
        s.told(),
        "Send a mail when it is ready now waits for Order online."
    );
    s.m.update(Msg::Tick {
        now: T0 + Millis(6_000),
    });
    assert_eq!(s.m.undo_line_props(T0 + Millis(6_000)), None);
}

#[test]
fn the_line_stays_while_it_is_pointed_at_and_command_z_undoes() {
    let mut s = shop(&SHOP);
    s.does(change("f2", PlanAsk::WaitForPlan("f1".into())));
    s.m.update(Msg::PointUndoLine {
        on: true,
        now: T0 + Millis(5_000),
    });
    s.m.update(Msg::Tick {
        now: T0 + Millis(60_000),
    });
    let line = |s: &Shop, at: i64| s.m.undo_line_props(T0 + Millis(at)).is_some();
    assert!(line(&s, 60_000));
    // The screen with the line goes away, so nobody points at it any more.
    s.press(Action::ShowNow);
    s.m.update(Msg::Tick {
        now: T0 + Millis(61_000),
    });
    assert!(!line(&s, 61_000));

    s.press(Action::ShowPlans);
    s.read();
    s.does(change("f4", PlanAsk::Done));
    let key = |typing| Action::SessionsKey {
        key: SessionsKey::Undo,
        typing,
    };
    assert!(
        s.press(key(true)).is_empty(),
        "it belongs to the text field"
    );
    s.does(key(false));
    assert_eq!(s.core.plan_text("f4"), HOURS);
}

/// Ana signed in, with a project of her team.
fn team() -> AppModel {
    let mut m = listing(&[], &[project("p1", "shop", &[], Some("t1"))], &[]);
    account_read(&mut m, ana(false));
    m
}

fn members(names: &[&str]) -> Value {
    let mut answer = testkit::example("members");
    let member = answer["members"][0].clone();
    let members = names.iter().map(|name| {
        let mut member = member.clone();
        // The reader is in the list too.
        let me = testkit::example("me")["person"]["id"].clone();
        member["person"]["id"] = match *name {
            "Ana Ruiz" => me,
            name => json!(name),
        };
        member["person"]["name"] = json!(name);
        member
    });
    answer["members"] = members.collect();
    answer
}

/// The field Who, with `>` at the one who is chosen.
fn who(s: &Shop) -> Vec<String> {
    let who = s.person().who.into_iter().map(|w| match w.chosen {
        true => format!("> {}", w.name),
        false => w.name,
    });
    who.collect()
}

#[test]
fn something_a_person_does_is_waited_for() {
    let mut s = shop_in(&SHOP, team());
    let out = s.choose("f2", "Add a wait…");
    let ask = ask_for(&out, "/members");
    s.press(Action::PickPerson { open: true });
    // Before the team is there, the reader can be chosen.
    assert_eq!(who(&s), ["> You"]);
    answer(&mut s.m, &ask, members(&["Ana Ruiz", "Luis Rojas"]));
    assert_eq!(who(&s), ["> You", "Luis Rojas"]);

    let form = s.person();
    assert_eq!(
        (form.who_label.as_str(), form.what_label.as_str()),
        ("Who", "What")
    );
    assert_eq!((form.message, form.on_save), (None, None), "What is empty");
    s.press(Action::SetPlanPickWhat("  buy the test laptop ".into()));
    let out = s.returns();
    let body = json!({"change": "wait_for", "who": "@Ana", "what": "buy the test laptop"});
    assert_eq!(ask_for(&out, "/order").body, Some(body));
    s.answers(&out);
    let told = "Send a mail when it is ready now waits for you: buy the test laptop. [Undo]";
    assert_eq!(s.told(), told);
    assert_eq!(
        s.stands("f2"),
        "Needs you: Waits for you: buy the test laptop"
    );

    // Another person of the team.
    let out = s.choose("f2", "Add a wait…");
    answer(
        &mut s.m,
        &ask_for(&out, "/members"),
        members(&["Ana Ruiz", "Luis Rojas"]),
    );
    s.press(Action::PickPerson { open: true });
    s.press(s.person().who[1].action.clone());
    s.press(Action::SetPlanPickWhat("order two scanners".into()));
    assert_eq!(who(&s), ["You", "> Luis Rojas"]);
    let out = s.returns();
    s.answers(&out);
    let told = "Send a mail when it is ready now waits for @Luis: order two scanners. [Undo]";
    assert_eq!(s.told(), told);
    let out = s.choose("f2", "Remove wait for order two scanners");
    s.answers(&out);
    let told = "Send a mail when it is ready no longer waits for @Luis: order two scanners. [Undo]";
    assert_eq!(s.told(), told);
    let out = s.choose("f2", "Remove wait for buy the test laptop");
    s.answers(&out);
    let told = "Send a mail when it is ready no longer waits for you: buy the test laptop. [Undo]";
    assert_eq!(s.told(), told);
}

#[test]
fn what_a_person_does_that_is_too_long_can_not_be_saved() {
    let mut s = shop(&[("f1", "personal/plans/own.md", "# My own\n")]);
    s.choose("f1", "Add a wait…");
    s.press(Action::PickPerson { open: true });
    let form = |s: &mut Shop, what: String| {
        s.press(Action::SetPlanPickWhat(what));
        let form = s.person();
        (form.message, form.on_save.is_some())
    };
    assert_eq!(form(&mut s, "  ".into()), (None, false));
    assert_eq!(form(&mut s, "é".repeat(200)), (None, true));
    let too_long = (Some(words::ONE_LINE_ONLY.to_owned()), false);
    assert_eq!(form(&mut s, "é".repeat(201)), too_long);
    assert_eq!(form(&mut s, "buy\nbags".into()), too_long);
    assert_eq!(form(&mut s, "buy bags".into()), (None, true));
}

#[test]
fn a_line_names_a_person_so_that_nobody_else_is_meant() {
    // Two of the team are called Ana.
    let mut s = shop_in(&SHOP, team());
    let out = s.choose("f2", "Add a wait…");
    let names = ["Ana Ruiz", "ana Mora", "Luis \"Lu\" Rojas"];
    answer(&mut s.m, &ask_for(&out, "/members"), members(&names));
    s.press(Action::PickPerson { open: true });
    s.press(Action::SetPlanPickWhat("count".into()));
    let named = |s: &mut Shop, at: usize| {
        s.press(s.person().who[at].action.clone());
        let save = s.person().on_save.expect("Save");
        let Action::ChangePlan { ask, .. } = save else {
            panic!("a change");
        };
        match ask {
            PlanAsk::WaitForYou { who, .. } => who,
            PlanAsk::WaitForPerson { who, .. } => Some(who),
            ask => panic!("{ask:?}"),
        }
    };
    let all = [0, 1, 2].map(|at| named(&mut s, at).expect("a name"));
    assert_eq!(all, ["@Ana-Ruiz", "@ana-Mora", "@Luis"]);

    // Signs over a letter make no other name: `@Jose` would be read as José too.
    let mut s = shop_in(&SHOP, team());
    let out = s.choose("f2", "Add a wait…");
    let names = ["Ana Ruiz", "José Mora", "Jose Rojas"];
    answer(&mut s.m, &ask_for(&out, "/members"), members(&names));
    s.press(Action::PickPerson { open: true });
    s.press(Action::SetPlanPickWhat("count".into()));
    let all = [0, 1, 2].map(|at| named(&mut s, at).expect("a name"));
    assert_eq!(all, ["@Ana", "@José-Mora", "@Jose-Rojas"]);

    // While nobody knows who is in the team, the line has the whole name.
    let mut s = shop_in(&SHOP, team());
    let out = s.choose("f2", "Add a wait…");
    s.press(Action::PickPerson { open: true });
    s.press(Action::SetPlanPickWhat("count".into()));
    assert_eq!(named(&mut s, 0).as_deref(), Some("@Ana-Ruiz"));
    let refused = Msg::Answer {
        id: ask_for(&out, "/members").id,
        status: 503,
        body: Value::Null,
        now: T0,
    };
    s.m.update(refused);
    assert_eq!(named(&mut s, 0).as_deref(), Some("@Ana-Ruiz"));
    assert!(s.person().message.is_some());

    // A plan that only the reader sees needs no name; one that others read does.
    let own = ("f1", "personal/plans/own.md", "# My own\n");
    let shared = ("f2", "plans/ours.md", "# Ours\n");
    let ask = |s: &mut Shop, file: &str| {
        s.choose(file, "Add a wait…");
        s.press(Action::PickPerson { open: true });
        s.press(Action::SetPlanPickWhat("count".into()));
        s.person()
    };
    let mut s = shop_in(&[own, shared], team());
    let form = ask(&mut s, "f1");
    let you = PlanAsk::WaitForYou {
        who: None,
        what: "count".into(),
    };
    assert_eq!(form.on_save, Some(change("f1", you)), "signed in too");
    let mut s = shop(&[own, shared]);
    let form = ask(&mut s, "f1");
    s.does(form.on_save.expect("Save"));
    assert_eq!(s.told(), "My own now waits for you: count. [Undo]");
    assert_eq!(
        s.core.plan_text("f1"),
        "# My own\n\nWaits for: the owner: count\n"
    );
    let form = ask(&mut s, "f2");
    assert_eq!(form.on_save, None);
    let why = "A shared plan needs the name of the person who does it.";
    assert_eq!(form.message.as_deref(), Some(why));
    // Back leads to the plans.
    s.press(Action::PickPerson { open: false });
    assert_eq!(
        s.picks(),
        [
            "(My own: Only you can see it)",
            "> Something a person does…"
        ]
    );
}
