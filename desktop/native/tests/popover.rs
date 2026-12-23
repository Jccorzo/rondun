//! The macOS popover's behaviour, on the app's own views in a window that is never shown: what a
//! click does, and what stays where it is when a new menu comes.
//!
//! AppKit makes views only on the main thread, so this file has its own `main`
//! (`harness = false`). It answers the two calls nextest makes of a test binary: `--list` (one
//! line per test) and a test's name with `--exact`.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(target_os = "macos")]
mod macos {
    use desktop_model::clock::Millis;
    use desktop_model::menu::{
        self, Menu, MenuAction, MenuParts, MenuProject, MenuProvider, MenuRow, MenuSection,
        MenuSession, ViewChange, WorkingList,
    };
    use desktop_model::style::Tone;
    use desktop_native::popover::{Area, Offscreen};

    const T0: Millis = Millis(1_797_163_200_000);
    const MINUTE: Millis = Millis(60_000);

    fn row(section: MenuSection, id: &str, project: &str) -> MenuRow {
        MenuRow {
            text: format!("Title {id}"),
            detail: format!("Claude Code · {project}"),
            context: Some(MenuSession {
                project_id: format!("id-{project}"),
                project: project.into(),
                last_event_at: T0,
                reason: None,
            }),
            tone: Some(Tone::Ok),
            agent: Some("claude-code".into()),
            plan_badge: None,
            provenance: None,
            continue_action: None,
            section,
            action: open(id),
            separated: false,
        }
    }

    fn working(id: &str, project: &str) -> MenuRow {
        row(MenuSection::Active, id, project)
    }

    fn waiting(id: &str) -> MenuRow {
        row(MenuSection::Waiting, id, "alpha")
    }

    fn stopped(id: &str) -> MenuRow {
        let mut row = row(MenuSection::Attention, id, "alpha");
        row.context.as_mut().unwrap().reason = Some("Stopped: rate limit".into());
        row.continue_action = Some(MenuAction::ContinueWork(id.into()));
        row
    }

    fn open(id: &str) -> MenuAction {
        MenuAction::OpenWork(id.into())
    }

    fn fold(project: &str, open: bool) -> MenuAction {
        MenuAction::View(ViewChange::Project {
            id: format!("id-{project}"),
            open,
        })
    }

    fn provider(word: &str, name: &str, connected: bool) -> MenuProvider {
        MenuProvider {
            word: word.into(),
            name: name.into(),
            connected,
        }
    }

    /// The model's own menu with these rows in it, and their projects in the order they come.
    fn menu(rows: Vec<MenuRow>) -> Menu {
        let count = |s| rows.iter().filter(|r| r.section == s).count() as u32;
        let mut menu = menu::menu(&MenuParts {
            needs: (count(MenuSection::Attention), 0),
            ..MenuParts::default()
        });
        menu.rows.retain(|r| r.text != "No agent is working");
        for r in rows.iter().filter(|r| r.section == MenuSection::Active) {
            let c = r.context.as_ref().unwrap();
            if menu.projects.iter().all(|p| p.id != c.project_id) {
                menu.projects.push(MenuProject {
                    id: c.project_id.clone(),
                    name: c.project.clone(),
                });
            }
        }
        let at = usize::from(menu.badge > 0);
        menu.rows.splice(at..at, rows);
        menu
    }

    /// An open popover that shows `menu`.
    fn opened(menu: &Menu) -> Offscreen {
        let p = Offscreen::new(false).expect("the main thread");
        p.give(menu, T0);
        p.open();
        p
    }

    /// The sessions and folds in the order drawn, from the top.
    fn order(p: &Offscreen) -> Vec<MenuAction> {
        let mut controls = p.controls();
        controls.sort_by(|a, b| a.top.total_cmp(&b.top));
        controls
            .into_iter()
            .map(|c| c.action)
            .filter(|a| {
                matches!(
                    a,
                    MenuAction::OpenWork(_) | MenuAction::View(ViewChange::Project { .. })
                )
            })
            .collect()
    }

