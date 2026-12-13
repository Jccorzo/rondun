//! The agent-sync desktop app: the link, the model, the views and the native pieces wired
//! together. `main.rs` only calls [`run`].
//!
//! One loop owns everything: link events, menu picks, view actions and a one-second tick each
//! become a model message; the model's answer is requests for the socket, things to do
//! (a terminal, a notification, the clipboard), and new props for the window and the menu. The
//! app keeps nothing on disk: closing it loses nothing, because the core has it all.

pub mod wire;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use desktop_link::{Link, LinkEvent};
use desktop_model::app::Section;
use desktop_model::clock::Offset;
use desktop_model::menu::{MenuAction, menu};
use desktop_model::{AppModel, Msg, Out};
use desktop_native::StatusItem;
use desktop_views::{Action, Root, UiCallback, brand};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, ClipboardItem, Entity, Global, QuitMode,
    SystemNotification, WindowBounds, WindowOptions, px, size,
};
use rules::Millis;

/// The environment variable that points the app at another core socket (tests, the demo core).
pub const SOCKET_ENV: &str = "AGENT_SYNC_CORE_SOCKET";

/// The core's socket: `~/.agent-sync/run/core.sock`, or [`SOCKET_ENV`].
pub fn socket_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(SOCKET_ENV).filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(
        PathBuf::from(home)
            .join(".agent-sync")
            .join("run")
            .join("core.sock"),
    )
}

/// The clock, in the core's unit.
pub fn now() -> Millis {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    Millis(i64::try_from(ms).unwrap_or(i64::MAX))
}

/// The local time's offset from UTC, for the times the app shows.
fn local_offset() -> Offset {
    #[cfg(unix)]
    {
        // `date +%z` prints "+0100"; the standard library has no time zones.
        let out = std::process::Command::new("date").arg("+%z").output();
        if let Ok(out) = out
            && let Ok(text) = String::from_utf8(out.stdout)
        {
            return parse_offset(text.trim()).unwrap_or(Offset(0));
        }
    }
    Offset(0)
}

/// "+0130" as 90 minutes, "-0500" as -300.
pub fn parse_offset(text: &str) -> Option<Offset> {
    let (sign, digits) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i32 = digits[..2].parse().ok()?;
    let minutes: i32 = digits[2..].parse().ok()?;
    Some(Offset(sign * (hours * 60 + minutes)))
}

/// Everything the loop owns.
struct Desk {
    model: AppModel,
    link: Link,
    events: Receiver<LinkEvent>,
    picks: Receiver<usize>,
    status: Option<StatusItem>,
    window: Option<(AnyWindowHandle, Entity<Root>)>,
    /// Whether the first-open screen was decided, once the first answers were in.
    first_open_decided: bool,
    last_tick: Millis,
}

impl Global for Desk {}

/// Starts the app.
pub fn run() {
    let socket = socket_path();
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    // Starting the app again (or a click on its Dock icon) shows the window.
    app.on_reopen(show_window);
    app.run(move |cx| {
        gpui_kit::init(cx);
        desktop_views::init(cx);
        // Closing the window keeps the app in the menu bar or tray.
        cx.set_quit_mode(QuitMode::Explicit);

        let (tx, events) = channel();
        let link = start_link(socket, move |e| {
            let _ = tx.send(e);
        });
        let (pick_tx, picks) = channel();
        let status = StatusItem::new(move |i| {
            let _ = pick_tx.send(i);
        })
        .ok();
        let mut model = AppModel::new(local_offset());
        model.update(Msg::ReduceMotion(desktop_native::reduce_motion()));
        let tray = if status.is_some() {
            desktop_native::tray()
        } else {
            desktop_native::Tray::NoHost
        };
        model.update(Msg::TrayChanged(tray));
        cx.set_global(Desk {
            model,
            link,
            events,
            picks,
            status,
            window: None,
            first_open_decided: false,
            last_tick: Millis::ZERO,
        });
        show_window(cx);
        cx.on_system_notification_response(|response, cx| {
            show_window(cx);
            let session = api::SessionId::new(response.tag.to_string());
            send(cx, Msg::OpenWork { session });
        });
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                cx.update(pump);
            }
        })
        .detach();
    });
}

#[cfg(unix)]
fn start_link(socket: Option<PathBuf>, on_event: impl Fn(LinkEvent) + Send + 'static) -> Link {
    let path = socket.unwrap_or_else(|| PathBuf::from(".agent-sync/run/core.sock"));
    Link::start(desktop_link::UnixSocket(path), "desktop", on_event)
}

#[cfg(windows)]
fn start_link(_socket: Option<PathBuf>, on_event: impl Fn(LinkEvent) + Send + 'static) -> Link {
    Link::start(
        desktop_link::NamedPipe(r"\\.\pipe\agent-sync-core".into()),
        "desktop",
        on_event,
    )
}

