//! Every screen renders off screen with GPUI's real renderer and text system, in light and in
//! dark, and is saved as a PNG under the test's target folder. Needs a GPU or a software
//! renderer, no display. Where GPUI finds neither, every test is listed as ignored and the
//! reason is printed ([`no_renderer`]).
//!
//! GPUI's platform must be made on the main thread, so this file has its own `main`
//! (`harness = false`). It answers the two calls nextest makes of a test binary: `--list`
//! (one line per test) and a test's name with `--exact` (run that test alone, here, on the
//! main thread).

mod plans_order;
mod scenes;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use desktop_views::brand;
use desktop_views::{Action, Root, UiCallback};
use gpui_kit::component::ThemeMode;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, AppContext as _, Bounds, HeadlessAppContext, Pixels, px, size};
use serde_json::{Value, json};

use scenes::Scene;

fn context() -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        brand::init(cx);
    });
    cx
}

/// Opens a window that shows the scene.
pub fn open(cx: &mut HeadlessAppContext, scene: &Scene) -> AnyWindowHandle {
    open_at(cx, scene, scene.size())
}

fn open_at(cx: &mut HeadlessAppContext, scene: &Scene, (w, h): (f32, f32)) -> AnyWindowHandle {
    let (shell, screen) = scene.props();
    let window = cx
        .open_window(size(px(w), px(h)), move |window, cx| {
            let view = cx.new(|_| Root::new(shell, screen, UiCallback::<Action>::noop()));
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .expect("the window opens headless");
    window.into()
}

/// Draws a few frames in `mode` and saves the picture; returns how many colours it has.
fn shoot(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    name: &str,
    mode: ThemeMode,
) -> usize {
    cx.update_window(window, |_, window, cx| {
        brand::set_mode(mode, Some(window), cx)
    })
    .unwrap();
    for _ in 0..4 {
        cx.advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
    let image = cx
        .capture_screenshot(window)
        .expect("offscreen rendering is available");
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("screens");
    std::fs::create_dir_all(&dir).unwrap();
    let suffix = if matches!(mode, ThemeMode::Dark) {
        "dark"
    } else {
        "light"
    };
    image
        .save(dir.join(format!("{name}-{suffix}.png")))
        .unwrap();
    let mut colours: Vec<[u8; 4]> = image.pixels().map(|p| p.0).collect();
    colours.sort_unstable();
    colours.dedup();
    colours.len()
}

/// Draws the scene in both themes and checks the labels a person (or a screen reader) finds.
fn check(name: &str, scene: Scene, labels: &[&str]) {
    check_without(name, scene, labels, &[]);
}

/// [`check`], and that nothing is labelled as any of `absent`.
fn check_without(name: &str, scene: Scene, labels: &[&str], absent: &[&str]) {
    let mut cx = context();
    let window = open(&mut cx, &scene);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let colours = shoot(&mut cx, window, name, mode);
        assert!(
            colours > 8,
            "{name} drew almost nothing ({colours} colours)"
        );
    }
    cx.update_window(window, |_, window, _| {
        for label in labels {
            assert!(
                window.try_find_by_label(label).is_some(),
                "{name}: nothing is labelled {label:?}"
            );
        }
        for label in absent {
            assert!(
                window.try_find_by_label(label).is_none(),
                "{name}: something is labelled {label:?}"
            );
        }
    })
    .unwrap();
}

fn welcome() {
    check("welcome", scenes::welcome(), &[]);
}

fn tools_found() {
    check("tools-found", scenes::tools_found(), &["Providers"]);
}

fn tools_connected() {
    check("tools-connected", scenes::tools_connected(), &["Providers"]);
}

fn tools_up_to_date() {
    let scene = scenes::settings_update(Ok(None));
    assert_eq!(settings(&scene).update.line, "rondun 0.1.2 · Up to date");
    check_without(
        "tools-up-to-date",
        scene,
        &["Check for updates"],
        &["Update"],
    );
}

fn tools_update_ready() {
    let scene = scenes::settings_update(Ok(Some("0.1.3")));
    assert_eq!(settings(&scene).update.line, "rondun 0.1.3 is ready");
    check_without(
        "tools-update-ready",
        scene,
        &["Update"],
        &["Check for updates"],
    );
}

fn tools_updating() {
    let scene = scenes::settings_updating();
    assert_eq!(settings(&scene).update.line, "Downloading rondun 0.1.3…");
    check_without(
        "tools-updating",
        scene,
        &["Settings"],
        &["Update", "Check for updates", "Try again"],
    );
}

fn tools_update_failed() {
    let why =
        "Couldn't read the list of versions: https://rondun.com/download/versions.json: timed out";
    check(
        "tools-update-failed",
        scenes::settings_update(Err(why)),
        &["Try again", why],
    );
}

fn settings_controls() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let scene = scenes::settings_fetch();
    let (shell, screen) = scene.props();

    let mut cx = context();
    let seen: Rc<RefCell<Vec<Action>>> = Rc::new(RefCell::new(Vec::new()));
    let seen_cb = seen.clone();
    let on_action = UiCallback::new(move |action: Action, _window, _cx| {
        seen_cb.borrow_mut().push(action);
    });

    let window: AnyWindowHandle = cx
        .open_window(
            size(px(brand::WINDOW_W), px(brand::WINDOW_H)),
            move |window, cx| {
                let view = cx.new(|_| Root::new(shell, screen, on_action));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            },
        )
        .expect("the window opens headless")
        .into();

    for _ in 0..4 {
        cx.advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    cx.update_window(window, |_, w, cx| {
        w.click("start-at-login", cx);
        w.click("continue-with", cx);
    })
    .unwrap();
    shoot(&mut cx, window, "settings-providers", ThemeMode::Dark);
    cx.update_window(window, |_, w, cx| {
        let menu = w.try_find("popup-menu").expect("provider menu").bounds();
        let codex = w.try_find_by_label("Codex").expect("Codex option").bounds();
        w.click_at("popup-menu", codex.center() - menu.origin, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        seen.borrow()
            .iter()
            .any(|a| matches!(a, Action::SetStartAtLogin(true)))
    );
    assert!(
        seen.borrow()
            .iter()
            .any(|a| matches!(a,Action::SetContinueWith(provider) if provider=="codex"))
    );
}

/// The switch of the questions about links; a core without the setting has none.
fn settings_link_questions() {
    let label = desktop_model::links::LINK_QUESTIONS_LABEL;
    check_without("settings-fetch", scenes::settings_fetch(), &[], &[label]);
    check(
        "settings-link-questions",
        scenes::settings_link_questions(),
        &[label],
    );
    let off = Action::SetLinkQuestions(false);
    presses(
        "settings-link-questions-presses",
        scenes::settings_link_questions(),
        &[("link-questions".to_owned(), off)],
    );
}

/// A change that wasn't saved is said once, over all the settings it may be about.
fn settings_not_saved() {
    let scene = scenes::settings_not_saved();
    let p = settings(&scene);
    let why = p.continue_with_error.expect("it wasn't saved");
    assert_eq!(p.link_questions, Some(true));
    assert!(p.new_repositories.is_some());
    let label = desktop_model::links::LINK_QUESTIONS_LABEL;
    check("settings-not-saved", scene, &["New repositories", label]);

    let mut live = Live::open(scenes::settings_not_saved());
    let (said, first) = live
        .cx
        .update_window(live.window, |_, w, _| {
            let first = w.find("continue-with").bounds();
            (w.find_all_by_label(&why), first)
        })
        .unwrap();
    let [said] = &said[..] else {
        panic!("said {} times", said.len());
    };
    assert!(said.bounds().bottom() <= first.top());
}

fn settings_notifications_off() {
    let scene = scenes::settings_notifications_off();
    let p = settings(&scene);
    assert!(p.notifications_off);
    assert!(
        scene.model.needs_you() > 0,
        "the stop still counts on the menu bar icon"
    );
    check(
        "settings-notifications-off",
        scene,
        &[p.notifications.as_str()],
    );
}

fn tools_dev_build() {
    let scene = scenes::settings_dev_build();
    let p = settings(&scene).update;
    assert_eq!(p.line, "rondun 0.1.2");
    assert!(p.note.is_some());
    check_without(
        "tools-dev-build",
        scene,
        &["Settings"],
        &["Update", "Check for updates", "Try again"],
    );
}

fn settings(scene: &Scene) -> desktop_model::props::SettingsProps {
    match scene.props().1 {
        desktop_model::props::ScreenProps::Settings(s) => s,
        _ => panic!("Settings is shown"),
    }
}

fn tools_all_found() {
    check(
        "tools-all-found",
        scenes::tools_all_found(),
        &[
            "Claude Code: Not connected",
            "Antigravity: Not connected",
            "Codex: Not connected",
            "Grok Build: Not connected",
        ],
    );
}

fn review_codex() {
    check("review-codex", scenes::review_codex(), &["Providers"]);
}

fn review() {
    check(
        "review",
        scenes::review(),
        &["Every folder (your settings file in the home folder)"],
    );
}

fn review_denied() {
    check("review-denied", scenes::review_denied(), &[]);
}

fn review_changed() {
    check("review-changed", scenes::review_changed(), &[]);
}

fn first_steps() {
    check("first-steps", scenes::first_steps(), &[]);
}

fn now() {
    check("now", scenes::now(), &["Sessions, 2 need you"]);
}

/// Every session's title on Sessions, in order, with its card's status or "row".
fn shown(scene: &Scene) -> Vec<(String, String)> {
    scene
        .model
        .now_props(scene.now)
        .groups
        .iter()
        .flat_map(|g| {
            g.cards
                .iter()
                .map(|c| (c.title.clone(), c.status.clone()))
                .chain(g.lines.iter().map(|l| (l.title.clone(), "row".to_owned())))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn now_team() {
    let scene = scenes::now_team();
    let p = scene.model.now_props(scene.now);
    assert!(p.has_teammates);
    let titles: Vec<&str> = p.groups.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(titles[0], "Needs you");
    // Without a teammate's session no name or badge is drawn.
    assert!(!scenes::now().model.now_props(scene.now).has_teammates);
    let agents = scene.model.shell_props().agents;
    let people: Vec<&str> = agents.people.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(people, ["You", "Ben", "Chloe"]);
    check("now-team", scene, &["Agents now, 5", "Ben, 2 sessions"]);
}

fn sidebar_sections() {
    check_without(
        "sidebar-projects-screen",
        scenes::files_up_to_date(),
        &["Projects", "Collapse Agents Now, 5"],
        &["Sidebar projects"],
    );
    let mut scene = scenes::now_team();
    let toggle = |scene: &mut Scene| {
        scene.send(
            Action::ToggleAgentsNow
                .msg(scene.now, || unreachable!())
                .unwrap(),
        );
    };
    toggle(&mut scene);
    check_without(
        "sidebar-collapsed",
        scene,
        &["Projects", "Expand Agents Now, 5"],
        &["Ben, 2 sessions", "Sidebar projects"],
    );
    let mut scene = scenes::now_team();
    toggle(&mut scene);
    toggle(&mut scene);
    check_without(
        "sidebar-expanded",
        scene,
        &["Projects", "Collapse Agents Now", "Ben, 2 sessions"],
        &["Sidebar projects"],
    );
}

fn now_their_turn() {
    let scene = scenes::now_their_turn();
    let p = scene.model.now_props(scene.now);
    let theirs = p
        .groups
        .iter()
        .find(|g| g.title == "Their turn")
        .expect("the Their turn group");
    let words: Vec<&str> = theirs.lines.iter().map(|l| l.status.as_str()).collect();
    assert_eq!(words.len(), 2, "{words:?}");
    assert!(words.contains(&"Waiting for its person"), "{words:?}");
    assert!(words.iter().any(|w| w.starts_with("Stopped")), "{words:?}");
    assert!(!p.summary.contains("your turn"), "{}", p.summary);
    check("now-their-turn", scene, &["Their turn, 2"]);
}

fn now_person() {
    let scene = scenes::now_person();
    let p = scene.model.now_props(scene.now);
    assert_eq!(p.person.as_deref(), Some("Ben"));
    assert_eq!(shown(&scene).len(), 2, "{:?}", shown(&scene));
    check(
        "now-person",
        scene,
        &["Show everyone", "Ben, 2 sessions, shown alone"],
    );
}

fn now_pill() {
    let scene = scenes::now_pill();
    let p = scene.model.now_props(scene.now);
    assert!(p.groups.iter().all(|g| g.title == "Working"));
    check("now-pill", scene, &["Working, 2"]);
}

fn now_cards() {
    let scene = scenes::now_cards();
    let statuses: Vec<String> = shown(&scene).into_iter().map(|(_, s)| s).collect();
    for kind in ["Plan to approve", "Two versions", "Share with the team?"] {
        assert!(
            statuses.iter().any(|s| s == kind),
            "no {kind}: {statuses:?}"
        );
    }
    let props = scene.model.now_props(scene.now);
    let mut scene = scene;
    for (name, kind, labels) in [
        ("now-plan", "Plan to approve", &["Open the plan"][..]),
        (
            "now-cards",
            "Two versions",
            &[
                "Keep mine",
                "Keep theirs",
                "Keep both",
                "Show both in the folder",
            ][..],
        ),
        (
            "now-share",
            "Share with the team?",
            &["Share with Acme"][..],
        ),
    ] {
        let k = props
            .groups
            .iter()
            .flat_map(|g| &g.cards)
            .find(|k| k.status == kind)
            .unwrap();
        let action = k
            .session
            .clone()
            .map_or_else(|| Action::SelectCard(k.id.clone()), Action::SelectSession);
        scene.send(action.msg(scene.now, || unreachable!()).unwrap());
        let mut cx = context();
        let window = open(&mut cx, &scene);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            shoot(&mut cx, window, name, mode);
        }
        cx.update_window(window, |_, window, _| {
            for label in labels {
                assert!(
                    window.try_find_by_label(label).is_some(),
                    "{name}: missing {label}"
                );
            }
            for card in props.groups.iter().flat_map(|g| &g.cards) {
                let row = window.try_find(format!("card-{}", card.id)).unwrap();
                assert!(
                    row.bounds().size.height <= px(68.),
                    "oversized row for {}",
                    card.title
                );
            }
        })
        .unwrap();
    }
}

/// The copy was made on another computer: the answers say what they do to the copy.
fn now_two_versions_plain() {
    check_without(
        "now-two-versions-plain",
        scenes::now_two_versions_plain(),
        &[
            "Use the copy",
            "Keep the file",
            "Keep both",
            "Show both in the folder",
        ],
        &["Keep mine", "Keep theirs"],
    );
}

/// Keep mine is held: the card left, and the line says what will happen.
fn now_keeping() {
    let scene = scenes::now_keeping();
    let p = scene.model.now_props(scene.now);
    let statuses: Vec<String> = shown(&scene).into_iter().map(|(_, s)| s).collect();
    assert!(
        !statuses.iter().any(|s| s == "Two versions"),
        "{statuses:?}"
    );
    assert_eq!(
        p.undo.unwrap().text,
        "Keeping your version of notes/rollout.md"
    );
    check(
        "now-keeping",
        scene,
        &["Keeping your version of notes/rollout.md", "Undo"],
    );
}

fn now_wide() {
    let scene = scenes::now_wide();
    assert!(scene.model.now_props(scene.now).selected.is_some());
    check(
        "now-wide",
        scene,
        &["Selected: Checkout fails when the cart is empty"],
    );
}

fn now_wide_mine() {
    check("now-wide-mine", scenes::now_wide_mine(), &[]);
}

/// The inspector uses the same shortcuts as the narrow session card.
fn now_ask_review() {
    let scene = scenes::now_ask_review();
    let p = scene.model.now_props(scene.now);
    let pane = p
        .selected
        .as_ref()
        .expect("the waiting session is selected");
    assert_eq!(pane.session, scenes::WAITING);
    let card = p
        .groups
        .iter()
        .flat_map(|g| &g.cards)
        .find(|c| c.selected)
        .expect("its card is selected");
    let on_card: Vec<_> = card
        .answers
        .iter()
        .map(|a| (a.key.as_str(), a.label.as_str()))
        .collect();
    assert_eq!(on_card, [("1", "Open"), ("2", "Ask Antigravity to review")]);
    assert_eq!(pane.review.len(), 1);
    assert_eq!(pane.review[0].key, "2");
    let mut cx = context();
    let window = open(&mut cx, &scene);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        shoot(&mut cx, window, "now-ask-review", mode);
    }
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("selected-pane").is_some());
        assert_eq!(window.find_all_by_label("Request review").len(), 1);
        assert_eq!(window.find_all_by_label("Clear").len(), 1);
    })
    .unwrap();
}

fn now_inspector_toggle() {
    let mut scene = scenes::now_ask_review();
    let toggle = |s: &mut Scene| {
        s.send(
            Action::ToggleInspector
                .msg(s.now, || unreachable!())
                .unwrap(),
        )
    };
    let before = scene.model.now_props(scene.now);
    assert!(!before.inspector_collapsed);
    toggle(&mut scene);
    let after = scene.model.now_props(scene.now);
    assert!(after.inspector_collapsed);
    assert_eq!(before.selected, after.selected);
    assert_eq!(before.groups, after.groups);
    let mut cx = context();
    let window = open(&mut cx, &scene);
    shoot(&mut cx, window, "now-inspector-closed", ThemeMode::Dark);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("selected-pane").is_none());
        assert!(
            window
                .try_find(format!("card-{}", scenes::WAITING))
                .is_some()
        );
        assert_eq!(window.find_all_by_label("Inspector").len(), 1);
    })
    .unwrap();
    toggle(&mut scene);
    assert_eq!(before, scene.model.now_props(scene.now));
}

