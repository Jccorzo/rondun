//! Draws every screen of the desktop app to PNG files, in light and in dark, off screen with
//! GPUI's real renderer (Metal on macOS: a GPU, no display). The screens are reached as the app
//! reaches them: testkit's fake core answers the model. Run it from the repository:
//!
//! ```sh
//! cargo run -p desktop-views --features test-support,hot-ui --example screens -- docs/screens
//! ```
//!
//! With no argument the pictures go to `target/screens`. A second argument draws only the
//! scenes whose name starts with it: `-- docs/screens plans`.

#[path = "../tests/scenes/mod.rs"]
mod scenes;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use desktop_views::{Action, Root, UiCallback, brand};
use gpui_kit::component::ThemeMode;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, HeadlessAppContext, px, size};

fn main() {
    let out = std::env::args().nth(1).map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/screens"),
        PathBuf::from,
    );
    std::fs::create_dir_all(&out).expect("create the output folder");
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        brand::init(cx);
    });
    let only = std::env::args().nth(2);
    for (name, scene) in scenes::all() {
        if only.as_deref().is_some_and(|o| !name.starts_with(o)) {
            continue;
        }
        let (shell, screen) = scene.props();
        let window: AnyWindowHandle = cx
            .open_window(
                size(px(brand::WINDOW_W), px(brand::WINDOW_H)),
                move |window, cx| {
                    let view = cx.new(|_| Root::new(shell, screen, UiCallback::<Action>::noop()));
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                },
            )
            .expect("the window opens headless")
            .into();
        for (mode, suffix) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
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
            let file = out.join(format!("{name}-{suffix}.png"));
            image.save(&file).expect("write the picture");
            println!("{}", file.display());
        }
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
    }
}