    /// Asks for a change with a real press and makes it, as the app does.
    fn choose(p: &Offscreen, menu: &mut Menu, action: MenuAction) {
        assert!(p.press(&action, || ()), "a control for {action:?}");
        assert_eq!(p.picked(), std::slice::from_ref(&action));
        assert!(p.drawing().is_some(), "the popover stays open");
        let MenuAction::View(change) = action else {
            panic!("{action:?} is no change of the view");
        };
        menu.view.change(change, None);
        p.give(menu, T0);
    }

    fn a_closed_popover_draws_nothing_and_opens_with_the_newest_menu() {
        let p = Offscreen::new(false).unwrap();
        p.give(&menu(vec![working("a", "alpha")]), T0);
        assert!(p.drawing().is_none());
        p.give(&menu(vec![working("b", "beta")]), T0);
        assert!(p.drawing().is_none());
        p.open();
        assert_eq!(order(&p), [fold("beta", false), open("b")]);
        p.close();
        p.give(&menu(vec![working("a", "alpha")]), T0);
        assert!(p.drawing().is_none());
    }

    fn time_alone_changes_the_ages_and_no_view() {
        let mut m = menu(vec![
            waiting("y"),
            working("a", "alpha"),
            working("b", "beta"),
        ]);
        let p = opened(&m);
        let view = p.drawing();
        let ages = |p: &Offscreen| -> Vec<String> {
            let texts = p.texts().into_iter().map(|(t, _)| t);
            texts
                .filter(|t| {
                    let t = t.trim_start_matches("· ");
                    t == "now" || t.trim_end_matches('m').parse::<u32>().is_ok() && t.contains('m')
                })
                .collect()
        };
        assert_eq!(ages(&p), ["· now", "now", "now"]);
        p.give(&m, T0 + MINUTE + MINUTE);
        assert_eq!(ages(&p), ["· 2m", "2m", "2m"]);
        // An event in the second session: it is the newest now, and only its age says so.
        m.rows.swap(1, 2);
        m.projects.swap(0, 1);
        m.rows[1].context.as_mut().unwrap().last_event_at = T0 + MINUTE + MINUTE;
        p.give(&m, T0 + MINUTE + MINUTE);
        assert_eq!(ages(&p), ["· 2m", "2m", "now"]);
        assert_eq!(p.drawing(), view, "the same views");
    }

    fn an_event_moves_and_folds_nothing_in_an_open_popover() {
        let rows = [
            working("a1", "alpha"),
            working("a2", "alpha"),
            working("b", "beta"),
            working("c", "gamma"),
        ];
        let of = |at: [usize; 4]| menu(at.map(|i| rows[i].clone()).to_vec());
        let p = opened(&of([0, 1, 2, 3]));
        let before = p.controls();
        // Every project is open: nobody closed one.
        let all = [
            fold("alpha", false),
            open("a1"),
            open("a2"),
            fold("beta", false),
            open("b"),
            fold("gamma", false),
            open("c"),
        ];
        assert_eq!(order(&p), all);
        for newest in [[2, 0, 1, 3], [3, 2, 1, 0], [1, 0, 3, 2]] {
            p.give(&of(newest), T0);
            assert_eq!(p.controls(), before, "newest first: {newest:?}");
        }
        // Opened again, the newest is first, and every project is still open.
        p.close();
        p.open();
        let mut again = order(&p);
        assert_eq!(again[..3], [fold("alpha", false), open("a2"), open("a1")]);
        again.sort_by_key(|a| format!("{a:?}"));
        let mut all = all.to_vec();
        all.sort_by_key(|a| format!("{a:?}"));
        assert_eq!(again, all);
    }

