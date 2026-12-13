//! Every screen renders off screen with GPUI's real renderer and text system, in light and in
//! dark, and is saved as a PNG under the test's target folder. Needs a GPU, no display.
//!
//! GPUI's platform must be made on the main thread, so this file has its own `main`
//! (`harness = false`). It answers the two calls nextest makes of a test binary: `--list`
//! (one line per test) and a test's name with `--exact` (run that test alone, here, on the
//! main thread).

mod scenes;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use desktop_views::brand;
use desktop_views::{Action, Root, UiCallback};
use gpui_kit::component::ThemeMode;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, AppContext as _, HeadlessAppContext, px, size};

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
    let (shell, screen) = scene.props();
    let window = cx
        .open_window(
            size(px(brand::WINDOW_W), px(brand::WINDOW_H)),
            move |window, cx| {
                let view = cx.new(|_| Root::new(shell, screen, UiCallback::<Action>::noop()));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            },
        )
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
    })
    .unwrap();
}

fn welcome() {
    check("welcome", scenes::welcome(), &[]);
}

fn tools_found() {
    check("tools-found", scenes::tools_found(), &["Tools"]);
}

fn tools_connected() {
    check("tools-connected", scenes::tools_connected(), &["Tools"]);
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
    check("now", scenes::now(), &["Now, 2 need you"]);
}

fn now_by_project() {
    check("now-by-project", scenes::now_by_project(), &[]);
}

fn now_offline() {
    check("now-offline", scenes::now_offline(), &[]);
}

fn now_empty() {
    check("now-empty", scenes::now_empty(), &[]);
}

fn work_stopped() {
    check("work-stopped", scenes::work_stopped(), &["Continue"]);
}

fn continue_picking() {
    check(
        "continue-picking",
        scenes::continue_picking(),
        &["Antigravity"],
    );
}

fn continue_waiting() {
    check("continue-waiting", scenes::continue_waiting(), &[]);
}

fn continued() {
    check("continued", scenes::continued(), &[]);
}

fn history() {
    check("history", scenes::history(), &[]);
}

const TESTS: &[(&str, fn())] = &[
    ("welcome", welcome),
    ("tools_found", tools_found),
    ("tools_connected", tools_connected),
    ("review", review),
    ("review_denied", review_denied),
    ("review_changed", review_changed),
    ("first_steps", first_steps),
    ("now", now),
    ("now_by_project", now_by_project),
    ("now_offline", now_offline),
    ("now_empty", now_empty),
    ("work_stopped", work_stopped),
    ("continue_picking", continue_picking),
    ("continue_waiting", continue_waiting),
    ("continued", continued),
    ("history", history),
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            for (name, _) in TESTS {
                println!("{name}: test");
            }
        }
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