/// A failed request has one explanation in the inspector.
fn now_ask_review_refused() {
    let said = "Antigravity was not found on this computer.";
    let scene = scenes::now_ask_review_refused();
    let p = scene.model.now_props(scene.now);
    assert_eq!(p.selected.unwrap().review_note.as_deref(), Some(said));
    let mut cx = context();
    let window = open(&mut cx, &scene);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        shoot(&mut cx, window, "now-ask-review-refused", mode);
    }
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("pane-review-note").is_some());
        assert!(
            window
                .try_find(format!("card-note-{}", scenes::WAITING))
                .is_none()
        );
    })
    .unwrap();
}

/// Clear on the session that waits: it leaves the list and the counts, and Undo shows.
fn now_aside() {
    let scene = scenes::now_aside();
    let p = scene.model.now_props(scene.now);
    assert!(p.groups.iter().all(|g| g.title != "Your turn"));
    assert!(p.undo.as_ref().unwrap().text.starts_with("Put aside: "));
    check_without(
        "now-aside",
        scene,
        &["Undo", "1 put aside, Show"],
        &["Bring back"],
    );
}

/// The cards put aside, shown again, each with Bring back.
fn now_aside_shown() {
    let scene = scenes::now_aside_shown();
    assert_eq!(
        scene.model.now_props(scene.now).aside.unwrap().cards.len(),
        1
    );
    check(
        "now-aside-shown",
        scene,
        &["1 put aside, Hide", "Bring back"],
    );
}

/// Share with Acme is held: the card left, and the line says the share is on its way.
fn now_sharing() {
    let scene = scenes::now_sharing();
    let p = scene.model.now_props(scene.now);
    let statuses: Vec<String> = shown(&scene).into_iter().map(|(_, s)| s).collect();
    assert!(
        !statuses.iter().any(|s| s == "Share with the team?"),
        "{statuses:?}"
    );
    assert_eq!(p.undo.unwrap().text, "Sharing brand with Acme");
    check("now-sharing", scene, &["Sharing brand with Acme", "Undo"]);
}

/// Two versions of a file, selected with the arrow keys: its buttons show their keys.
fn now_keys() {
    let scene = scenes::now_keys();
    let p = scene.model.now_props(scene.now);
    let offer = p
        .groups
        .iter()
        .flat_map(|g| &g.cards)
        .find(|c| c.selected)
        .expect("a selected card");
    assert_eq!(offer.status, "Two versions");
    assert!(offer.keys);
    assert!(p.selected.is_none());
    check("now-keys", scene, &["Keep mine", "Show both in the folder"]);
}

/// The arrow keys moved the selection to a card that starts below the window: the list scrolled,
/// and the whole card is on screen, above the bottom bar.
fn now_keys_down() {
    let scene = scenes::now_keys_down();
    let id = scene
        .model
        .selected_file
        .clone()
        .expect("a card is selected");
    assert!(id.contains("share_offer"), "{id}");
    let (_, h) = scene.size();
    let mut cx = context();
    let window = open(&mut cx, &scene);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        shoot(&mut cx, window, "now-keys-down", mode);
    }
    let (card, list) = cx
        .update_window(window, |_, window, _| {
            (
                window
                    .try_find(format!("card-{id}"))
                    .expect("the card is drawn")
                    .bounds(),
                window
                    .try_find("now-list")
                    .expect("the list is drawn")
                    .bounds(),
            )
        })
        .unwrap();
    assert!(
        card.top() >= list.top() && card.bottom() <= list.bottom() && list.bottom() <= px(h),
        "the selected card is out of view: card {card:?}, list {list:?}"
    );
}

/// The selected session's changed files, each with "+31 −4" where the checkpoint counted
/// its lines, and the line that says what the counts are.
fn now_changed() {
    let scene = scenes::now_changed();
    let sel = scene.model.now_props(scene.now).selected.expect("selected");
    assert_eq!(sel.files[0].added.as_deref(), Some("+31"));
    assert_eq!(sel.files[0].removed.as_deref(), Some("\u{2212}4"));
    assert_eq!(sel.files[3].added, None, "a binary file has no counts");
    assert_eq!(sel.files[4].when, "", "only the checkpoint lists it");
    let note = sel.files_note.clone().expect("the counts are explained");
    check(
        "now-changed",
        scene,
        &["src/checkout/cart.rs, 31 lines added, 4 removed, edited 11:57"],
    );
    assert!(
        note.starts_with("Lines not committed yet at the checkpoint of "),
        "{note}"
    );
}

/// The question beside a stopped session, with the button of each answer.
fn now_link_ask() {
    check_without(
        "now-link-ask",
        scenes::now_link_ask(),
        &[
            "Did you continue in Antigravity?",
            "Link sessions",
            "Choose another session",
            "Dismiss",
        ],
        &["Link existing session"],
    );
}

fn now_link_ask_small() {
    check(
        "now-link-ask-small",
        scenes::now_link_ask_small(),
        &["Did you continue in Antigravity?", "Link sessions"],
    );
}

fn now_link_which() {
    check_without(
        "now-link-which",
        scenes::now_link_which(),
        &["Where did you continue?", "Choose session", "Dismiss"],
        &["Link sessions"],
    );
}

/// Linked: the stopped session is out of the list, and the line can undo it.
fn now_linked() {
    let scene = scenes::now_linked();
    let p = scene.model.now_props(scene.now);
    assert!(
        p.groups
            .iter()
            .flat_map(|g| &g.cards)
            .all(|c| c.id != testkit::core::STOPPED)
    );
    let selected = p.selected.expect("the selection follows the work");
    assert_eq!(selected.session, scenes::WORKING);
    let from = "Continued from Claude Code, Checkout fails when the cart is empty · ";
    let line = &selected.link.unwrap().lines[0];
    let line = format!("{}, {}", line.text, line.detail);
    assert!(line.starts_with(from), "{line}");
    check(
        "now-linked",
        scene,
        &["Sessions linked.", "Undo", &line, "Remove link"],
    );
}

fn link_picker() {
    check_without(
        "link-picker",
        scenes::link_picker(),
        &[
            "Link existing session",
            "Continued in",
            "Continued from",
            "Close",
        ],
        &["Continued in, before you came back"],
    );
    check(
        "link-picker-small",
        scenes::link_picker_small(),
        &["Continued in", "Continued from", "Cancel"],
    );
}

/// The rows of the picker, in order.
fn link_rows(scene: &Scene) -> Vec<desktop_model::links::LinkRowProps> {
    let picker = scene.props().0.link_picker.expect("the picker is open");
    picker.lists.into_iter().flat_map(|l| l.rows).collect()
}

/// Only the sessions that match show, and a line says so when there are none.
fn link_picker_search() {
    let scene = scenes::link_picker_search();
    let rows = link_rows(&scene);
    let found: Vec<&str> = rows.iter().map(|r| r.session.as_str()).collect();
    assert_eq!(found, [scenes::WORKING, scenes::WAITING]);
    let labels: Vec<&str> = rows.iter().map(|r| r.spoken.as_str()).collect();
    check("link-picker-search", scene, &labels);
    check_without(
        "link-picker-no-match",
        scenes::link_picker_no_match(),
        &["No sessions match your search", "Clear search"],
        &["Continued in", "Continued from"],
    );
}

/// 200 sessions in each list: the picker stays in the window with its buttons, and the chosen
/// row is in view.
fn link_picker_long() {
    let small = scenes::link_picker_earlier;
    for (name, scene, size) in [
        ("link-picker-long", scenes::link_picker_long(), None),
        ("link-picker-earlier", small(), None),
        ("link-picker-low", small(), Some((620., 460.))),
    ] {
        let rows = link_rows(&scene);
        assert_eq!(rows.len(), 400);
        let chosen = rows.into_iter().find(|r| r.picked).expect("one is chosen");
        let (w, h) = size.unwrap_or(scene.size());
        let mut cx = context();
        let window = open_at(&mut cx, &scene, (w, h));
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            shoot(&mut cx, window, name, mode);
        }
        let [picker, lists, row, send] = cx
            .update_window(window, |_, window, _| {
                ["link-picker", "link-picker-lists", &chosen.id, "send-link"]
                    .map(|id| window.find(id.to_owned()).bounds())
            })
            .unwrap();
        assert!(
            picker.top() >= px(0.) && picker.bottom() <= px(h) && picker.right() <= px(w),
            "{name}: the picker is out of the window: {picker:?}"
        );
        assert!(
            send.bottom() <= picker.bottom() && lists.bottom() <= send.top(),
            "{name}: [Link sessions] is out of the picker: {send:?}, lists {lists:?}"
        );
        assert!(
            row.top() >= lists.top() && row.bottom() <= lists.bottom(),
            "{name}: the chosen row is out of view: {row:?}, lists {lists:?}"
        );
    }
}

/// Enter links the chosen session, so it is in view. Its row, and the lists it is in.
fn choice_in_view(live: &mut Live, title: &str) -> [Bounds<Pixels>; 2] {
    let rows = link_rows(&live.scene.borrow());
    let chosen = rows.into_iter().find(|r| r.picked).expect("one is chosen");
    assert_eq!(chosen.title, title);
    let [lists, row] = live
        .cx
        .update_window(live.window, |_, w, _| {
            ["link-picker-lists", &chosen.id].map(|id| w.find(id.to_owned()).bounds())
        })
        .unwrap();
    assert!(
        row.top() >= lists.top() && row.bottom() <= lists.bottom(),
        "the chosen row is out of view: {row:?}, lists {lists:?}"
    );
    [row, lists]
}