    fn both_scroll_areas_keep_their_place() {
        let rows = |gone: usize| -> Menu {
            let cards = (0..8).map(|i| waiting(&format!("y{i}")));
            let list = (0..20 - gone).map(|i| working(&format!("a{i}"), "alpha"));
            menu(cards.chain(list).collect())
        };
        let p = opened(&rows(0));
        p.scroll(Area::Cards, 120.);
        p.scroll(Area::List, 90.);
        let under = p.at(300., 100.);
        assert!(matches!(under, Some(MenuAction::OpenWork(_))), "{under:?}");
        let view = p.drawing();
        p.give(&rows(1), T0);
        assert_ne!(p.drawing(), view, "a session ended: new views");
        assert_eq!(p.scrolled(Area::Cards), Some(120.));
        assert_eq!(p.scrolled(Area::List), Some(90.));
        assert_eq!(p.at(300., 100.), under, "the same card under the pointer");
        // The other list starts at its top; the cards don't move.
        let mut m = rows(1);
        choose(
            &p,
            &mut m,
            MenuAction::View(ViewChange::List(WorkingList::Recent)),
        );
        assert_eq!(p.scrolled(Area::Cards), Some(120.));
        assert_eq!(p.scrolled(Area::List), Some(0.));
    }

    fn a_menu_that_comes_during_a_press_waits_for_its_end() {
        let before = menu(vec![working("a", "alpha"), working("b", "beta")]);
        // Rows gone and new: every place in the menu means something else.
        let after = menu(vec![working("c", "gamma"), working("b", "beta")]);
        let p = opened(&before);
        let view = p.drawing();
        let (inside, next, kept) = (p.clone(), after.clone(), view);
        assert!(p.press(&fold("beta", false), move || {
            inside.give(&next, T0);
            assert_eq!(inside.drawing(), kept, "nothing is drawn under the button");
        }));
        assert_eq!(p.picked(), [fold("beta", false)]);
        assert_ne!(p.drawing(), view);
        assert_eq!(order(&p).len(), 4, "the newer menu is drawn after it");
        assert!(order(&p).contains(&open("c")));

        // A press on a session does what its row said, and closes the popover.
        let p = opened(&before);
        let (inside, next) = (p.clone(), after.clone());
        assert!(p.press(&open("a"), move || inside.give(&next, T0)));
        assert_eq!(p.picked(), [open("a")]);
        assert!(p.drawing().is_none());
    }

    fn the_focus_follows_its_session() {
        let p = opened(&menu(vec![
            stopped("s"),
            waiting("y"),
            working("a", "alpha"),
        ]));
        assert!(p.focus(&open("y")));
        // One more card above, and then the session works again and its row is in the list.
        p.give(
            &menu(vec![
                stopped("s"),
                stopped("t"),
                waiting("y"),
                working("a", "alpha"),
            ]),
            T0,
        );
        assert_eq!(p.focused(), Some(open("y")));
        let mut m = menu(vec![
            stopped("s"),
            working("a", "alpha"),
            working("y", "alpha"),
        ]);
        p.give(&m, T0);
        assert_eq!(p.focused(), Some(open("y")));
        // A fold keeps the focus although it asks for the opposite now.
        assert!(p.focus(&fold("alpha", false)));
        choose(&p, &mut m, fold("alpha", false));
        assert_eq!(p.focused(), Some(fold("alpha", true)));
        // Continue goes away with the stop; the session's own row has the focus then.
        assert!(p.focus(&MenuAction::ContinueWork("s".into())));
        p.give(&menu(vec![working("s", "beta")]), T0);
        assert_eq!(p.focused(), Some(open("s")));
    }

