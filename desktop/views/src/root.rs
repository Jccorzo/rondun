//! The window's content: the shell with the screen the model chose. The app sets new props
//! after every model update; the root keeps no state of its own.

use desktop_model::props::{Action, ScreenProps, ShellProps};
use gpui_kit::{AnyElement, App, Context, IntoElement, Render, Window};

use crate::brand::{self, Palette};
use crate::hot_bridge::{UiCallback, UiSlots};
use crate::{files, first_steps, history, now, review, shell, tools, welcome, work};

/// Draws one screen's view.
pub fn render_screen(
    screen: &ScreenProps,
    pal: &Palette,
    on_action: UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let mut slots = UiSlots::new();
    match screen {
        ScreenProps::Welcome(p) => {
            welcome::render_welcome(p, pal, &mut slots, on_action, window, cx)
        }
        ScreenProps::Now(p) => now::render_now(p, pal, &mut slots, on_action, window, cx),
        ScreenProps::History(p) => {
            history::render_history(p, pal, &mut slots, on_action, window, cx)
        }
        ScreenProps::Files(p) => files::render_files(p, pal, &mut slots, on_action, window, cx),
        ScreenProps::Tools(p) => tools::render_tools(p, pal, &mut slots, on_action, window, cx),
        ScreenProps::Review(p) => review::render_review(p, pal, &mut slots, on_action, window, cx),
        ScreenProps::FirstSteps(p) => {
            first_steps::render_first_steps(p, pal, &mut slots, on_action, window, cx)
        }
        ScreenProps::Work(p) => work::render_work(p, pal, &mut slots, on_action, window, cx),
    }
}

/// Draws the shell around a screen.
pub fn render_window(
    shell: &ShellProps,
    screen: &ScreenProps,
    on_action: UiCallback<Action>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let pal = brand::palette(cx);
    let content = render_screen(screen, &pal, on_action.clone(), window, cx);
    let mut slots = UiSlots::new().with("screen", content);
    shell::render_shell(shell, &pal, &mut slots, on_action, window, cx)
}

/// The window's root view.
pub struct Root {
    shell: ShellProps,
    screen: ScreenProps,
    on_action: UiCallback<Action>,
}

impl Root {
    pub fn new(shell: ShellProps, screen: ScreenProps, on_action: UiCallback<Action>) -> Root {
        Root {
            shell,
            screen,
            on_action,
        }
    }

    /// New props from the model; redraws only when something changed.
    pub fn set(&mut self, shell: ShellProps, screen: ScreenProps, cx: &mut Context<Root>) {
        if shell != self.shell || screen != self.screen {
            self.shell = shell;
            self.screen = screen;
            cx.notify();
        }
    }

    pub fn screen(&self) -> &ScreenProps {
        &self.screen
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Root>) -> impl IntoElement {
        render_window(
            &self.shell,
            &self.screen,
            self.on_action.clone(),
            window,
            cx,
        )
    }
}