/// The core was away, and answers with these choices once it is back.
fn new_choices(live: &mut Live, change: impl FnOnce(&mut Value)) {
    let mut scene = live.scene.borrow_mut();
    change(scene.files.lock().unwrap().link_choices.as_mut().unwrap());
    let now = scene.now;
    scene.send(desktop_model::app::Msg::Connected {
        core_version: "0.1.0".into(),
        compatible: true,
        now,
    });
    let search = scene.props().0.link_picker.expect("still open").search;
    drop(scene);
    // The same search again: only an action draws the window.
    live.apply(Action::SetLinkSearch(search));
}

/// A new search, and a list that moved, leave the chosen session in view.
fn link_picker_keeps_the_choice_in_view() {
    let mut live = Live::open(scenes::link_picker_long());
    let far = link_rows(&live.scene.borrow()).swap_remove(30);
    live.apply(far.action);
    choice_in_view(&mut live, "Part 29 of the checkout work");
    live.keys("p a r t");
    choice_in_view(&mut live, "Part 29 of the checkout work");

    // The core lists its sessions in another order after it was away.
    new_choices(&mut live, |c| {
        c["went_on"].as_array_mut().unwrap().reverse()
    });
    choice_in_view(&mut live, "Part 29 of the checkout work");
}

/// What takes room from the lists leaves the chosen session in view too, also at their bottom
/// edge: the plan, who sees the link, a refused link, which keeps the choice, a lower window.
fn link_picker_keeps_the_choice_in_lower_lists() {
    let mut live = Live::open(scenes::link_picker_long());
    for _ in 0..12 {
        live.keys("down");
    }
    let title = "Part 11 of the checkout work";
    let [row, mut before] = choice_in_view(&mut live, title);
    assert!(before.bottom() - row.bottom() < px(1.), "not at the edge");
    let mut lower = |live: &mut Live, why: &str| {
        let [_, lists] = choice_in_view(live, title);
        assert!(lists.bottom() < before.bottom(), "{why} took no room");
        before = lists;
    };

    new_choices(&mut live, |c| {
        let plan = |n: u32, path: &str| {
            json!({"project": scenes::PROJECT, "file": format!("f11e0000-0000-4000-8000-{n:012}"),
                   "path": path, "title": path})
        };
        c["plans"] = json!([plan(4, "plans/checkout.md"), plan(5, "plans/refunds.md")]);
    });
    lower(&mut live, "the plan");

    live.scene.borrow().files.lock().unwrap().repositories = Some(vec![scenes::shop_in_acme()]);
    new_choices(&mut live, |_| ());
    lower(&mut live, "who sees the link");

    live.scene.borrow().files.lock().unwrap().link_decision = Some((
        500,
        json!({"error": {"code": "internal", "message": "Something went wrong here."}}),
    ));
    live.apply(Action::SendLink);
    lower(&mut live, "the failure");

    let (w, h) = live.scene.borrow().size();
    live.cx
        .update_window(live.window, |_, window, cx| {
            window.resize(size(px(w), px(h - 100.)));
            window.bounds_changed(cx);
        })
        .unwrap();
    live.settle();
    lower(&mut live, "the lower window");
}

/// The picker by its keys: it opens at the search, the arrows choose, Enter links, and Escape
/// empties the search before it closes. Closed, the window has the keys again.
fn link_picker_keys() {
    let mut live = Live::open(scenes::now_link_ask());
    let picker = |live: &Live| live.scene.borrow().props().0.link_picker;
    let open = |live: &mut Live| {
        live.scene.borrow_mut().files.lock().unwrap().link_choices = Some(scenes::few_choices());
        live.apply(Action::OpenLinks(testkit::core::STOPPED.into()));
    };
    open(&mut live);
    live.keys("c a r t");
    assert_eq!(picker(&live).unwrap().search, "cart");
    live.keys("escape");
    assert_eq!(picker(&live).expect("still open").search, "");
    live.keys("escape");
    assert_eq!(picker(&live), None);

    // Closed, its field no longer takes the keys: they are those of Sessions.
    let selected = |live: &Live| {
        let scene = live.scene.borrow();
        let selected = scene.model.now_props(scene.now).selected;
        selected.expect("one is selected").session
    };
    let before = selected(&live);
    live.keys("down");
    assert_ne!(selected(&live), before);
    live.keys("up");
    assert_eq!(selected(&live), before);

    open(&mut live);
    live.keys("enter");
    assert!(picker(&live).is_some(), "nothing is chosen");
    live.keys("down down up");
    let chosen = |live: &Live| {
        let rows = link_rows(&live.scene.borrow());
        let row = rows.into_iter().find(|r| r.picked);
        row.map(|r| r.session)
    };
    assert_eq!(chosen(&live).as_deref(), Some(scenes::WORKING));
    // On [Cancel], Enter doesn't link what is chosen.
    let linked = |live: &Live| {
        let scene = live.scene.borrow();
        let files = scene.files.lock().unwrap();
        let links = &files.links.as_ref().expect("a core with links")["links"];
        links.as_array().expect("a list").len()
    };
    live.keys("tab enter");
    assert_eq!(linked(&live), 0);
    live.apply(Action::CloseLinks);
    open(&mut live);
    live.keys("down enter");
    assert_eq!((picker(&live), linked(&live)), (None, 1));
    assert_eq!(selected(&live), scenes::WORKING, "the work is there now");
}

/// Which plan goes with the link, and that the team sees it.
fn link_picker_plan() {
    let scene = scenes::link_picker_plan();
    let p = scene.props().0.link_picker.expect("the picker is open");
    let plan = p.plan.clone().expect("two plans");
    assert_eq!(plan.choices.len(), 2);
    assert_eq!(
        p.team.as_deref(),
        Some("Your team sees the link too, where it sees both sessions.")
    );
    check("link-picker-plan", scene, &[&plan.title]);

    let mut live = Live::open(scenes::link_picker_plan());
    live.cx
        .update_window(live.window, |_, w, cx| w.click("link-plan", cx))
        .unwrap();
    shoot(
        &mut live.cx,
        live.window,
        "link-picker-plans",
        ThemeMode::Light,
    );
    let other = plan.choices[1].0.clone();
    live.cx
        .update_window(live.window, |_, w, cx| {
            let menu = w.try_find("popup-menu").expect("the menu").bounds();
            let row = w.try_find_by_label(&other).expect("the other plan");
            w.click_at("popup-menu", row.bounds().center() - menu.origin, cx);
        })
        .unwrap();
    live.settle();
    let picker = live.scene.borrow().props().0.link_picker.unwrap();
    assert_eq!(picker.plan.unwrap().title, "Refunds");
}

