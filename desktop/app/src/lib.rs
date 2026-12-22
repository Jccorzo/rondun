//! The rondun desktop app: the link, the model, the views and the native pieces wired
//! together. `main.rs` only calls [`run`].
//!
//! One loop owns everything: link events, menu picks, view actions and a one-second tick each
//! become a model message; the model's answer is requests for the socket, things to do
//! (a terminal, a notification, the clipboard), and new props for the window and the menu. The
//! app keeps nothing on disk: closing it loses nothing, because the core has it all.

pub mod account;
mod launch_models;
pub mod updater;
pub mod wire;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use desktop_link::{Link, LinkEvent};
use desktop_model::app::{Section, ThemeChoice};
use desktop_model::clock::Offset;
use desktop_model::menu::{MenuAction, menu_rich, with_update};
use desktop_model::notifications;
use desktop_model::{AppModel, Msg, Out};
use desktop_native::StatusItem;
use desktop_views::{Action, Root, UiCallback, brand};
use gpui_kit::component::ThemeMode;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, ClipboardItem, Entity, Global, QuitMode,
    SystemNotification, SystemNotificationAction, WindowBounds, WindowOptions, px, size,
};
use rules::Millis;

/// The environment variable that points the app at another core (tests, the demo core): a
/// socket's path, or a pipe's name on Windows. When it is set the app starts no core.
pub const SOCKET_ENV: &str = "RONDUN_CORE_SOCKET";

/// Where the app finds the core: [`SOCKET_ENV`], else `platform`'s address for this user
/// (`~/.rondun/run/core.sock`, or `\\.\pipe\rondun-<SID>` on Windows), which follows
/// `RONDUN_HOME`.
pub fn core_address(folders: Option<&platform::Folders>) -> Option<platform::CoreAddress> {
    if let Some(p) = std::env::var_os(SOCKET_ENV).filter(|p| !p.is_empty()) {
        let text = p.to_string_lossy();
        return Some(if text.starts_with(r"\\.\pipe\") {
            platform::CoreAddress::Pipe(text.into_owned())
        } else {
            platform::CoreAddress::Socket(PathBuf::from(p))
        });
    }
    folders.map(|f| f.core_address().clone())
}

/// The clock, in the core's unit.
pub fn now() -> Millis {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    Millis(i64::try_from(ms).unwrap_or(i64::MAX))
}

/// The local time's offset from UTC at `at`, read from the system each time, so summer time and
/// a change of time zone show without a restart. UTC when the system can't say.
pub fn offset_at(at: Millis) -> Offset {
    Offset(platform::utc_offset_minutes(at.0).unwrap_or(0))
}

/// Whether the system started the app at login: then it stays in the menu bar or tray.
pub fn started_at_login() -> bool {
    std::env::args().any(|a| a == platform::login::AT_LOGIN_ARG)
}

/// Reads start at login from the system's entry, for the model.
fn read_start_at_login(write_error: Option<String>) -> Msg {
    let on = platform::login::LoginItem::from_env()
        .and_then(|item| item.state())
        .map(|s| s != platform::login::LoginState::Off)
        .map_err(|e| e.to_string());
    Msg::StartAtLoginRead { on, write_error }
}

/// Turns start at login on or off for this program, then reads the entry again.
fn set_start_at_login(on: bool) -> Msg {
    let written = platform::login::LoginItem::from_env().and_then(|item| {
        if on {
            item.turn_on(&std::env::current_exe()?)
        } else {
            item.turn_off()
        }
    });
    read_start_at_login(written.err().map(|e| e.to_string()))
}

/// Starts `rondun core` from its fixed path, detached. A core that already runs holds the
/// lock, and the new one ends at once, so this is safe to repeat. Nothing to do when the command
/// isn't installed or another core was named with [`SOCKET_ENV`].
fn start_core(folders: Option<&platform::Folders>) {
    if std::env::var_os(SOCKET_ENV).is_some_and(|p| !p.is_empty()) {
        return;
    }
    let Some(f) = folders else { return };
    let command = f.command();
    // An update a crash stopped half way is finished first.
    let _ = platform::finish_update(&command);
    if command.exists() {
        let _ = platform::spawn_detached(std::process::Command::new(&command).arg("core"));
    }
}