    fn each_control_of_the_view_changes_its_own_part() {
        let mut m = menu(vec![
            stopped("s"),
            working("a", "alpha"),
            working("b", "beta"),
            working("a2", "alpha"),
        ]);
        let p = opened(&m);
        let list = |list| MenuAction::View(ViewChange::List(list));
        let turn = |open| MenuAction::View(ViewChange::Turn { open });

        choose(&p, &mut m, fold("beta", false));
        assert_eq!(
            order(&p)[1..],
            [
                fold("alpha", false),
                open("a"),
                open("a2"),
                fold("beta", true)
            ]
        );
        choose(&p, &mut m, list(WorkingList::Recent));
        assert_eq!(order(&p)[1..], [open("a"), open("b"), open("a2")]);
        choose(&p, &mut m, turn(false));
        assert_eq!(order(&p), [open("a"), open("b"), open("a2")]);
        choose(&p, &mut m, turn(true));
        choose(&p, &mut m, list(WorkingList::Projects));
        // Beta is as the person left it.
        assert_eq!(order(&p).last(), Some(&fold("beta", true)));
        choose(&p, &mut m, fold("beta", true));
        assert_eq!(m.view, Default::default());
    }

    fn every_control_says_what_it_is_and_no_two_say_the_same() {
        let mut m = menu(vec![
            stopped("s"),
            waiting("y"),
            working("a", "alpha"),
            working("b", "beta"),
        ]);
        m.view.closed.insert("id-beta".into());
        m.providers = vec![
            provider("claude-code", "Claude Code", true),
            provider("codex", "Codex", false),
        ];
        let p = opened(&m);
        let controls = p.controls();
        let name = |action: &MenuAction| -> Vec<&str> {
            let same = controls.iter().filter(|c| &c.action == action);
            same.map(|c| c.name.as_str()).collect()
        };
        assert_eq!(name(&open("s")), ["Open · Title s · Claude Code · alpha"]);
        assert_eq!(
            name(&MenuAction::ContinueWork("s".into())),
            ["Continue · Title s"]
        );
        // One control where the button does what the card does.
        assert_eq!(name(&open("y")), ["Reply · Title y · Claude Code · alpha"]);
        assert_eq!(
            name(&MenuAction::View(ViewChange::Turn { open: false })),
            ["Your turn, 2 waiting, 1 session needs you, open"]
        );
        assert_eq!(name(&fold("alpha", false)), ["alpha, 1 session, open"]);
        assert_eq!(name(&fold("beta", true)), ["beta, 1 session, closed"]);
        let selected: Vec<_> = controls
            .iter()
            .filter_map(|c| Some((c.name.as_str(), c.selected?)))
            .collect();
        assert_eq!(selected, [("Projects", true), ("Recent", false)]);
        let mut names: Vec<_> = controls.iter().map(|c| &c.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), controls.len());
        assert!(controls.iter().all(|c| !c.tip.is_empty()));
        // Nothing drawn over a control takes its clicks.
        for c in &controls {
            for part in [6., 2.] {
                let hit = p.at(c.left + c.width / part, c.top + c.height / 2.);
                assert_eq!(hit.as_ref(), Some(&c.action), "{}", c.name);
            }
        }
        // The popover says what the number beside the icon counts.
        assert!(p.texts().contains(&("1 session needs you".into(), false)));
    }

    fn providers_are_always_one_click_away() {
        let mut m = menu(vec![working("a", "alpha")]);
        let tips = |m: &Menu| -> Vec<String> {
            let controls = opened(m).controls().into_iter();
            let tools = controls.filter(|c| c.action == MenuAction::OpenTools);
            tools.map(|c| c.tip).collect()
        };
        m.providers = vec![
            provider("claude-code", "Claude Code", true),
            provider("codex", "Codex", false),
        ];
        let missing = "Connect a provider · Codex not connected";
        assert_eq!(tips(&m), ["Claude Code · Connected", missing]);
        m.providers[0].connected = false;
        let none = "Connect a provider · Claude Code, Codex not connected";
        assert_eq!(tips(&m), [none]);
        m.providers.iter_mut().for_each(|p| p.connected = true);
        assert_eq!(tips(&m), ["Claude Code · Connected", "Codex · Connected"]);
    }

    fn long_texts_leave_room_for_what_matters() {
        let long = "customer-facing-storefront-and-checkout-experience-monorepo";
        let mut ana = working("ana", long);
        ana.provenance = Some("@Ana".into());
        let mut plan = working("plan", "storefront");
        plan.text = "Move the colours to tokens".into();
        plan.plan_badge = Some("3/6".into());
        plan.provenance = Some("Cloud".into());
        let mut m = menu(vec![stopped("s"), ana, plan]);
        m.rows[1].context.as_mut().unwrap().project = long.into();
        // The longest ages there are: hours with minutes, and days with hours.
        for (hours, age) in [(24, "23h 59m"), (24 * 101, "100d 23h")] {
            let at = Millis(T0.0 - hours * 60 * MINUTE.0 + MINUTE.0);
            for c in m.rows.iter_mut().filter_map(|r| r.context.as_mut()) {
                c.last_event_at = at;
            }
            for list in [WorkingList::Projects, WorkingList::Recent] {
                m.view.list = list;
                let texts = opened(&m).texts();
                let cut = |text: &str| texts.iter().any(|t| t.0 == text && t.1);
                assert!(cut(&format!("Stopped: rate limit · {long}")), "{texts:?}");
                let whole = |text: &str| texts.iter().filter(|t| t.0 == text && !t.1).count();
                assert_eq!(whole(age), 2, "{texts:?}");
                assert_eq!(whole(&format!("· {age}")), 1, "{texts:?}");
                assert_eq!(whole("Move the colours to tokens"), 1, "{texts:?}");
                if list == WorkingList::Projects {
                    // The count of the project with the long name, and of the other.
                    assert!(texts.contains(&(long.into(), true)), "{texts:?}");
                    assert_eq!(whole("1"), 3, "{texts:?}");
                    assert_eq!(whole("storefront"), 1, "{texts:?}");
                    // The person is named once.
                    assert_eq!(whole("@Ana"), 1, "{texts:?}");
                }
            }
        }
    }

    const TESTS: &[(&str, fn())] = &[
        (
            "a_closed_popover_draws_nothing_and_opens_with_the_newest_menu",
            a_closed_popover_draws_nothing_and_opens_with_the_newest_menu,
        ),
        (
            "time_alone_changes_the_ages_and_no_view",
            time_alone_changes_the_ages_and_no_view,
        ),
        (
            "an_event_moves_and_folds_nothing_in_an_open_popover",
            an_event_moves_and_folds_nothing_in_an_open_popover,
        ),
        (
            "both_scroll_areas_keep_their_place",
            both_scroll_areas_keep_their_place,
        ),
        (
            "a_menu_that_comes_during_a_press_waits_for_its_end",
            a_menu_that_comes_during_a_press_waits_for_its_end,
        ),
        (
            "the_focus_follows_its_session",
            the_focus_follows_its_session,
        ),
        (
            "each_control_of_the_view_changes_its_own_part",
            each_control_of_the_view_changes_its_own_part,
        ),
        (
            "every_control_says_what_it_is_and_no_two_say_the_same",
            every_control_says_what_it_is_and_no_two_say_the_same,
        ),
        (
            "providers_are_always_one_click_away",
            providers_are_always_one_click_away,
        ),
        (
            "long_texts_leave_room_for_what_matters",
            long_texts_leave_room_for_what_matters,
        ),
    ];

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let has = |flag: &str| args.iter().any(|a| a == flag);
        if has("--list") {
            if !has("--ignored") {
                for (name, _) in TESTS {
                    println!("{name}: test");
                }
            }
            return;
        }
        let wanted: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
        let mut passed = 0;
        for (name, test) in TESTS {
            let chosen = |w: &&String| match has("--exact") {
                true => w.as_str() == *name,
                false => name.contains(w.as_str()),
            };
            if wanted.is_empty() || wanted.iter().any(chosen) {
                print!("test {name} ... ");
                test();
                println!("ok");
                passed += 1;
            }
        }
        println!("\ntest result: ok. {passed} passed; 0 failed; 0 ignored; 0 measured");
    }
}