/// Draws a scene in a window, then clicks each of these in turn: each does what it says.
fn presses(name: &str, scene: Scene, buttons: &[(String, Action)]) {
    let (shell, screen) = scene.props();
    let pressed: Arc<std::sync::Mutex<Vec<Action>>> = Arc::default();
    let seen = pressed.clone();
    let mut cx = context();
    let window = cx
        .open_window(size(px(1320.), px(860.)), move |window, cx| {
            let on_action = UiCallback::new(move |a: Action, _, _| seen.lock().unwrap().push(a));
            let view = cx.new(|_| Root::new(shell, screen, on_action));
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .expect("the window opens headless");
    shoot(&mut cx, window.into(), name, ThemeMode::Light);
    let taken = || std::mem::take(&mut *pressed.lock().unwrap());
    for (id, action) in buttons {
        let at = gpui_kit::SharedString::from(id.clone());
        cx.update_window(window.into(), |_, window, cx| window.click(at, cx))
            .unwrap();
        assert_eq!(taken(), std::slice::from_ref(action), "{id}");
    }
}

/// A press on the picker's cross closes it; one on a session picks it.
fn link_picker_presses() {
    let scene = scenes::link_picker();
    let rows = link_rows(&scene).into_iter();
    let waiting = rows.into_iter().find(|r| r.session == scenes::WAITING);
    let row = waiting.expect("the waiting session");
    let stopped_at = api::examples::NOW.0 - 12 * 60_000;
    let pick = Action::PickLink {
        went_on: false,
        other: scenes::WAITING.into(),
        stopped_at,
    };
    presses(
        "link-picker-presses",
        scene,
        &[
            (row.id, pick),
            ("close-link-picker".to_owned(), Action::CloseLinks),
            ("send-link".to_owned(), Action::SendLink),
        ],
    );
}

/// Two lines name one session, and the buttons of both work.
fn work_there_and_back() {
    let scene = scenes::work_there_and_back();
    let desktop_model::props::ScreenProps::Work(work) = scene.props().1 else {
        panic!("the session's own screen");
    };
    let lines = work.link.expect("links").lines;
    assert_eq!(lines.len(), 2);
    let buttons: Vec<_> = lines
        .iter()
        .flat_map(|l| [&l.open, &l.remove])
        .map(|a| a.as_ref().expect("both sessions are on the board"))
        .map(|a| (format!("answer-{}", a.id), a.action.clone()))
        .collect();
    presses("work-there-and-back", scene, &buttons);
}

/// The lines about links of the session that shows on its own screen.
fn link_lines(scene: &Scene) -> Vec<desktop_model::links::LinkLineProps> {
    let desktop_model::props::ScreenProps::Work(work) = scene.props().1 else {
        panic!("the session's own screen");
    };
    work.link.expect("links").lines
}

/// Where the work is now, and where it went before, one session twice.
fn work_past_links() {
    let scene = scenes::work_past_links();
    let lines = link_lines(&scene);
    let past: Vec<bool> = lines.iter().map(|l| l.past).collect();
    assert_eq!(past, [false, true, true]);
    assert_eq!(lines[2].place, "Mac mini");
    assert!(lines[2].open.is_none(), "it is on no board here");
    let removes: Vec<_> = lines
        .iter()
        .filter_map(|l| l.remove.as_ref())
        .map(|a| (format!("answer-{}", a.id), a.action.clone()))
        .collect();
    assert_eq!(removes.len(), 3);
    presses("work-past-links-presses", scene, &removes);
    let spoken = format!("{}, {}, Mac mini", lines[2].text, lines[2].detail);
    check("work-past-links", scenes::work_past_links(), &[&spoken]);
    check(
        "now-past-links",
        scenes::now_past_links(),
        &["Link existing session"],
    );
}

/// A teammate's linked session: the line says who and where, and nothing here changes it.
fn work_teammate_linked() {
    let scene = scenes::work_teammate_linked();
    let lines = link_lines(&scene);
    assert_eq!(lines[0].place, "landing-page · Ben · Ben's MacBook");
    let line = format!("{}, {}, {}", lines[0].text, lines[0].detail, lines[0].place);
    check_without(
        "work-teammate-linked",
        scene,
        &[&line, "Open that session"],
        &["Remove link", "Link existing session"],
    );
    let history = scenes::history_teammate_linked();
    let days = history.model.history_props(history.now).days;
    let mut rows = days.into_iter().flat_map(|d| d.rows);
    let word = "Continued in Claude Code";
    assert!(rows.any(|r| r.style.word == word), "in History");
    check("history-teammate-linked", history, &[]);
}

fn work_link_ask() {
    check(
        "work-link-ask",
        scenes::work_link_ask(),
        &["Did you continue in Antigravity?", "Link sessions"],
    );
}

/// The linked session says where its work went on, and offers no hand over.
fn work_linked() {
    check_without(
        "work-linked",
        scenes::work_linked(),
        &["Open that session", "Remove link", "Link existing session"],
        &["Continue"],
    );
}

fn work_came_from() {
    check(
        "work-came-from",
        scenes::work_came_from(),
        &["Open that session", "Remove link"],
    );
}

fn history_linked() {
    let scene = scenes::history_linked();
    let row = scene
        .model
        .history_props(scene.now)
        .days
        .into_iter()
        .flat_map(|d| d.rows)
        .find(|r| r.id == testkit::core::STOPPED)
        .expect("the linked session is in History");
    assert_eq!(row.style.word, "Continued in Antigravity");
    check("history-linked", scene, &[]);
}

/// No git: the files the session edited, with no counts, no line about them and no warning.
fn now_changed_plain() {
    let scene = scenes::now_changed_plain();
    let sel = scene.model.now_props(scene.now).selected.expect("selected");
    assert!(sel.files.iter().all(|f| f.added.is_none()));
    assert_eq!(sel.files_note, None);
    check("now-changed-plain", scene, &["notes/cart.md, edited 11:57"]);
}

/// The stopped card says when its usage limit resets, and may wait until then.
fn now_limit_today() {
    let scene = scenes::now_limit_today();
    let c = stopped_card(&scene);
    assert_eq!(c.reset.as_deref(), Some("The limit resets at 18:00."));
    assert_eq!(c.aside.expect("Wait until").label, "Wait until 18:00");
    check(
        "now-limit-today",
        scene,
        &["The limit resets at 18:00.", "Wait until 18:00"],
    );
}

/// A reset on another day says the day.
fn now_limit_tomorrow() {
    let scene = scenes::now_limit_tomorrow();
    let c = stopped_card(&scene);
    assert_eq!(
        c.reset.as_deref(),
        Some("The limit resets tomorrow at 09:00.")
    );
    check(
        "now-limit-tomorrow",
        scene,
        &[
            "The limit resets tomorrow at 09:00.",
            "Wait until tomorrow 09:00",
        ],
    );
}

/// Once the time has passed: the line says so and the usual answers are there.
fn now_limit_reset() {
    let scene = scenes::now_limit_reset();
    let c = stopped_card(&scene);
    assert_eq!(c.reset.as_deref(), Some("The limit has reset."));
    assert!(c.aside.is_none());
    assert!(c.answers.iter().any(|a| a.label.starts_with("Continue in")));
    check("now-limit-reset", scene, &["The limit has reset."]);
}

fn stopped_card(scene: &scenes::Scene) -> desktop_model::sessions::CardProps {
    scene
        .model
        .now_props(scene.now)
        .groups
        .into_iter()
        .flat_map(|g| g.cards)
        .find(|c| c.id == testkit::core::STOPPED)
        .expect("the stopped card")
}

fn now_offline() {
    check("now-offline", scenes::now_offline(), &[]);
}

fn now_empty() {
    check("now-empty", scenes::now_empty(), &["No live sessions"]);
}

fn history_empty() {
    check(
        "history-empty",
        scenes::history_empty(),
        &["No session history yet"],
    );
}

fn now_filter_empty() {
    check(
        "now-filter-empty",
        scenes::now_filter_empty(),
        &["No replies needed"],
    );
}

fn work_stopped() {
    check(
        "work-stopped",
        scenes::work_stopped(),
        &["Sessions, 2 need you"],
    );
}

fn work_stop_hero() {
    check_without(
        "work-stop-hero",
        scenes::work_stop_hero(),
        &[
            "Claude Code hit its usage limit",
            "Continue",
            "Session plan",
        ],
        &["Hand over session"],
    );
}

fn work_launching() {
    check(
        "work-launching",
        scenes::work_launching(),
        &["Hand over session", "Open Antigravity in Terminal"],
    );
}

fn work_fence_refused() {
    check(
        "work-fence-refused",
        scenes::work_fence_refused(),
        &["Hand over session", "Try again in Antigravity"],
    );
}

fn continue_original_conversation() {
    let mut scene = scenes::continue_picking();
    scene.send(desktop_model::app::Msg::PickTool(
        rules::session::Agent::ClaudeCode,
    ));
    check_without(
        "continue-original",
        scene,
        &["Resume conversation", "Resume"],
        &["Hand over session"],
    );
}

fn continue_picking() {
    check(
        "continue-picking",
        scenes::continue_picking(),
        &[
            "Antigravity",
            "Antigravity model: Default, selected",
            "Antigravity effort: Default, selected",
        ],
    );
}

fn continue_with_named_model() {
    let scene = scenes::continue_with_named_model();
    let (_, screen) = scene.props();
    let desktop_model::props::ScreenProps::Work(w) = screen else {
        panic!("the session's screen");
    };
    assert_eq!(w.cont.picked_word, "antigravity");
    let o = w.cont.options.as_ref().expect("Antigravity's picks");
    // The typed name is the model: no pick of the list is.
    assert_eq!(o.model_field.text, "Orchestrator (Neon)");
    assert_eq!(o.model_field.error, None);
    assert!(o.models.iter().all(|p| !p.selected));
    check_without(
        "continue-with-named-model",
        scene,
        &[
            "Antigravity model: Default",
            "Antigravity effort: None",
            "Antigravity effort: High, selected",
            "Antigravity effort: Max",
        ],
        &[
            "Antigravity model: Default, selected",
            "Antigravity effort: Minimal",
        ],
    );
}

fn continue_with_model() {
    let scene = scenes::continue_with_model();
    let (_, screen) = scene.props();
    let desktop_model::props::ScreenProps::Work(w) = screen else {
        panic!("the session's screen");
    };
    assert_eq!(w.cont.picked_word, "claude-code");
    let o = w
        .cont
        .options
        .as_ref()
        .expect("Claude Code's model and effort");
    let picked = |picks: &[desktop_model::launch::LaunchPickProps]| -> Vec<String> {
        picks
            .iter()
            .filter(|p| p.selected)
            .map(|p| p.label.clone())
            .collect()
    };
    assert_eq!(picked(&o.models), ["Opus"]);
    assert_eq!(picked(&o.efforts), ["High"]);
    check_without(
        "continue-with-model",
        scene,
        &[
            "Claude Code model: Default",
            "Claude Code model: Opus, selected",
            "Claude Code effort: High, selected",
            "Claude Code effort: Max",
        ],
        &["Claude Code model: Default, selected"],
    );
}

fn project_plans() {
    check(
        "project-plans",
        scenes::project_plans(),
        &["Open full plan"],
    );
}

fn files_plan_start() {
    let scene = scenes::files_plan_start();
    check(
        "files-plan-start",
        scene,
        &[
            "Claude Code model: Opus, selected",
            "Claude Code effort: High, selected",
        ],
    );
}

fn continue_waiting() {
    check(
        "continue-waiting",
        scenes::continue_waiting(),
        &["Hand over session"],
    );
}

fn continued() {
    let scene = scenes::continued();
    let (_, screen) = scene.props();
    let desktop_model::props::ScreenProps::Work(w) = screen else {
        panic!("the work is open")
    };
    assert_eq!(w.tab, desktop_model::work::WorkTab::Plan);
    assert!(w.cont.message.contains("Antigravity"));
    check_without(
        "continued",
        scene,
        &["Session plan", &w.cont.message],
        &["Hand over session"],
    );
}

fn cancelled_picker() {
    let mut scene = scenes::continue_picking();
    scene.send(desktop_model::app::Msg::CancelContinue { now: scene.now });
    check_without(
        "cancelled-picker",
        scene,
        &["Session plan", "Continue"],
        &["Hand over session"],
    );
}

fn history() {
    let scene = scenes::history();
    let history = scene.model.history_props(scene.now);
    let label = history.days[0].rows[0].spoken.clone();
    check_without(
        "history",
        scene,
        &[&label],
        &["Weekly activity", "+ New plan"],
    );
}

fn list_search_keys() {
    use desktop_model::Msg;
    use std::{cell::RefCell, rc::Rc};
    for (mut scene, query, clear) in [
        (
            scenes::plans(),
            Msg::SetPlansSearch("missing".into()),
            Action::SetPlansSearch(String::new()),
        ),
        (
            scenes::projects_multi(),
            Msg::SetProjectsSearch("missing".into()),
            Action::SetProjectsSearch(String::new()),
        ),
    ] {
        scene.send(query);
        let (shell, screen) = scene.props();
        let mut cx = context();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let events = seen.clone();
        let callback = UiCallback::new(move |action, _, _| events.borrow_mut().push(action));
        let window: AnyWindowHandle = cx
            .open_window(size(px(860.), px(620.)), move |window, cx| {
                let view = cx.new(|_| Root::new(shell, screen, callback));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap()
            .into();
        let find = if cfg!(target_os = "macos") {
            "cmd-f"
        } else {
            "ctrl-f"
        };
        for key in [find, "escape"] {
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.dispatch_keystroke(gpui_kit::Keystroke::parse(key).unwrap(), cx);
            })
            .unwrap();
        }
        cx.run_until_parked();
        assert!(
            seen.borrow().contains(&clear),
            "expected {clear:?}, got {seen:?}"
        );
    }
}

fn history_no_match() {
    let mut scene = scenes::history();
    scene.send(desktop_model::app::Msg::SetHistorySearch("missing".into()));
    check("history-no-match", scene, &["No matching sessions"]);
}

fn plans() {
    let scene = scenes::plans();
    let (_, screen) = scene.props();
    let desktop_model::props::ScreenProps::Plans(p) = screen else {
        panic!("the Plans screen");
    };
    let titles: Vec<&str> = p.groups.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(titles, ["Needs you", "In progress", "Not started", "Done"]);
    // The stopped session's plan is on top and offers Continue; a working one doesn't.
    let first = &p.groups[0].rows[0];
    let go_on = first.button.as_ref().expect("Continue");
    assert!(go_on.primary && go_on.label == "Continue");
    let stopped = Action::OpenWork(testkit::core::STOPPED.into());
    assert_eq!(first.open, stopped);
    let filled = |g: usize| {
        let buttons = p.groups[g].rows.iter().filter_map(|r| r.button.as_ref());
        buttons.filter(|b| b.primary).count()
    };
    assert_eq!((filled(1), filled(2)), (0, 0));
    // A finished plan offers nothing.
    assert!(p.groups[3].rows.iter().all(|r| r.button.is_none()));
    // The plan written by hand has no session: it offers Start, with the provider it would run.
    let rows = || p.groups.iter().flat_map(|g| &g.rows);
    let by_hand = rows()
        .find(|r| r.title == "Q3 rollout")
        .expect("Q3 rollout");
    let start = by_hand.button.clone().expect("Start").spoken;
    assert!(start.starts_with("Start Q3 rollout with "), "{start}");
    check(
        "plans",
        scene,
        &[
            "Plans",
            "Needs you. Checkout fails when the cart is empty. Stopped: usage limit. 3 of 6 steps \
             done. Claude Code. Now: Wire retry backoff into webhook worker. Project shop. Only you.",
            "Not started. Q3 rollout. 0 of 6 steps done. Written by hand. Project shop.",
            &start,
        ],
    );
}

fn plans_by_provider() {
    let scene = scenes::plans_by_provider();
    let (_, screen) = scene.props();
    let desktop_model::props::ScreenProps::Plans(p) = screen else {
        panic!("the Plans screen");
    };
    let titles: Vec<&str> = p.groups.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Claude Code", "Antigravity", "Codex", "Written by hand"]
    );
    check("plans-by-provider", scene, &[]);
}

fn now_loop_warning() {
    let scene = scenes::now_loop_warning();
    let line = scene
        .model
        .now_props(scene.now)
        .groups
        .iter()
        .flat_map(|g| {
            g.cards
                .iter()
                .filter_map(|c| c.loop_warning.as_ref())
                .chain(g.lines.iter().filter_map(|l| l.loop_warning.as_ref()))
                .collect::<Vec<_>>()
        })
        .map(|w| w.line.clone())
        .next()
        .expect("a row with a loop warning");
    assert!(line.ends_with("may be going in circles: the same test failed 3 times."));
    check("now-loop-warning", scene, &[line.as_str()]);
}

fn files_empty() {
    check("files-empty", scenes::files_empty(), &[]);
}

fn files_project_empty() {
    let mut project = scenes::project("ok");
    project["counts"]["files"] = 0.into();
    let mut scene = scenes::files_with(vec![project], vec![], true);
    scene.send(desktop_model::app::Msg::SetFilesViewMode(
        desktop_model::files::FilesViewMode::Deleted,
    ));
    check(
        "files-empty-recovery",
        scene,
        &["← All files", "design/old-logo.png"],
    );
    let mut project = scenes::project("ok");
    project["counts"]["files"] = 0.into();
    check_without(
        "files-project-empty",
        scenes::files_with(vec![project], vec![], true),
        &[
            "New plan in this project",
            "New file",
            "Import…",
            "Deleted",
            "Repositories",
        ],
        &[
            "All files",
            "Recent",
            "Attention",
            "Open folder",
            "Synced on this machine",
        ],
    );
}

fn files_up_to_date() {
    check(
        "files-up-to-date",
        scenes::files_up_to_date(),
        &["shop: Up to date", "Projects", "Synced on this machine"],
    );
}

fn files_waiting() {
    check(
        "files-waiting",
        scenes::files_waiting(),
        &[
            "notes/standup.md: Waiting to send",
            "design/colours.md: A newer version is coming",
        ],
    );
}

fn files_only_here() {
    // Its files are nowhere else: there is no switch to stop syncing them here.
    check_without(
        "files-only-here",
        scenes::files_only_here(),
        &["shop: Only on this machine"],
        &["Synced on this machine", "Not synced on this machine"],
    );
}

fn files_conflict() {
    check(
        "files-conflict",
        scenes::files_conflict(),
        &["notes/rollout.md: two versions were kept."],
    );
}

fn files_held_back() {
    check(
        "files-held-back",
        scenes::files_held_back(),
        &["scripts/deploy.sh wasn't sent: it holds an AWS access key."],
    );
}

fn files_refused() {
    check("files-refused", scenes::files_refused(), &[]);
}

fn files_folder_missing() {
    check(
        "files-folder-missing",
        scenes::files_folder_missing(),
        &["The folder of project shop isn't where it was."],
    );
}

fn files_many_missing() {
    check(
        "files-many-missing",
        scenes::files_many_missing(),
        &["31 of 40 files of project shop are gone from the folder."],
    );
}

/// However many cards an opened project has, its files keep most of the window, and the cards
/// scroll on their own up to the last one.
fn files_open_many_needs() {
    let scene = scenes::files_open_many_needs();
    let last = format!(
        "scripts/key-{:02}.sh wasn't sent: it holds an AWS access key.",
        scenes::MANY_NEEDS - 1
    );
    let (_, h) = scene.size();
    let mut cx = context();
    let window = open(&mut cx, &scene);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        shoot(&mut cx, window, "files-open-many-needs", mode);
    }
    let files = cx
        .update_window(window, |_, w, _| w.find("tree-scroll").bounds())
        .unwrap();
    assert!(
        files.size.height >= px(h * 0.3) && files.bottom() <= px(h),
        "the files have no room: {files:?} in a window {h} high"
    );
    cx.update_window(window, |_, w, cx| {
        let down = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-5000.)));
        w.scroll("project-notices", down, cx);
        w.render_frame(cx);
    })
    .unwrap();
    let (cards, card) = cx
        .update_window(window, |_, w, _| {
            (
                w.find("project-notices").bounds(),
                w.find_by_label(&last).bounds(),
            )
        })
        .unwrap();
    assert!(
        card.top() >= cards.top() && card.bottom() <= cards.bottom(),
        "the last card is out of reach: card {card:?}, cards {cards:?}"
    );
}