/// Stops the core (it may run an older command) and starts it again from the installed one.
/// In the background: stopping waits for the core to let its lock go.
fn restart_core(folders: Option<platform::Folders>) {
    if std::env::var_os(SOCKET_ENV).is_some_and(|p| !p.is_empty()) {
        return;
    }
    let Some(f) = folders else { return };
    std::thread::spawn(move || {
        if platform::stop_core(&f, Duration::from_secs(10)).is_ok() {
            start_core(Some(&f));
        }
    });
}

/// Starts work for the update in the background; its answers come back as messages.
fn update_work(
    folders: Option<platform::Folders>,
    tx: Sender<Msg>,
    work: impl FnOnce(&platform::Folders, &Sender<Msg>) + Send + 'static,
) {
    let Some(f) = folders else { return };
    std::thread::spawn(move || work(&f, &tx));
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
    folders: Option<platform::Folders>,
    /// Runs the command for the Account part; its answers come back on `account_msgs`.
    accounts: account::Accounts,
    account_msgs: Receiver<Msg>,
    /// The update's answers, from its background threads.
    updates: Receiver<Msg>,
    update_tx: Sender<Msg>,
}

impl Global for Desk {}

/// Starts the app.
pub fn run() {
    let folders = platform::Folders::from_env().ok();
    // A newer app a crash left placed is put in place and opened instead of this one.
    if updater::finish_at_start(folders.as_ref()) {
        return;
    }
    let address = core_address(folders.as_ref());
    start_core(folders.as_ref());
    let at_login = started_at_login();
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    // Starting the app again (or a click on its Dock icon) shows the window.
    app.on_reopen(show_window);
    app.run(move |cx| {
        gpui_kit::init(cx);
        desktop_views::init(cx);
        // Closing the window keeps the app in the menu bar or tray.
        cx.set_quit_mode(QuitMode::Explicit);

        let (tx, events) = channel();
        let link = start_link(address, move |e| {
            let _ = tx.send(e);
        });
        let (pick_tx, picks) = channel();
        let status = StatusItem::new(move |i| {
            let _ = pick_tx.send(i);
        })
        .ok();
        let mut model = AppModel::new(offset_at(now()));
        model.inspector_collapsed = folders.as_ref().is_some_and(|f| {
            std::fs::read(f.data().join("sessions-inspector")).is_ok_and(|v| v == b"collapsed")
        });
        model.update(Msg::ReduceMotion(desktop_native::reduce_motion()));
        let tray = if status.is_some() {
            desktop_native::tray()
        } else {
            desktop_native::Tray::NoHost
        };
        model.update(Msg::TrayChanged(tray));
        model.update(read_start_at_login(None));
        let (account_tx, account_msgs) = channel();
        let accounts = account::Accounts::new(folders.as_ref().map(|f| f.command()), account_tx);
        // The footer says whether this computer is signed in from the start.
        let mut first = Vec::new();
        model.read_account(&mut first);
        for out in first {
            if let Out::ReadAccount { generation } = out {
                accounts.read(generation);
            }
        }
        let (update_tx, updates) = channel();
        // Notification permission, asked once per run at start (macOS prompts only the first
        // time); the answer comes back with the other background answers.
        let mut asked = Vec::new();
        model.ask_notifications(&mut asked);
        if asked.contains(&Out::AskNotifications) {
            ask_notifications(update_tx.clone());
        }
        // What this copy may update, and the command's version, read in the background; the
        // first check follows.
        update_work(folders.clone(), update_tx.clone(), |f, tx| {
            let reach = updater::reach(Some(f));
            let command = updater::command_version(&f.command());
            let version = updater::shown_version(&reach, command.as_deref());
            let _ = tx.send(Msg::CommandVersion(command));
            let _ = tx.send(Msg::UpdatesReach {
                reach,
                version,
                now: now(),
            });
        });
        cx.set_global(Desk {
            model,
            link,
            events,
            picks,
            status,
            window: None,
            first_open_decided: false,
            last_tick: Millis::ZERO,
            folders,
            accounts,
            account_msgs,
            updates,
            update_tx,
        });
        // Started at login with a menu bar item or tray: no window until the person asks.
        if !(at_login && tray == desktop_native::Tray::Shown) {
            show_window(cx);
        }
        cx.on_system_notification_response(|response, cx| {
            show_window(cx);
            // Only a notification about a session opens one; the others just show the window.
            let action = response.action_id.as_deref();
            if let Some(msg) = notifications::response(&response.tag, action, now()) {
                send(cx, msg);
            }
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

fn start_link(
    address: Option<platform::CoreAddress>,
    on_event: impl Fn(LinkEvent) + Send + 'static,
) -> Link {
    let address = address.unwrap_or_else(|| {
        // No home folder: a path that fails to connect, so the window says the core is away.
        platform::CoreAddress::Socket(PathBuf::from(".rondun/run/core.sock"))
    });
    Link::start(desktop_link::Core(address), "desktop", on_event)
}

/// Asks the system for notification permission; the answer arrives as a message.
fn ask_notifications(tx: Sender<Msg>) {
    desktop_native::ask_notifications(move |answer| {
        let _ = tx.send(Msg::NotificationAccess(answer));
    });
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
        while let Ok(m) = desk.account_msgs.try_recv() {
            msgs.push(m);
        }
        while let Ok(m) = desk.updates.try_recv() {
            msgs.push(m);
        }
        if (t - desk.last_tick).0 >= 1000 {
            msgs.push(Msg::Tick { now: t });
        }
    }
    let ticked = msgs.iter().any(|m| matches!(m, Msg::Tick { .. }));
    if ticked {
        let desk = cx.global_mut::<Desk>();
        desk.last_tick = t;
        desk.model.offset = offset_at(t);
    }
    if msgs.iter().any(|m| matches!(m, Msg::Disconnected { .. })) {
        // The core went away or never was: start it (a running one keeps its lock).
        start_core(cx.global::<Desk>().folders.as_ref());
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
            Some(MenuAction::ContinueWork(id)) => {
                show_window(cx);
                msgs.push(Msg::OpenWorkHandover {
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
            Some(MenuAction::OpenFiles) => {
                show_window(cx);
                msgs.push(Msg::Show {
                    section: Section::Files,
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
            Some(MenuAction::OpenSettings) => {
                show_window(cx);
                msgs.push(Msg::Show {
                    section: Section::Settings,
                    now: t,
                });
            }
            Some(MenuAction::AddRepo) => {
                show_window(cx);
                msgs.push(Msg::OpenAddRepo { now: t });
            }
            Some(MenuAction::CheckForUpdates) => msgs.push(Msg::CheckForUpdates { now: t }),
            Some(MenuAction::Update) => msgs.push(Msg::UpdateNow),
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

fn verified_plan(root: &str, path: &str, hash: &str) -> bool {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let (Ok(root), Ok(plan)) = (std::fs::canonicalize(root), std::fs::canonicalize(path)) else {
        return false;
    };
    if !plan.starts_with(root) || !plan.is_file() {
        return false;
    }
    let Ok(file) = std::fs::File::open(plan) else {
        return false;
    };
    let mut text = String::new();
    file.take(1_048_577).read_to_string(&mut text).is_ok()
        && text.len() <= 1_048_576
        && hash.len() == 64
        && hash.is_ascii()
        && Sha256::digest(text.as_bytes())
            .iter()
            .enumerate()
            .all(|(i, b)| u8::from_str_radix(&hash[2 * i..2 * i + 2], 16) == Ok(*b))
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
        let save_inspector = matches!(msg, Msg::ToggleInspector);
        let outs = desk.model.update(msg);
        if save_inspector && let Some(f) = &desk.folders {
            let state = if desk.model.inspector_collapsed {
                "collapsed"
            } else {
                "open"
            };
            // A read-only data directory should still allow toggling for this run.
            let _ = platform::replace_file(&f.data().join("sessions-inspector"), state.as_bytes());
        }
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
            Out::ReadLaunchModels { tool, generation } => {
                let tx = cx.global::<Desk>().update_tx.clone();
                std::thread::spawn(move || {
                    let result = launch_models::read(tool);
                    let _ = tx.send(Msg::LaunchModelsRead {
                        tool,
                        generation,
                        result,
                    });
                });
            }
            Out::WebTerminal {
                project,
                root,
                path,
                folder,
                command,
                hash,
            } => {
                let opened = verified_plan(&root, &path, &hash)
                    && desktop_native::open_terminal(&folder, &command).is_ok();
                apply(cx, Msg::WebOpened(project, opened));
            }
            Out::OpenTerminal { folder, command } => {
                if let Err(e) = desktop_native::open_terminal(&folder, &command) {
                    cx.show_system_notification(SystemNotification {
                        tag: notifications::TERMINAL_TAG.into(),
                        title: "No terminal opened".into(),
                        body: format!("{e}. Copy the command from the window instead.").into(),
                        actions: Vec::new(),
                    });
                }
                cx.global_mut::<Desk>().model.update(Msg::TerminalOpened);
            }
            Out::Notify {
                title,
                body,
                tag,
                action,
            } => {
                let actions = action
                    .map(|(id, label)| {
                        vec![SystemNotificationAction {
                            id: id.into(),
                            label: label.into(),
                        }]
                    })
                    .unwrap_or_default();
                cx.show_system_notification(SystemNotification {
                    tag: tag.into(),
                    title: title.into(),
                    body: body.into(),
                    actions,
                });
            }
            Out::AskNotifications => ask_notifications(cx.global::<Desk>().update_tx.clone()),
            Out::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Out::OpenPath(path) => cx.open_with_system(std::path::Path::new(&path)),
            Out::RevealPath(path) => cx.reveal_path(std::path::Path::new(&path)),
            Out::SetStartAtLogin(on) => {
                let read = set_start_at_login(on);
                cx.global_mut::<Desk>().model.update(read);
            }
            Out::ReadAccount { generation } => cx.global::<Desk>().accounts.read(generation),
            Out::SignIn { attempt } => cx.global::<Desk>().accounts.sign_in(attempt),
            Out::StopSignIn { attempt } => cx.global::<Desk>().accounts.stop(attempt),
            Out::SignOut { generation } => cx.global::<Desk>().accounts.sign_out(generation),
            Out::OpenUrl(url) => cx.open_url(&url),
            Out::CheckForUpdates { generation } => {
                let desk = cx.global::<Desk>();
                update_work(
                    desk.folders.clone(),
                    desk.update_tx.clone(),
                    move |f, tx| {
                        let answer = updater::check(f);
                        let _ = tx.send(Msg::UpdateChecked { generation, answer });
                    },
                );
            }
            Out::RunUpdate { generation } => {
                let desk = cx.global::<Desk>();
                update_work(
                    desk.folders.clone(),
                    desk.update_tx.clone(),
                    move |f, tx| {
                        let end = updater::run_update(f, |step| {
                            let _ = tx.send(Msg::UpdateStep {
                                generation,
                                step: step.clone(),
                            });
                        });
                        let command = updater::command_version(&f.command());
                        let _ = tx.send(Msg::CommandVersion(command));
                        let _ = tx.send(Msg::UpdateEnded { generation, end });
                    },
                );
            }
            Out::Relaunch => {
                let app = cx
                    .global::<Desk>()
                    .folders
                    .as_ref()
                    .and_then(|f| f.installed_app().map(std::path::Path::to_owned));
                match app.map(|a| updater::relaunch(&a)) {
                    Some(Ok(())) => cx.quit(),
                    Some(Err(e)) => {
                        cx.global_mut::<Desk>()
                            .model
                            .update(Msg::RelaunchFailed(e.to_string()));
                    }
                    None => {
                        cx.global_mut::<Desk>()
                            .model
                            .update(Msg::RelaunchFailed("no home folder".into()));
                    }
                }
            }
            Out::RestartCore => restart_core(cx.global::<Desk>().folders.clone()),
            Out::PickFolder | Out::PickFile => {
                // A synchronous panel runs a nested macOS event loop while GPUI still
                // holds the app update. Deliver the selection in a separate update.
                let folder = matches!(out, Out::PickFolder);
                let project = cx.global::<Desk>().model.files.open.clone();
                let picker = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                    directories: folder,
                    files: !folder,
                    multiple: false,
                    prompt: Some(if folder { "Choose" } else { "Add" }.into()),
                });
                cx.spawn(async move |cx| {
                    let picked = picker
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                        .and_then(|mut paths| paths.pop())
                        .and_then(|path| path.into_os_string().into_string().ok());
                    cx.update(|cx| {
                        if folder {
                            send(cx, Msg::FolderPicked(picked));
                        } else if cx.global::<Desk>().model.files.open == project {
                            send(cx, Msg::ProjectFilePicked(picked));
                        }
                    });
                })
                .detach();
            }
            Out::SetTheme(choice) => {
                if let Some((handle, _)) = cx.global::<Desk>().window.clone() {
                    let _ = handle.update(cx, |_, window, cx| match choice {
                        ThemeChoice::System => brand::follow_system(window, cx),
                        ThemeChoice::Light => brand::set_mode(ThemeMode::Light, Some(window), cx),
                        ThemeChoice::Dark => brand::set_mode(ThemeMode::Dark, Some(window), cx),
                    });
                }
            }
        }
    }
}

/// New props for the window and the menu.
fn refresh(cx: &mut App) {
    let t = now();
    let (shell, screen, window, m) = {
        let desk = cx.global::<Desk>();
        let m = with_update(
            menu_rich(
                &desk.model.rows(),
                desk.model.needs_you_parts(),
                t,
                desk.model.offset,
                desk.model.files_need().is_some(),
                desk.model.active_team_name(),
                desk.model.menu_providers(),
                &desk.model.plan_badges(),
                &desk.model.session_provenances(),
            ),
            desk.model.update.props().menu_rows(),
        );
        let m = if desk.model.offers_continue() {
            m
        } else {
            desktop_model::menu::without_continue(m)
        };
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
        window_background: if brand::GLASS {
            gpui_kit::WindowBackgroundAppearance::Blurred
        } else {
            gpui_kit::WindowBackgroundAppearance::Opaque
        },
        app_id: Some(desktop_model::PRODUCT.into()),
        ..Default::default()
    };
    let task = gpui_kit::open_window(options, cx, move |window, cx| {
        brand::follow_system(window, cx);
        if brand::GLASS {
            // The kit installs its root after this closure. Clear only its fill so
            // controls can still use the opaque theme background.
            window.defer(cx, |window, cx| {
                use gpui_kit::Styled as _;
                gpui_kit::base::Root::update(window, cx, |root, _, cx| {
                    root.style().background = Some(gpui_kit::transparent_black().into());
                    cx.notify();
                });
            });
        }
        // Defer actions out of GPUI event / subscription callbacks so `refresh(cx)` never
        // re-entrantly borrows `Root` and native panels never block mid-dispatch.
        let on_action = UiCallback::new(|action, _window, cx| {
            cx.defer(move |cx| on_action(action, cx));
        });
        cx.new(|cx| {
            // The window coming forward reads the account again, so a team made on the web
            // shows. Deferred like the actions, out of GPUI's activation callback.
            cx.observe_window_activation(window, |_, window, cx| {
                if window.is_window_active() {
                    cx.defer(|cx| send(cx, Msg::WindowActivated { now: now() }));
                }
            })
            .detach();
            Root::new(shell, screen, on_action)
        })
    });
    cx.spawn(async move |cx| {
        if let Ok(opened) = task.await {
            cx.update(|cx| {
                cx.global_mut::<Desk>().window = Some(opened);
                cx.activate(true);
            });
        }
    })
    .detach();
}

#[test]
fn verifies_the_actual_plan_beneath_the_project_before_launch() {
    let temp = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&temp).unwrap();
    let file = temp.join("plan.md");
    let root = temp.to_str().unwrap();
    let path = file.to_str().unwrap();
    let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    std::fs::write(&file, "abc").unwrap();
    assert!(verified_plan(root, path, hash));
    let other = temp.join("other");
    std::fs::create_dir(&other).unwrap();
    assert!(!verified_plan(other.to_str().unwrap(), path, hash));
    std::fs::write(&file, "changed").unwrap();
    assert!(!verified_plan(root, path, hash));
    std::fs::remove_dir_all(temp).unwrap();
}