/// One turn of the loop: what arrived, then the tick.
fn pump(cx: &mut App) {
    let t = now();
    let mut msgs = Vec::new();
    let mut picked = Vec::new();
    {
        let desk = cx.global::<Desk>();
        while let Ok(e) = desk.events.try_recv() {
            msgs.push(wire::msg(e, t));
        }
        while let Ok(i) = desk.picks.try_recv() {
            picked.push(i);
        }
        if (t - desk.last_tick).0 >= 1000 {
            msgs.push(Msg::Tick { now: t });
        }
    }
    let ticked = msgs.iter().any(|m| matches!(m, Msg::Tick { .. }));
    if ticked {
        cx.global_mut::<Desk>().last_tick = t;
    }
    for i in picked {
        let action = cx
            .global::<Desk>()
            .status
            .as_ref()
            .and_then(|s| s.action(i));
        match action {
            Some(MenuAction::OpenWork(id)) => {
                show_window(cx);
                msgs.push(Msg::OpenWork {
                    session: api::SessionId::new(id),
                });
            }
            Some(MenuAction::OpenNow) => {
                show_window(cx);
                msgs.push(Msg::Show {
                    section: Section::Now,
                    now: t,
                });
            }
            Some(MenuAction::OpenHistory) => {
                show_window(cx);
                msgs.push(Msg::Show {
                    section: Section::History,
                    now: t,
                });
            }
            Some(MenuAction::OpenTools) => {
                show_window(cx);
                msgs.push(Msg::Show {
                    section: Section::Tools,
                    now: t,
                });
            }
            Some(MenuAction::Quit) => cx.quit(),
            Some(MenuAction::None) | None => {}
        }
    }
    if msgs.is_empty() {
        return;
    }
    for m in msgs {
        apply(cx, m);
    }
    refresh(cx);
}

/// Sends one message and redraws.
fn send(cx: &mut App, msg: Msg) {
    apply(cx, msg);
    refresh(cx);
}

/// Gives the model one message and does what it asks.
fn apply(cx: &mut App, msg: Msg) {
    let rest = {
        let desk = cx.global_mut::<Desk>();
        let outs = desk.model.update(msg);
        if !desk.first_open_decided
            && desk.model.pending() == 0
            && desk.model.tools.data().is_some()
        {
            desk.first_open_decided = true;
            desk.model.welcome_if_first_open();
        }
        wire::send(&desk.link, outs)
    };
    for out in rest {
        match out {
            Out::Ask(_) => {}
            Out::OpenTerminal { folder, command } => {
                if let Err(e) = desktop_native::open_terminal(&folder, &command) {
                    cx.show_system_notification(SystemNotification {
                        tag: "terminal".into(),
                        title: "No terminal opened".into(),
                        body: format!("{e}. Copy the command from the window instead.").into(),
                        actions: Vec::new(),
                    });
                }
            }
            Out::Notify { title, body, tag } => {
                cx.show_system_notification(SystemNotification {
                    tag: tag.into(),
                    title: title.into(),
                    body: body.into(),
                    actions: Vec::new(),
                });
            }
            Out::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
        }
    }
}

/// New props for the window and the menu.
fn refresh(cx: &mut App) {
    let t = now();
    let (shell, screen, window, m) = {
        let desk = cx.global::<Desk>();
        let m = menu(
            &desk.model.rows(),
            desk.model.needs_you(),
            t,
            desk.model.offset,
        );
        (
            desk.model.shell_props(),
            desk.model.screen_props(t),
            desk.window.clone(),
            m,
        )
    };
    if let Some(status) = cx.global_mut::<Desk>().status.as_mut() {
        status.set(&m);
    }
    if let Some((_, root)) = window {
        root.update(cx, |r, cx| r.set(shell, screen, cx));
    }
}

/// What a view asks for.
fn on_action(action: Action, cx: &mut App) {
    let new_id = || uuid::Uuid::new_v4().to_string();
    if let Some(msg) = action.msg(now(), new_id) {
        send(cx, msg);
    }
}

/// Shows the window, opening it again if it was closed.
fn show_window(cx: &mut App) {
    if let Some((handle, _)) = cx.global::<Desk>().window.clone()
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    cx.global_mut::<Desk>().window = None;
    let (shell, screen) = {
        let desk = cx.global::<Desk>();
        (desk.model.shell_props(), desk.model.screen_props(now()))
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(brand::WINDOW_W), px(brand::WINDOW_H)),
            cx,
        ))),
        app_id: Some(desktop_model::PRODUCT.into()),
        ..Default::default()
    };
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        brand::follow_system(window, cx);
        let on_action = UiCallback::new(|action, _window, cx| on_action(action, cx));
        cx.new(|_| Root::new(shell, screen, on_action))
    });
    cx.spawn(async move |cx| {
        if let Ok(opened) = task.await {
            let _ = cx.update(|cx| {
                cx.global_mut::<Desk>().window = Some(opened);
                cx.activate(true);
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_read_like_date_prints_them() {
        assert_eq!(parse_offset("+0130"), Some(Offset(90)));
        assert_eq!(parse_offset("-0500"), Some(Offset(-300)));
        assert_eq!(parse_offset("+0000"), Some(Offset(0)));
        assert_eq!(parse_offset("0100"), None);
        assert_eq!(parse_offset("+01"), None);
    }
}