fn files_offline() {
    check("files-offline", scenes::files_offline(), &[]);
}

fn files_share_offer() {
    check(
        "files-share-offer",
        scenes::files_share_offer(),
        &[
            "The files of project shop are only on this computer, and its repository shop is in team Acme now.",
            "Share with Acme",
        ],
    );
}

/// The team refused the last share: the offer says why in one line.
fn files_share_refused() {
    check(
        "files-share-refused",
        scenes::files_share_refused(),
        &[
            "Share with Acme",
            "Not shared: the team refused it. Another project of this team has that name.",
        ],
    );
}

/// Share with Acme on Projects is held as on Sessions: the offer left, and the line says so.
fn files_sharing() {
    let scene = scenes::files_sharing();
    let p = scene.model.files_props(scene.now);
    assert!(p.needs.is_empty(), "{:?}", p.needs);
    assert_eq!(p.undo.unwrap().text, "Sharing shop with Acme");
    check_without(
        "files-sharing",
        scene,
        &["Sharing shop with Acme", "Undo"],
        &["Share with Acme"],
    );
}

fn files_deleted() {
    check(
        "files-deleted",
        scenes::files_deleted(),
        &[
            "← All files",
            "design/old-logo.png",
            "notes/draft.md",
            "Delete design/old-logo.png permanently",
            "Delete notes/draft.md permanently",
            "Empty deleted files",
            "Delete design/old-logo.png permanently? It can't be restored after this.",
        ],
    );
}

fn files_selected() {
    check(
        "files-selected",
        scenes::files_selected(),
        &[
            "Delete selected (2)",
            "Clear selection",
            "Delete folder notes",
            "Delete folder design",
            "Untick notes/rollout.md",
            "Tick scripts/deploy.sh",
        ],
    );
}

fn files_versions() {
    check(
        "files-versions",
        scenes::files_versions(),
        &["Delete old versions"],
    );
}

/// A project's big files: kind and size, where each is, previews, progress and the actions.
fn files_big() {
    check(
        "files-big",
        scenes::files_big(),
        &[
            "Transfers",
            "Get media/launch-video.mov",
            "Cancel media/standup.m4a",
            "Free design/hero.png",
            "Import…",
        ],
    );
}

/// The list of projects says how many files are not on this machine.
fn files_big_projects() {
    let scene = scenes::files_big_projects();
    let p = scene.model.files_props(scene.now);
    assert_eq!(
        p.projects[0].not_here.as_deref(),
        Some("1 not on this machine")
    );
    check("files-big-projects", scene, &["Transfers"]);
}

/// A picture's own view: its facts, the large preview, Free allowed and Get with why not.
fn files_big_picture() {
    check_without(
        "files-big-picture",
        scenes::files_big_picture(),
        &[
            "Preview of design/hero.png",
            "Picture, image/png, 6000 × 4000 pixels, 38 MiB.",
            "Get",
            "It is on this machine.",
            "Free",
            "Cancel",
            "Free design/hero.png",
        ],
        &["Copy", "Picture, no preview"],
    );
}

/// A video not on this machine: Get, nothing to open, and its kind's picture for a preview.
fn files_big_video() {
    check_without(
        "files-big-video",
        scenes::files_big_video(),
        &[
            "Video, video/quicktime, 3840 × 2160 pixels, 12 min 34 s, 1.2 GiB.",
            "Get",
            "Get media/launch-video.mov",
            "It isn't on this machine.",
            "Video, no preview",
        ],
        &["Open", "Show in Finder"],
    );
}

/// A preview file that is gone breaks neither the row nor the view.
fn files_big_preview_gone() {
    check(
        "files-big-preview-gone",
        scenes::files_big_preview_gone(),
        &["Preview of design/hero.png", "Free", "Free design/hero.png"],
    );
}

/// Free refused by the core: its sentence beside the file.
fn files_big_free_refused() {
    let said = format!(
        "{} Nothing was changed.",
        rules::project_presence::UNSENT_NOT_FREED
    );
    check(
        "files-big-free-refused",
        scenes::files_big_free_refused(),
        &[&said],
    );
}

/// An older core sends no `stored`: the files are drawn as before, with no action.
fn files_big_old_core() {
    check_without(
        "files-big-old-core",
        scenes::files_big_old_core(),
        &["media/launch-video.mov: Up to date"],
        &["Get media/launch-video.mov", "Transfers"],
    );
}

/// "Auto-download project files up to" on Settings, with the core's value chosen.
fn settings_fetch() {
    let scene = scenes::settings_fetch();
    let f = settings(&scene).fetch_up_to.expect("the setting");
    assert!(f.choices.iter().any(|c| c.selected && c.label == "25 MiB"));
    check(
        "settings-fetch",
        scene,
        &[
            "Auto-download project files up to 25 MiB",
            "Auto-download project files up to 5.0 GiB",
        ],
    );
}

fn files_history() {
    check(
        "files-history",
        scenes::files_history(),
        &["Open full screen"],
    );
}

fn files_fullscreen() {
    check(
        "files-fullscreen",
        scenes::files_fullscreen(),
        &["Full screen: notes/rollout.md", "Exit full screen"],
    );
}

fn files_double_click_opens_fullscreen() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let scene = scenes::files_history();
    let (shell, screen) = scene.props();

    let mut cx = context();
    let seen: Rc<RefCell<Vec<Action>>> = Rc::new(RefCell::new(Vec::new()));
    let seen_cb = seen.clone();
    let on_action = UiCallback::new(move |action: Action, _window, _cx| {
        seen_cb.borrow_mut().push(action);
    });

    let window: AnyWindowHandle = cx
        .open_window(
            size(px(brand::WINDOW_W), px(brand::WINDOW_H)),
            move |window, cx| {
                let view = cx.new(|_| Root::new(shell, screen, on_action));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            },
        )
        .expect("the window opens headless")
        .into();

    for _ in 0..4 {
        cx.advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    let row_id = gpui_kit::SharedString::from("tree-file-f11e0000-0000-4000-8000-000000000000");

    // Single click selects in the side inspector.
    cx.update_window(window, |_, window, cx| {
        window.click(row_id.clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        seen.borrow().iter().any(|a| matches!(
            a,
            Action::OpenFileHistory(_, f) if f == "f11e0000-0000-4000-8000-000000000000"
        )),
        "single click should emit OpenFileHistory, got {:?}",
        seen.borrow()
    );

    // Double click opens the file in full screen.
    seen.borrow_mut().clear();
    cx.update_window(window, |_, window, cx| {
        window.double_click(row_id.clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        seen.borrow().iter().any(|a| matches!(
            a,
            Action::OpenFileFullScreen(_, f) if f == "f11e0000-0000-4000-8000-000000000000"
        )),
        "double click should emit OpenFileFullScreen, got {:?}",
        seen.borrow()
    );

    // Clicking the inspector's Full screen button opens full screen.
    seen.borrow_mut().clear();
    cx.update_window(window, |_, window, cx| {
        window.click("inspect-fullscreen", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        seen.borrow()
            .iter()
            .any(|a| matches!(a, Action::SetFileFullScreen(true))),
        "Full screen button should emit SetFileFullScreen(true), got {:?}",
        seen.borrow()
    );

    // Dragging the split divider widens the inspector pane.
    let before = cx
        .update_window(window, |_, window, _| {
            window
                .try_find("file-inspector")
                .expect("file inspector rendered")
                .bounds()
        })
        .unwrap();
    let handle_pt = gpui_kit::point(before.left(), before.center().y);
    let drag_to = gpui_kit::point(before.left() - px(80.), before.center().y);
    cx.update_window(window, |_, window, cx| {
        window.drag(handle_pt, drag_to, cx);
    })
    .unwrap();
    for _ in 0..3 {
        cx.advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
    let after = cx
        .update_window(window, |_, window, _| {
            window
                .try_find("file-inspector")
                .expect("file inspector rendered")
                .bounds()
        })
        .unwrap();
    assert!(
        after.size.width > before.size.width + px(40.),
        "expected inspector width to grow after dragging split divider: before={:?}, after={:?}",
        before.size.width,
        after.size.width
    );
}

/// Both clicks of a double click must fall on the row of one file to show it full screen.
fn files_double_click_on_two_rows() {
    let opened = |live: &Live| {
        let desktop_model::props::ScreenProps::Files(p) = live.scene.borrow().props().1 else {
            panic!("another screen");
        };
        let file = p.open.and_then(|o| o.history).expect("an opened file");
        (file.file, file.full_screen)
    };
    let mut live = Live::open(scenes::files_history());
    let [one, two] = [0, 1].map(|n| format!("f11e0000-0000-4000-8000-00000000000{n}"));
    let at = |live: &mut Live, id: String| live.find(&id).bounds().center();
    let [first, second] = [&one, &two].map(|file| at(&mut live, format!("tree-file-{file}")));
    // The first click opens a file. That may move the rows, and another one comes under the hand.
    live.click_of_two(1, second);
    live.click_of_two(2, first);
    assert_eq!(opened(&live), (two.clone(), false));

    // The first on something else, after a click on that row.
    let folder = at(&mut live, "dir-scripts".to_owned());
    let second = at(&mut live, format!("tree-file-{two}"));
    live.click_of_two(1, second);
    live.click_of_two(1, folder);
    live.click_of_two(2, second);
    assert_eq!(opened(&live), (two.clone(), false));

    live.click_of_two(1, second);
    live.click_of_two(2, second);
    assert_eq!(opened(&live), (two, true));
}

fn handover_with_plan() {
    let mut scene = scenes::work_with_plan();
    scene.wide = true;
    scene.send(desktop_model::app::Msg::OpenContinue);
    let (_, screen) = scene.props();
    let desktop_model::props::ScreenProps::Work(w) = screen else {
        panic!("the work is open")
    };
    assert_eq!(w.plan_detail.done, 3);
    assert_eq!(w.cont.picked_word, "antigravity");
    let mut cx = context();
    for (name, size) in [
        ("handover-with-plan", scene.size()),
        ("handover-compact", (800., 660.)),
    ] {
        let window = open_at(&mut cx, &scene, size);
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            shoot(&mut cx, window, name, mode);
            cx.update_window(window, |_, window, _| {
                let panel = window
                    .try_find_by_label("Hand over session")
                    .unwrap()
                    .bounds();
                let plan = window.try_find_by_label("Session plan").unwrap().bounds();
                assert!(window.try_find_by_label("Continue").is_some());
                assert!(
                    window
                        .try_find_by_label("Continue in Antigravity")
                        .is_none()
                );
                if size.0 > 1000. {
                    assert!(panel.right() <= plan.left());
                } else {
                    assert!(plan.bottom() <= panel.top());
                }
            })
            .unwrap();
        }
    }
}

fn work_with_plan() {
    let scene = scenes::work_with_plan();
    let (_, screen) = scene.props();
    let desktop_model::props::ScreenProps::Work(w) = &screen else {
        panic!("the work is open");
    };
    let title = &w.row.as_ref().expect("the work's row").title;
    let (plan, _) = w.plan.as_ref().expect("the work's plan");
    assert_eq!(plan, &scenes::stopped_plan());
    assert!(
        plan.contains(&rules::project::name_from(title)),
        "{plan} is named after {title:?}"
    );
    assert_eq!(w.plan_detail.done, 3);
    assert_eq!(w.plan_detail.left, 3);
    check("work-with-plan", scene, &["Sessions, 2 need you"]);
}

fn work_project_files() {
    check(
        "work-project-files",
        scenes::work_project_files(),
        &["Sessions, 2 need you"],
    );
}

fn add_repo_modal() {
    let mut scene = scenes::add_repo_modal();
    scene.send(desktop_model::Msg::SetAddRepoFolder(
        "/Users/ana/Code/brand-kit".into(),
    ));
    check_without(
        "add-repo-modal",
        scene,
        &["Add repository or folder", "Link folder"],
        &["New project", "New plan", "Change"],
    );
}

fn new_project_folder() {
    let mut scene = scenes::new_project_modal();
    scene.send(desktop_model::Msg::TrackFolderForNewProject { now: scene.now });
    check_without(
        "new-project-folder",
        scene,
        &["Add repository or folder", "Use folder"],
        &["New project", "New plan", "Link folder"],
    );
}

fn new_project_folder_draft() {
    let mut scene = scenes::new_project_modal();
    scene.send(desktop_model::Msg::TrackFolderForNewProject { now: scene.now });
    scene.send(desktop_model::Msg::SetAddRepoFolder(
        "/Users/ana/Code/brand-kit".into(),
    ));
    scene.send(desktop_model::Msg::SubmitAddRepo { now: scene.now });
    check_without(
        "new-project-folder-draft",
        scene,
        &["New project", "Remove brand-kit"],
        &["Add repository or folder", "New plan"],
    );
}

fn settings_cannot_link_repositories() {
    check_without(
        "settings-no-link",
        scenes::settings_repositories(),
        &[],
        &["Track folder…", "Link project"],
    );
}

fn welcome_try_it() {
    check("welcome-try-it", scenes::welcome_try_it(), &[]);
}

fn team_popover() {
    check("team-popover", scenes::team_popover(), &[]);
}

/// At 800 points the inspector and the file list share just over 570 points.
fn narrow_tabs() {
    for (name, scene, labels) in [
        ("plans-narrow", scenes::plans(), &["By project"][..]),
        (
            "settings-narrow",
            scenes::settings_fetch(),
            &["Repositories", "Dark"][..],
        ),
        (
            "inspector-narrow",
            scenes::files_history(),
            &["Deleted", "Content", "Preview", "Raw"][..],
        ),
    ] {
        let mut cx = context();
        let window = open_at(&mut cx, &scene, (800., 660.));
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            shoot(&mut cx, window, name, mode);
            cx.update_window(window, |_, window, _| {
                for &label in labels {
                    let bounds = window
                        .try_find_by_label(label)
                        .unwrap_or_else(|| panic!("missing {label} in {name}"))
                        .bounds();
                    assert!(
                        bounds.left() >= px(0.)
                            && bounds.right() <= px(800.)
                            && bounds.bottom() <= px(660.),
                        "{name}: {label} outside window {bounds:?}"
                    );
                    if label == "Deleted" {
                        let pane = window
                            .try_find("file-inspector")
                            .expect("inspector")
                            .bounds();
                        assert!(
                            bounds.right() <= pane.left(),
                            "Deleted overlaps the inspector"
                        );
                    }
                }
            })
            .unwrap();
        }
    }
}

fn project_and_settings_tabs() {
    use desktop_model::app::{Msg, SettingsTab};
    use desktop_model::files::{ContentFormat, ProjectTab};

    let mut project = scenes::files_waiting();
    project.send(Msg::SetProjectTab(ProjectTab::Sessions));
    check("project-sessions", project, &[]);
    let mut filtered = scenes::files_waiting();
    filtered.send(Msg::SetFileSearch("standup".into()));
    check_without(
        "files-filtered",
        filtered,
        &["notes/standup.md: Waiting to send"],
        &[
            "Recent",
            "Attention",
            "Tree",
            "design/colours.md: A newer version is coming",
        ],
    );
    let mut raw = scenes::files_fullscreen();
    raw.send(Msg::SetContentFormat(ContentFormat::Raw));
    check("files-raw", raw, &["Exit full screen"]);
    let mut scene = scenes::settings_repositories();
    scene.send(Msg::SetSettingsTab {
        tab: SettingsTab::Account,
        now: scene.now,
    });
    check_without(
        "settings-account",
        scene,
        &["General", "Account & Teams", "Repositories"],
        &["Policies", "Cloud Keys"],
    );
}

fn settings_advanced() {
    use desktop_model::app::Msg;
    let mut scene = scenes::settings_repositories();
    let props = settings(&scene);
    assert!(props.selected_repo.is_none());
    let now = scene.now;
    let toggle = |index: usize| Msg::ToggleRepoAdvanced {
        repo: api::RepositoryId::new(props.repos[index].id.clone()),
        now,
    };
    let team = toggle(0);
    let local = toggle(1);
    let close = toggle(1);
    scene.send(team);
    let policy = settings(&scene).selected_repo.expect("team rules");
    assert_eq!(policy.failed, None);
    assert_eq!(policy.id, props.repos[0].id);
    assert_ne!(policy.checkpoint_retention, "—");
    check(
        "settings-advanced",
        scene,
        &["Edit rules ↗", "Manage keys ↗"],
    );
    let mut scene = scenes::settings_repositories();
    scene.send(toggle(0));
    scene.send(local);
    let defaults = settings(&scene).selected_repo.expect("local defaults");
    assert_eq!(defaults.id, props.repos[1].id);
    assert_eq!(defaults.checkpoint_retention, "14 days");
    scene.send(close);
    assert!(settings(&scene).selected_repo.is_none());
    check_without(
        "settings-collapsed",
        scene,
        &["Advanced settings for hushrun"],
        &["Edit rules ↗", "Manage keys ↗", "Policies", "Cloud Keys"],
    );
}

fn files_repos_tab() {
    use desktop_model::app::Msg;
    use desktop_model::files::{ProjectTab, RepoPicker};

    let project = || {
        let mut scene = scenes::projects_multi();
        scene.send(Msg::OpenProject {
            project: api::ProjectId::new(scenes::PROJECT),
            now: scene.now,
        });
        scene.send(Msg::SetProjectTab(ProjectTab::Repositories));
        scene
    };
    check_without(
        "files-repos-tab",
        project(),
        &["+ Add repository", "▸ Project options"],
        &[
            "Link GitHub repository",
            "Add from disk…",
            "Keep local only",
        ],
    );
    let mut local = project();
    local.send(Msg::SetRepoPicker(Some(RepoPicker::Local)));
    check_without(
        "files-repos-local",
        local,
        &["Add repository", "Add from disk…", "Link"],
        &["Link GitHub repository"],
    );
    let mut github = scenes::files_repos_tab();
    github.send(Msg::SetRepoPicker(Some(RepoPicker::Github)));
    check("files-repos-github", github, &["Link GitHub repository"]);
    let mut options = scenes::files_repos_tab();
    options.send(Msg::ToggleProjectOptions);
    check("files-repos-options", options, &["Synced on this machine"]);
}

fn plans_empty() {
    for (name, mut scene, label) in [
        ("plans-empty", scenes::files_up_to_date(), "+ New plan"),
        ("plans-no-project", scenes::files_empty(), "+ New project"),
    ] {
        scene.send(desktop_model::app::Msg::Show {
            section: desktop_model::app::Section::Plans,
            now: scene.now,
        });
        check(name, scene, &[label]);
    }
}

fn plan_model_names() {
    use desktop_model::{Msg, Out};
    let mut scene = scenes::new_plan_modal();
    let tool = rules::session::Agent::Codex;
    scene.send(Msg::SetNewPlanProvider(tool));
    scene.send(Msg::TogglePlanSettings);
    let out = scene.model.update(Msg::ReadLaunchModels(tool));
    let [Out::ReadLaunchModels { generation, .. }] = out.as_slice() else {
        panic!("lookup")
    };
    scene.send(Msg::LaunchModelsRead {
        tool,
        generation: *generation,
        result: Ok((1..=16)
            .map(|i| (format!("model-{i}"), format!("Model {i}")))
            .collect()),
    });
    scene.send(Msg::SetLaunchModel {
        tool,
        model: Some("model-2".into()),
    });
    check(
        "plan-model-names",
        scene,
        &["Refresh models", "Codex model: Model 2, selected"],
    );
}

fn new_plan_modal() {
    use desktop_model::app::{Msg, Section};
    check(
        "new-plan-modal",
        scenes::new_plan_modal(),
        &["New plan", "Provider settings"],
    );
    let mut scene = scenes::projects_multi();
    scene.send(Msg::SelectTeam(None));
    scene.send(Msg::Show {
        section: Section::Plans,
        now: scene.now,
    });
    scene.send(Msg::OpenNewPlan {
        project: None,
        title: None,
        now: scene.now,
    });
    scene.send(Msg::TogglePlanProjects);
    check("new-plan-projects", scene, &["Choose project"]);
    let mut settings = scenes::new_plan_modal();
    settings.send(Msg::TogglePlanSettings);
    check("new-plan-settings", settings, &["Provider settings"]);
}

fn projects_multi() {
    check(
        "projects-multi",
        scenes::projects_multi(),
        &["Projects", "+ New project"],
    );
}

fn new_project_modal() {
    check(
        "new-project-modal",
        scenes::new_project_modal(),
        &["New project", "All, 4", "Available, 1", "In projects, 3"],
    );
}

fn new_project_modal_move() {
    let mut scene = scenes::new_project_modal();
    scene.send(desktop_model::Msg::SetNewProjectName("Mobile App".into()));
    scene.send(desktop_model::Msg::SetNewProjectTeam(Some(
        api::TeamId::new("7ea70000-0000-4000-8000-000000000002"),
    )));
    scene.send(desktop_model::Msg::ToggleNewProjectRepo(
        api::RepositoryId::new("2e900000-0000-4000-8000-000000000003"),
    ));
    check(
        "new-project-modal-move",
        scene,
        &["New project", "Remove rondun"],
    );
}

fn project_card_opens_on_whole_card_click() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let scene = scenes::projects_multi();
    let (shell, screen) = scene.props();

    let mut cx = context();
    let seen: Rc<RefCell<Vec<Action>>> = Rc::new(RefCell::new(Vec::new()));
    let seen_cb = seen.clone();
    let on_action = UiCallback::new(move |action: Action, _window, _cx| {
        seen_cb.borrow_mut().push(action);
    });

    let window: AnyWindowHandle = cx
        .open_window(
            size(px(brand::WINDOW_W), px(brand::WINDOW_H)),
            move |window, cx| {
                let view = cx.new(|_| Root::new(shell, screen, on_action));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            },
        )
        .expect("the window opens headless")
        .into();

    for _ in 0..4 {
        cx.advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    let pid = "9a0e0000-0000-4000-8000-000000000002";
    // Clicking the card's centre (well away from the left-aligned "rondun" title) opens it.
    cx.update_window(window, |_, window, cx| {
        window.click(format!("project-card-{pid}"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        seen.borrow()
            .iter()
            .any(|a| matches!(a, Action::OpenProject(id) if id == pid)),
        "clicking project card should emit OpenProject, got {:?}",
        seen.borrow()
    );

    // Clicking "Open folder" inside the card must not also open the project.
    seen.borrow_mut().clear();
    cx.update_window(window, |_, window, cx| {
        window.click(format!("open-folder-{pid}"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        seen.borrow()
            .iter()
            .any(|a| matches!(a, Action::OpenPath(_))),
        "clicking Open folder should emit OpenPath, got {:?}",
        seen.borrow()
    );
    assert!(
        seen.borrow()
            .iter()
            .all(|a| !matches!(a, Action::OpenProject(_))),
        "clicking Open folder must not emit OpenProject, got {:?}",
        seen.borrow()
    );

    // Clicking the sync switch inside a team project card must not also open the project.
    let team_pid = scenes::PROJECT;
    seen.borrow_mut().clear();
    cx.update_window(window, |_, window, cx| {
        window.click(format!("follow-{team_pid}"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(
        seen.borrow()
            .iter()
            .any(|a| matches!(a, Action::SetFollow(id, _) if id == team_pid)),
        "clicking Synced switch should emit SetFollow, got {:?}",
        seen.borrow()
    );
    assert!(
        seen.borrow()
            .iter()
            .all(|a| !matches!(a, Action::OpenProject(_))),
        "clicking Synced switch must not emit OpenProject, got {:?}",
        seen.borrow()
    );
}

/// A refused join stays visible below the team picker.
fn settings_share_refused() {
    let scene = scenes::settings_share_refused();
    let p = scene.model.settings_props(scene.now);
    assert_eq!(p.available_teams.len(), 5, "{:?}", p.available_teams);
    check(
        "settings-share-refused",
        scene,
        &["Not shared: the team refused it. Only an owner of Acme adds a repository."],
    );
}

fn settings_repositories() {
    check(
        "settings-repositories",
        scenes::settings_repositories(),
        &["Settings", "Repositories"],
    );
}

/// Regression test for the v0.1.6 crash when typing in Create Team (or any Root modal input):
/// `InputEvent::Change` fires inside `Root`'s `subscribe_in` while `Root` is mutably leased.
/// If `on_action` synchronously calls `root.update(...)`, `Root` must defer the callback so it
/// never re-entrantly borrows `Root`.
fn create_team_input_does_not_reenter_root() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let mut scene = scenes::tools_signed_in();
    scene.send(desktop_model::Msg::OpenCreateTeam);
    let (shell, screen) = scene.props();

    let mut cx = context();
    let root_slot: Rc<RefCell<Option<gpui_kit::Entity<Root>>>> = Rc::new(RefCell::new(None));
    let seen: Rc<RefCell<Vec<Action>>> = Rc::new(RefCell::new(Vec::new()));

    let root_for_cb = root_slot.clone();
    let seen_for_cb = seen.clone();
    let screen_for_cb = screen.clone();
    let shell_for_cb = shell.clone();
    let on_action = UiCallback::new(move |action: Action, _window, cx| {
        seen_for_cb.borrow_mut().push(action.clone());
        let mut next_shell = shell_for_cb.clone();
        if let Action::SetCreateTeamName(ref name) = action
            && let Some(m) = next_shell.create_team.as_mut()
        {
            m.name = name.clone();
        }
        if let Some(root) = root_for_cb.borrow().clone() {
            // Mirrors desktop/app::refresh calling `root.update(cx, |r, cx| r.set(...))`
            // directly from `on_action`. Without `window.defer`, this panics with a
            // re-entrant entity lease error on the very first `InputEvent::Change`.
            root.update(cx, |r, cx| r.set(next_shell, screen_for_cb.clone(), cx));
        }
    });

    let root_for_open = root_slot.clone();
    let window: AnyWindowHandle = cx
        .open_window(
            size(px(brand::WINDOW_W), px(brand::WINDOW_H)),
            move |window, cx| {
                let view = cx.new(|_| Root::new(shell, screen, on_action));
                *root_for_open.borrow_mut() = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            },
        )
        .expect("the window opens headless")
        .into();

    // First render creates `Inputs` & subscriptions.
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();

    // Simulate real user typing into `create_team_name` -> `InputState::insert` emits
    // `InputEvent::Change` inside `Root`'s `subscribe_in`.
    let root = root_slot.borrow().clone().unwrap();
    cx.update_window(window, |_, window, cx| {
        let input = root
            .read(cx)
            .create_team_input()
            .expect("inputs initialized");
        input.update(cx, |s, cx| s.insert("Acme", window, cx));
    })
    .unwrap();
    for _ in 0..4 {
        cx.advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
    assert!(
        seen.borrow()
            .iter()
            .any(|a| matches!(a, Action::SetCreateTeamName(n) if n == "Acme")),
        "expected deferred SetCreateTeamName(\"Acme\"), got {:?}",
        seen.borrow()
    );
}

/// A window that does what its actions say, as the app does: the model takes each one, and the
/// root gets new props.
struct Live {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    root: gpui_kit::Entity<Root>,
    scene: Rc<RefCell<Scene>>,
    on_action: UiCallback<Action>,
}

impl Live {
    fn open(scene: Scene) -> Live {
        let mut cx = context();
        let (w, h) = scene.size();
        let (shell, screen) = scene.props();
        let scene = Rc::new(RefCell::new(scene));
        let slot: Rc<RefCell<Option<gpui_kit::Entity<Root>>>> = Rc::default();
        let on_action = {
            let (scene, slot) = (scene.clone(), slot.clone());
            UiCallback::new(move |action: Action, _, cx| {
                let now = scene.borrow().now;
                if let Some(msg) = action.msg(now, || "id".into()) {
                    scene.borrow_mut().send(msg);
                }
                let (shell, screen) = scene.borrow().props();
                if let Some(root) = slot.borrow().clone() {
                    root.update(cx, |r, cx| r.set(shell, screen, cx));
                }
            })
        };
        let (for_root, opened) = (on_action.clone(), slot.clone());
        let window = cx
            .open_window(size(px(w), px(h)), move |window, cx| {
                let view = cx.new(|_| Root::new(shell, screen, for_root));
                *opened.borrow_mut() = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .expect("the window opens headless")
            .into();
        let root = slot.borrow().clone().expect("the root");
        let mut live = Live {
            cx,
            window,
            root,
            scene,
            on_action,
        };
        live.settle();
        live
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.cx.advance_clock(Duration::from_millis(50));
            self.cx.run_until_parked();
            self.cx
                .update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
    }

    fn apply(&mut self, action: Action) {
        let on_action = self.on_action.clone();
        self.cx
            .update_window(self.window, |_, window, cx| {
                on_action.emit(action, window, cx)
            })
            .unwrap();
        self.settle();
    }

    /// Presses these keys one after the other.
    fn keys(&mut self, keys: &'static str) {
        for key in keys.split(' ') {
            let key = gpui_kit::Keystroke::parse(key).unwrap();
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.dispatch_keystroke(key, cx)
                })
                .unwrap();
            self.settle();
        }
    }
}

/// A model's name typed in the Continue panel becomes the provider's model, and a pick of
/// the list empties the field without the emptied field undoing that pick.
fn a_typed_model_name_reaches_the_model_and_a_pick_empties_the_field() {
    let mut live = Live::open(scenes::continue_picking());
    let field = |live: &mut Live, tool: &str| {
        let root = live.root.clone();
        live.cx
            .update_window(live.window, |_, _, cx| {
                root.read(cx).launch_model_input(tool).expect("the field")
            })
            .unwrap()
    };
    let agy = field(&mut live, "antigravity");
    live.cx
        .update_window(live.window, |_, window, cx| {
            agy.update(cx, |s, cx| s.insert("Orchestrator (Neon)", window, cx));
        })
        .unwrap();
    live.settle();
    let choice = |live: &Live, tool| live.scene.borrow().model.launch_choice(tool);
    assert_eq!(
        choice(&live, rules::session::Agent::Antigravity)
            .model
            .as_deref(),
        Some("Orchestrator (Neon)")
    );

    // "Default" is picked: the field empties, and the provider's own model stays picked.
    live.apply(Action::SetLaunchModel {
        tool: "antigravity".into(),
        model: None,
    });
    live.settle();
    let text = live
        .cx
        .update_window(live.window, |_, _, cx| agy.read(cx).value().to_string())
        .unwrap();
    assert_eq!(text, "");
    assert!(choice(&live, rules::session::Agent::Antigravity).is_default());

    // Typed again, then a pick of Claude Code's list while its field holds a name: the pick
    // is the model, whatever the emptied field reports.
    live.apply(Action::PickTool("claude-code".into()));
    live.settle();
    let claude = field(&mut live, "claude-code");
    live.cx
        .update_window(live.window, |_, window, cx| {
            claude.update(cx, |s, cx| s.insert("claude-opus-4-7", window, cx));
        })
        .unwrap();
    live.settle();
    assert_eq!(
        choice(&live, rules::session::Agent::ClaudeCode)
            .model
            .as_deref(),
        Some("claude-opus-4-7")
    );
    live.apply(Action::SetLaunchModel {
        tool: "claude-code".into(),
        model: Some("sonnet".into()),
    });
    live.settle();
    let text = live
        .cx
        .update_window(live.window, |_, _, cx| claude.read(cx).value().to_string())
        .unwrap();
    assert_eq!(text, "");
    assert_eq!(
        choice(&live, rules::session::Agent::ClaudeCode)
            .model
            .as_deref(),
        Some("sonnet")
    );
}

fn now_files_need_you() {
    check(
        "now-files-need-you",
        scenes::now_files_need_you(),
        &["Project files need you: The folder of project shop isn't where it was."],
    );
}

fn tools_signed_out() {
    check_without(
        "tools-signed-out",
        scenes::tools_signed_out(),
        &["Account: Not signed in"],
        &["Code WDJB-MJHT"],
    );
}

fn tools_sign_in_waiting() {
    check(
        "tools-sign-in-waiting",
        scenes::tools_sign_in_waiting(),
        &[
            "Account: Waiting for you to approve this computer",
            "Code WDJB-MJHT",
        ],
    );
}

fn tools_signed_in() {
    check_without(
        "tools-signed-in",
        scenes::tools_signed_in(),
        &["Account: Signed in as Ana"],
        &["Account: Not signed in"],
    );
}

const TESTS: &[(&str, fn())] = &[
    ("people_loading", people_loading),
    ("people_list", people_list),
    ("people_invite", people_invite),
    ("people_empty", people_empty),
    ("people_member", people_member),
    ("people_personal", people_personal),
    ("people_old_server", people_old_server),
    ("people_failed", people_failed),
    ("people_link_made", people_link_made),
    ("people_rate_limited", people_rate_limited),
    ("people_revoke_conflict", people_revoke_conflict),
    ("people_accepted_conflict", people_accepted_conflict),
    ("team_menu_choose", team_menu_choose),
    ("team_menu_no_invite", team_menu_no_invite),
    ("team_menu_invite", team_menu_invite),
    ("welcome", welcome),
    ("tools_found", tools_found),
    ("tools_connected", tools_connected),
    ("tools_signed_out", tools_signed_out),
    ("tools_sign_in_waiting", tools_sign_in_waiting),
    ("tools_signed_in", tools_signed_in),
    ("tools_up_to_date", tools_up_to_date),
    ("tools_update_ready", tools_update_ready),
    ("tools_updating", tools_updating),
    ("tools_update_failed", tools_update_failed),
    ("tools_dev_build", tools_dev_build),
    ("tools_all_found", tools_all_found),
    ("review_codex", review_codex),
    ("review", review),
    ("review_denied", review_denied),
    ("review_changed", review_changed),
    ("first_steps", first_steps),
    ("now", now),
    ("now_team", now_team),
    ("sidebar_sections", sidebar_sections),
    ("now_their_turn", now_their_turn),
    ("now_person", now_person),
    ("now_pill", now_pill),
    ("now_cards", now_cards),
    ("now_wide", now_wide),
    ("now_wide_mine", now_wide_mine),
    ("now_inspector_toggle", now_inspector_toggle),
    ("now_ask_review", now_ask_review),
    ("now_ask_review_refused", now_ask_review_refused),
    ("now_aside", now_aside),
    ("now_aside_shown", now_aside_shown),
    ("now_sharing", now_sharing),
    ("now_two_versions_plain", now_two_versions_plain),
    ("now_keeping", now_keeping),
    ("now_keys", now_keys),
    ("now_keys_down", now_keys_down),
    ("now_changed", now_changed),
    ("now_changed_plain", now_changed_plain),
    ("now_link_ask", now_link_ask),
    ("now_link_ask_small", now_link_ask_small),
    ("now_link_which", now_link_which),
    ("now_linked", now_linked),
    ("link_picker", link_picker),
    ("link_picker_presses", link_picker_presses),
    ("link_picker_search", link_picker_search),
    ("link_picker_long", link_picker_long),
    ("link_picker_keys", link_picker_keys),
    (
        "link_picker_keeps_the_choice_in_view",
        link_picker_keeps_the_choice_in_view,
    ),
    (
        "link_picker_keeps_the_choice_in_lower_lists",
        link_picker_keeps_the_choice_in_lower_lists,
    ),
    ("link_picker_plan", link_picker_plan),
    ("work_past_links", work_past_links),
    ("work_teammate_linked", work_teammate_linked),
    ("settings_link_questions", settings_link_questions),
    ("settings_not_saved", settings_not_saved),
    ("work_there_and_back", work_there_and_back),
    ("work_link_ask", work_link_ask),
    ("work_linked", work_linked),
    ("work_came_from", work_came_from),
    ("history_linked", history_linked),
    ("now_limit_today", now_limit_today),
    ("now_limit_tomorrow", now_limit_tomorrow),
    ("now_limit_reset", now_limit_reset),
    ("now_offline", now_offline),
    ("now_empty", now_empty),
    ("history_empty", history_empty),
    ("now_filter_empty", now_filter_empty),
    ("work_stopped", work_stopped),
    ("work_stop_hero", work_stop_hero),
    ("work_launching", work_launching),
    ("work_fence_refused", work_fence_refused),
    (
        "continue_original_conversation",
        continue_original_conversation,
    ),
    ("continue_picking", continue_picking),
    ("continue_with_model", continue_with_model),
    ("continue_with_named_model", continue_with_named_model),
    ("project_plans", project_plans),
    ("files_plan_start", files_plan_start),
    ("continue_waiting", continue_waiting),
    ("continued", continued),
    ("cancelled_picker", cancelled_picker),
    ("history", history),
    ("plans", plans),
    ("plans_by_provider", plans_by_provider),
    ("plans_order", plans_order::plans_order),
    ("plans_order_states", plans_order::plans_order_states),
    ("plans_order_circle", plans_order::plans_order_circle),
    ("plans_order_done", plans_order::plans_order_done),
    ("plans_order_keys", plans_order::plans_order_keys),
    ("plans_order_tab", plans_order::plans_order_tab),
    ("plans_order_menu", plans_order::plans_order_menu),
    (
        "plans_order_menu_pressed",
        plans_order::plans_order_menu_pressed,
    ),
    ("plans_order_menu_long", plans_order::plans_order_menu_long),
    ("plans_order_did_it", plans_order::plans_order_did_it),
    (
        "plans_order_double_click",
        plans_order::plans_order_double_click,
    ),
    (
        "plans_order_full_screen",
        plans_order::plans_order_full_screen,
    ),
    ("plans_order_can_start", plans_order::plans_order_can_start),
    ("plans_order_long", plans_order::plans_order_long),
    ("plans_order_told", plans_order::plans_order_told),
    ("undo_line_return", plans_order::undo_line_return),
    ("plans_order_not_saved", plans_order::plans_order_not_saved),
    ("plans_order_narrow", plans_order::plans_order_narrow),
    ("plans_order_picker", plans_order::plans_order_picker),
    (
        "plans_order_wait_by_keys",
        plans_order::plans_order_wait_by_keys,
    ),
    (
        "plans_order_wait_pressed",
        plans_order::plans_order_wait_pressed,
    ),
    ("plans_order_person", plans_order::plans_order_person),
    (
        "plans_order_picker_long",
        plans_order::plans_order_picker_long,
    ),
    (
        "plans_order_picker_narrow",
        plans_order::plans_order_picker_narrow,
    ),
    ("plans_order_refused", plans_order::plans_order_refused),
    (
        "plans_order_do_this_first",
        plans_order::plans_order_do_this_first,
    ),
    ("project_plans_order", plans_order::project_plans_order),
    ("plans_order_opened", plans_order::plans_order_opened),
    ("plans_order_shared", plans_order::plans_order_shared),
    (
        "plans_order_opened_narrow",
        plans_order::plans_order_opened_narrow,
    ),
    (
        "plans_order_person_of_the_team",
        plans_order::plans_order_person_of_the_team,
    ),
    ("plans_order_boxes", plans_order::plans_order_boxes),
    (
        "plans_order_box_buttons",
        plans_order::plans_order_box_buttons,
    ),
    ("now_loop_warning", now_loop_warning),
    ("list_search_keys", list_search_keys),
    ("history_no_match", history_no_match),
    ("files_empty", files_empty),
    ("files_project_empty", files_project_empty),
    ("files_up_to_date", files_up_to_date),
    ("files_waiting", files_waiting),
    ("files_only_here", files_only_here),
    ("files_conflict", files_conflict),
    ("files_held_back", files_held_back),
    ("files_refused", files_refused),
    ("files_folder_missing", files_folder_missing),
    ("files_many_missing", files_many_missing),
    ("files_open_many_needs", files_open_many_needs),
    ("files_offline", files_offline),
    ("files_share_offer", files_share_offer),
    ("files_sharing", files_sharing),
    ("files_share_refused", files_share_refused),
    ("files_deleted", files_deleted),
    ("files_selected", files_selected),
    ("files_history", files_history),
    ("files_big", files_big),
    ("files_big_projects", files_big_projects),
    ("files_big_picture", files_big_picture),
    ("files_big_video", files_big_video),
    ("files_big_preview_gone", files_big_preview_gone),
    ("files_big_free_refused", files_big_free_refused),
    ("files_big_old_core", files_big_old_core),
    ("settings_fetch", settings_fetch),
    ("settings_controls", settings_controls),
    ("settings_advanced", settings_advanced),
    ("files_versions", files_versions),
    ("files_fullscreen", files_fullscreen),
    (
        "files_double_click_opens_fullscreen",
        files_double_click_opens_fullscreen,
    ),
    (
        "files_double_click_on_two_rows",
        files_double_click_on_two_rows,
    ),
    ("work_with_plan", work_with_plan),
    ("handover_with_plan", handover_with_plan),
    ("work_project_files", work_project_files),
    ("add_repo_modal", add_repo_modal),
    ("new_project_folder", new_project_folder),
    ("new_project_folder_draft", new_project_folder_draft),
    (
        "settings_cannot_link_repositories",
        settings_cannot_link_repositories,
    ),
    ("welcome_try_it", welcome_try_it),
    ("team_popover", team_popover),
    ("files_repos_tab", files_repos_tab),
    ("narrow_tabs", narrow_tabs),
    ("project_and_settings_tabs", project_and_settings_tabs),
    ("plans_empty", plans_empty),
    ("plan_model_names", plan_model_names),
    ("new_plan_modal", new_plan_modal),
    ("projects_multi", projects_multi),
    ("new_project_modal", new_project_modal),
    ("new_project_modal_move", new_project_modal_move),
    (
        "project_card_opens_on_whole_card_click",
        project_card_opens_on_whole_card_click,
    ),
    ("settings_repositories", settings_repositories),
    ("settings_share_refused", settings_share_refused),
    ("settings_notifications_off", settings_notifications_off),
    (
        "create_team_input_does_not_reenter_root",
        create_team_input_does_not_reenter_root,
    ),
    (
        "a_typed_model_name_reaches_the_model_and_a_pick_empties_the_field",
        a_typed_model_name_reaches_the_model_and_a_pick_empties_the_field,
    ),
    ("now_files_need_you", now_files_need_you),
    ("move_team_has_it", move_team_has_it),
    ("move_list", move_list),
    ("move_sent", move_sent),
    ("move_moving", move_moving),
    ("move_first_run", move_first_run),
    ("move_settings_choice", move_settings_choice),
    ("move_trial", move_trial),
    ("move_cloud_ended", move_cloud_ended),
];

/// Sessions asks once where to work on a repository Acme has already.
fn move_team_has_it() {
    let scene = scenes::move_team_has_it();
    let desktop_model::props::ScreenProps::Now(now) = scene.props().1 else {
        panic!("Sessions is shown")
    };
    let card = now
        .groups
        .iter()
        .flat_map(|g| &g.cards)
        .find(|c| c.id.starts_with("repo-team_has_it-"))
        .expect("the card of lignun");
    assert_eq!(card.icon.as_deref(), Some("repo"));
    let labels: Vec<&str> = card.answers.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            rules::attention::work_in_team_label("Acme").as_str(),
            rules::ClosedList::label(rules::attention::TeamCopyAnswer::Machine)
        ]
    );
    check("move-team-has-it", scene, &[]);
}

fn move_list_props(scene: &Scene) -> desktop_model::moves::MoveListProps {
    scene.props().0.move_list.expect("the one list is open")
}

/// Projects, "Move to a team": every repository that can move, ticked.
fn move_list() {
    let scene = scenes::move_list();
    let p = move_list_props(&scene);
    let names: Vec<&str> = p.repos.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["rondun", "lignun", "lignun-notes", "notes"]);
    assert!(p.repos.iter().all(|r| r.ticked));
    assert!(p.can_send);
    check("move-list", scene, &["Move to Acme"]);
}

/// The move sent: one refused, with Acme's copy offered.
fn move_sent() {
    let scene = scenes::move_sent();
    let p = move_list_props(&scene);
    let refused = p
        .repos
        .iter()
        .find(|r| r.id == scenes::LIGNUN_REPO)
        .expect("lignun");
    assert!(refused.refused.is_some());
    assert!(refused.switch.is_some(), "the team's copy is offered");
    check("move-sent", scene, &[]);
}

/// Settings, Repositories: "Moving to Acme" on notes.
fn move_moving() {
    let scene = scenes::move_moving();
    let line = rules::moves::moving_line("Acme");
    assert!(
        settings(&scene)
            .repos
            .iter()
            .any(|r| r.moving.as_deref() == Some(line.as_str()))
    );
    check("move-moving", scene, &[&line]);
}

/// The first run, signed in: the trial line and where new repositories go.
fn move_first_run() {
    let scene = scenes::move_first_run();
    check_without(
        "move-first-run",
        scene,
        &["New repositories"],
        &["Add repo", "Browse…"],
    );
}

/// Settings, General: where new repositories go.
fn move_settings_choice() {
    let scene = scenes::move_settings_choice();
    assert!(settings(&scene).new_repositories.is_some());
    check("move-settings-choice", scene, &["New repositories"]);
}

/// Settings, Account: the days left in the trial.
fn move_trial() {
    let scene = scenes::move_trial();
    let line = settings(&scene).account.trial.expect("a trial line");
    check("move-trial", scene, &[&line]);
}

/// Settings, Repositories: Acme's cloud ended.
fn move_cloud_ended() {
    let scene = scenes::move_cloud_ended();
    assert!(
        settings(&scene)
            .available_teams
            .iter()
            .all(|(_, name)| name != "Acme"),
        "no Share with Acme"
    );
    let line = rules::people::may_use_cloud(rules::people::CloudAccess::Ended, Some("Acme"))
        .unwrap_err()
        .message;
    check("move-cloud-ended", scene, &[&line]);
}

fn people(scene: &scenes::Scene) -> desktop_model::people::PeopleProps {
    match scene.model.screen_props(scene.now) {
        desktop_model::props::ScreenProps::People(p) => p,
        other => panic!("not People: {other:?}"),
    }
}

/// People, before the team server answered: grey rows.
fn people_loading() {
    let scene = scenes::people_loading();
    let p = people(&scene);
    assert!(p.loading);
    check_without(
        "people-loading",
        scene,
        &["People"],
        &["Manage on the web ↗", "Invite people"],
    );
}

/// People of a team Ana owns: every button on, Send again held for its 10 minutes.
fn people_list() {
    let scene = scenes::people_list();
    let p = people(&scene);
    assert!(p.by_email.is_some() && p.link.enabled);
    assert_eq!(p.members.len(), 4);
    assert_eq!(p.invitations.len(), 5);
    let wait = p.invitations[2].resend.clone().unwrap();
    assert!(!wait.enabled);
    check(
        "people-list",
        scene,
        &[
            "People",
            "ana@example.com",
            "Invite people",
            "It was sent a moment ago. You can send it again in 8 minutes.",
            "Opened 10 min ago",
            // Each open invitation says when it runs out, on the local clock (UTC in this
            // scene): the link was made a day ago.
            "Runs out tomorrow at 12:00",
            "Runs out on Tue 15 Dec at 11:30",
        ],
    );
}

fn people_invite() {
    let mut scene = scenes::people_empty();
    scene.send(desktop_model::app::Msg::ToggleInviteForm);
    check(
        "people-invite",
        scene,
        &["Invite by email", "Create an invitation link", "Close"],
    );
}

/// No invitation.
fn people_empty() {
    let scene = scenes::people_empty();
    assert!(people(&scene).invitations.is_empty());
    check_without(
        "people-empty",
        scene,
        &["Invite people", "People"],
        &[
            "Manage on the web ↗",
            "Invite by email",
            "Create an invitation link",
        ],
    );
}

/// A member: every write is off, each with the server's reason.
fn people_member() {
    let scene = scenes::people_member();
    let p = people(&scene);
    assert!(!p.link.enabled);
    check(
        "people-member",
        scene,
        &[
            "Only an admin invites people.",
            "Only an admin revokes invitations.",
        ],
    );
}

/// Ana's own workspace: nobody else can be in it.
fn people_personal() {
    let scene = scenes::people_personal();
    let reason = people(&scene).link.reason.unwrap();
    check("people-personal", scene, &[&reason]);
}

/// An older server: no invite by email, only a link.
fn people_old_server() {
    let mut scene = scenes::people_old_server();
    scene.send(desktop_model::app::Msg::ToggleInviteForm);
    assert!(people(&scene).by_email.is_none());
    check_without(
        "people-old-server",
        scene,
        &["Create an invitation link"],
        &["Invite by email"],
    );
}

/// The read failed.
fn people_failed() {
    let scene = scenes::people_failed();
    check(
        "people-failed",
        scene,
        &["The team server didn't answer: connection refused"],
    );
}

/// A link just made, shown once with Copy.
fn people_link_made() {
    let scene = scenes::people_link_made();
    let p = people(&scene);
    let url = p.new_link.clone().expect("the link");
    assert!(url.ends_with("#pXk2vQ9mWc4tLr7sYb1nHd8fGj3aZe6u"), "{url}");
    assert!(!p.busy);
    let said = p.said.unwrap().1;
    check("people-link-made", scene, &[&said, "Copy link"]);
}

/// Invite by email refused for the day.
fn people_rate_limited() {
    let scene = scenes::people_rate_limited();
    let p = people(&scene);
    let form = p.by_email.clone().unwrap();
    assert_eq!(form.email, "hana@example.com");
    assert!(!form.send.enabled);
    let said = p.said.unwrap().1;
    check("people-rate-limited", scene, &[&said]);
}

/// Revoke refused: the list read again shows it gone.
fn people_revoke_conflict() {
    let scene = scenes::people_revoke_conflict();
    let p = people(&scene);
    assert_eq!(p.invitations.len(), 4);
    assert!(p.invitations.iter().all(|r| r.who != "erin@example.com"));
    let said = p.said.unwrap().1;
    check("people-revoke-conflict", scene, &[&said]);
}

/// Revoke refused because Erin accepted: her row leaves the list, and the server's sentence is
/// said once, above it.
fn people_accepted_conflict() {
    let scene = scenes::people_accepted_conflict();
    let p = people(&scene);
    assert!(!p.busy);
    let said = p.said.clone().unwrap().1;
    assert_eq!(said, "Erin accepted this invitation already.");
    assert_eq!(p.invitations.len(), 4);
    assert!(p.invitations.iter().all(|r| r.who != "erin@example.com"));
    assert_eq!(format!("{p:?}").matches(said.as_str()).count(), 1, "{p:?}");
    check_without(
        "people-accepted-conflict",
        scene,
        &[&said],
        &["Opened 10 min ago"],
    );
}

/// The team menu, Ana owning one team that takes invitations: "Invite people…" opens it.
fn team_menu_invite() {
    let scene = scenes::team_menu_invite();
    let invite = scene.model.shell_props().invite.unwrap();
    assert!(invite.team.is_some());
    check("team-menu-invite", scene, &["Invite people…"]);
}

/// "Invite people…" in All workspaces with two teams: which one?
fn team_menu_choose() {
    let scene = scenes::team_menu_choose();
    let invite = scene.model.shell_props().invite.unwrap();
    assert!(invite.asking && invite.team.is_none());
    check_without(
        "team-menu-choose",
        scene,
        &["Invite people to which team?", "Lab"],
        &["Invite people…"],
    );
}

/// "Invite people…" where Ana invites nowhere: off, with the server's reason.
fn team_menu_no_invite() {
    let scene = scenes::team_menu_no_invite();
    let why = scene.model.shell_props().invite.unwrap().reason.unwrap();
    check("team-menu-no-invite", scene, &["Invite people…", &why]);
}

/// Why the screens can't be drawn here, if they can't: GPUI found no renderer. On Linux it
/// draws with wgpu, which takes a software Vulkan driver (Mesa's lavapipe, the
/// `mesa-vulkan-drivers` package) where there is no GPU; a runner without one has no renderer.
fn no_renderer() -> Option<String> {
    match gpui_kit::platform::current_headless_renderer() {
        Ok(Some(_)) => None,
        Ok(None) => Some("GPUI has no off-screen renderer on this system".into()),
        Err(e) => Some(format!(
            "GPUI found no GPU or software renderer ({e}); on Linux install a software Vulkan driver such as mesa-vulkan-drivers"
        )),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        // Without a renderer every test is listed as ignored, so nextest reports them skipped
        // instead of failing; run with `--ignored` to see the reason.
        let skipped = no_renderer().is_some();
        if args.iter().any(|a| a == "--ignored") == skipped {
            for (name, _) in TESTS {
                println!("{name}: test");
            }
        }
        return;
    }
    if let Some(why) = no_renderer() {
        eprintln!("screens: skipped: {why}");
        if args.iter().any(|a| a == "--ignored") {
            panic!("screens: can't draw here: {why}");
        }
        println!(
            "\ntest result: ok. 0 passed; 0 failed; {} ignored",
            TESTS.len()
        );
        return;
    }
    let exact = args.iter().any(|a| a == "--exact");
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    let chosen: Vec<&(&str, fn())> = TESTS
        .iter()
        .filter(|(name, _)| {
            filters.is_empty()
                || filters.iter().any(|f| {
                    if exact {
                        f.as_str() == *name
                    } else {
                        name.contains(f.as_str())
                    }
                })
        })
        .collect();
    for (name, test) in &chosen {
        print!("test {name} ... ");
        test();
        println!("ok");
    }
    println!(
        "\ntest result: ok. {} passed; 0 failed; 0 ignored; 0 measured; {} filtered out",
        chosen.len(),
        TESTS.len() - chosen.len()
    );
}
