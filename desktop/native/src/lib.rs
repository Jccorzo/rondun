//! The system pieces of the desktop app, one module per system (desktop/experience.md, 6.1 and
//! 12.1): the menu bar item or tray icon and its menu, opening a terminal with a command,
//! reduced motion, and whether a tray host exists. Start at login is `platform::login`. No GPUI.
//!
//! Every system module offers the same few items; the app calls them through this file. What
//! can be decided without the system (the menu's lines, the terminal command, the autostart
//! file) is plain code here, tested on every system.

use std::io;

use desktop_model::menu::{Menu, MenuAction};

/// The tray's state lives in the model; this crate's watcher is the only one that sets it.
pub use desktop_model::Tray;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(target_os = "windows")]
use windows as system;

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod system {
    //! A system without a tray: the window is the app.
    use super::*;

    pub struct StatusItem;

    impl StatusItem {
        pub fn new(_on_pick: Box<dyn Fn(usize) + Send>) -> io::Result<StatusItem> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no tray on this system",
            ))
        }
        pub fn set(&mut self, _menu: &Menu, _lines: &[MenuLine], _badge: &str) {}
    }

    pub fn pick_folder() -> Option<String> {
        None
    }

    pub fn pick_file() -> Option<String> {
        None
    }

    pub fn open_terminal(_folder: &str, _command: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no terminal on this system",
        ))
    }
    pub fn reduce_motion() -> bool {
        false
    }
    pub fn tray() -> Tray {
        Tray::NoHost
    }
}

/// One line of the system menu, as every system draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuLine {
    pub text: String,
    /// A second line where the system shows one (macOS: the item's tooltip).
    pub detail: String,
    /// Lines that only inform are greyed out.
    pub enabled: bool,
    /// A separator goes above this line.
    pub separated: bool,
}

/// Tag offset for quick-continue buttons in native menus (macOS popover).
/// Tags `< CONTINUE_TAG_OFFSET` trigger `menu.rows[tag].action`; tags `>= CONTINUE_TAG_OFFSET`
/// trigger `menu.rows[tag - CONTINUE_TAG_OFFSET].continue_action`.
pub const CONTINUE_TAG_OFFSET: usize = 100_000;

/// Resolves a native menu tag back to its [`MenuAction`].
pub fn action_for_tag(menu: &Menu, tag: usize) -> Option<MenuAction> {
    if let Some(idx) = tag.checked_sub(CONTINUE_TAG_OFFSET) {
        menu.rows.get(idx).and_then(|r| r.continue_action.clone())
    } else {
        menu.rows.get(tag).map(|r| r.action.clone())
    }
}

/// The lines of the menu. Line `i` does `menu.rows[i].action`.
pub fn menu_lines(menu: &Menu) -> Vec<MenuLine> {
    menu.rows
        .iter()
        .map(|r| MenuLine {
            text: r.text.clone(),
            detail: r.detail.clone(),
            enabled: r.action != MenuAction::None,
            separated: r.separated,
        })
        .collect()
}

/// The words beside the icon: the number that needs the person, or nothing.
pub fn badge_text(menu: &Menu) -> String {
    if menu.badge == 0 {
        String::new()
    } else {
        menu.badge.to_string()
    }
}

/// The menu bar item or tray icon. Choosing line `i` calls `on_pick(i)` on the main thread.
pub struct StatusItem {
    inner: system::StatusItem,
    menu: Menu,
}

impl StatusItem {
    /// Adds the item. Fails where the system has no tray (then the window is the app).
    pub fn new(on_pick: impl Fn(usize) + Send + 'static) -> io::Result<StatusItem> {
        Ok(StatusItem {
            inner: system::StatusItem::new(Box::new(on_pick))?,
            menu: Menu::default(),
        })
    }

    /// Draws the menu as the model gives it; does nothing when it didn't change.
    pub fn set(&mut self, menu: &Menu) {
        if *menu == self.menu {
            return;
        }
        self.menu = menu.clone();
        self.inner.set(menu, &menu_lines(menu), &badge_text(menu));
    }

    /// What line `i` (or a quick-continue button at `i + CONTINUE_TAG_OFFSET`) does, in the menu
    /// drawn last.
    pub fn action(&self, i: usize) -> Option<MenuAction> {
        action_for_tag(&self.menu, i)
    }
}

/// Opens the system's folder picker on the main thread; returns the chosen folder path, or
/// `None` if cancelled or unsupported.
pub fn pick_folder() -> Option<String> {
    system::pick_folder()
}

/// Shows the system's file picker; the file chosen, as a full path, or none.
pub fn pick_file() -> Option<String> {
    system::pick_file()
}

/// Opens a terminal in `folder` that runs `command`.
pub fn open_terminal(folder: &str, command: &str) -> io::Result<()> {
    system::open_terminal(folder, command)
}

/// Whether the person asked the system for less motion.
pub fn reduce_motion() -> bool {
    system::reduce_motion()
}

/// Asks the system whether the app may show notifications and calls `done` with the answer,
/// on any thread. macOS shows its prompt the first time a signed app asks and answers from the
/// saved choice after that. Linux and Windows don't ask: notifications go out, and the
/// person's system settings decide whether they show.
pub fn ask_notifications(
    done: impl FnOnce(desktop_model::notifications::NotificationAnswer) + Send + 'static,
) {
    #[cfg(target_os = "macos")]
    system::ask_notifications(done);
    #[cfg(not(target_os = "macos"))]
    done(desktop_model::notifications::NotificationAnswer::Allowed);
}

/// Whether the system shows a tray item now.
pub fn tray() -> Tray {
    system::tray()
}

/// `text` as one argument for a POSIX shell.
pub fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The line a terminal runs: go to the folder, then the command.
pub fn terminal_line(folder: &str, command: &str) -> String {
    format!("cd {} && {}", shell_quote(folder), command)
}

/// The AppleScript that opens Terminal.app with the line.
pub fn terminal_script(folder: &str, command: &str) -> String {
    let line = terminal_line(folder, command)
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!("tell application \"Terminal\"\n  activate\n  do script \"{line}\"\nend tell")
}

/// The Linux terminals to try, in order (desktop/experience.md, 6.1): `xdg-terminal-exec`,
/// then `$TERMINAL`, then the Debian alternative, GNOME's and KDE's.
pub fn linux_terminals(terminal_env: Option<&str>, line: &str) -> Vec<Vec<String>> {
    let sh = |prefix: &[&str]| {
        let mut v: Vec<String> = prefix.iter().map(|s| (*s).to_owned()).collect();
        v.extend(["sh".to_owned(), "-c".to_owned(), line.to_owned()]);
        v
    };
    let mut out = vec![sh(&["xdg-terminal-exec"])];
    if let Some(t) = terminal_env.filter(|t| !t.trim().is_empty()) {
        out.push(sh(&[t.trim(), "-e"]));
    }
    out.push(sh(&["x-terminal-emulator", "-e"]));
    out.push(sh(&["gnome-terminal", "--"]));
    out.push(sh(&["konsole", "-e"]));
    out
}

/// The Windows Terminal command, else `cmd.exe` in a new window.
pub fn windows_terminals(folder: &str, command: &str) -> Vec<Vec<String>> {
    vec![
        vec![
            "wt.exe".into(),
            "-d".into(),
            folder.into(),
            "cmd.exe".into(),
            "/k".into(),
            command.into(),
        ],
        vec![
            "cmd.exe".into(),
            "/c".into(),
            "start".into(),
            String::new(),
            "/d".into(),
            folder.into(),
            "cmd.exe".into(),
            "/k".into(),
            command.into(),
        ],
    ]
}

#[cfg(test)]
mod tests {
    use desktop_model::menu::{MenuRow, MenuSection};

    use super::*;

    fn row(text: &str, action: MenuAction, separated: bool) -> MenuRow {
        MenuRow {
            text: text.into(),
            detail: String::new(),
            tone: None,
            agent: None,
            plan_badge: None,
            provenance: None,
            continue_action: None,
            section: MenuSection::Info,
            action,
            separated,
        }
    }

    #[test]
    fn the_menu_is_drawn_as_the_model_gives_it() {
        let menu = Menu {
            rows: vec![
                row(
                    "Stopped: usage limit · Checkout",
                    MenuAction::OpenWork("a".into()),
                    false,
                ),
                row("2 wait for your next message", MenuAction::None, true),
                row("Quit", MenuAction::Quit, true),
            ],
            badge: 1,
            active_team: Some("Acme".into()),
            providers: Vec::new(),
        };
        let lines = menu_lines(&menu);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].enabled && !lines[1].enabled && lines[1].separated);
        assert_eq!(badge_text(&menu), "1");
        assert_eq!(badge_text(&Menu::default()), "");
    }

    #[test]
    fn continue_tags_decode_to_continue_action() {
        let mut r = row("Checkout", MenuAction::OpenWork("s1".into()), false);
        r.continue_action = Some(MenuAction::ContinueWork("s1".into()));
        let menu = Menu {
            rows: vec![r],
            badge: 1,
            active_team: None,
            providers: Vec::new(),
        };
        assert_eq!(
            action_for_tag(&menu, 0),
            Some(MenuAction::OpenWork("s1".into()))
        );
        assert_eq!(
            action_for_tag(&menu, CONTINUE_TAG_OFFSET),
            Some(MenuAction::ContinueWork("s1".into()))
        );
        assert_eq!(action_for_tag(&menu, CONTINUE_TAG_OFFSET + 1), None);
    }

    #[test]
    fn commands_keep_odd_folders_whole() {
        let line = terminal_line("/Users/ana/it's here", "rondun continue x");
        assert_eq!(line, r"cd '/Users/ana/it'\''s here' && rondun continue x");
        let script = terminal_script("/a \"b\"", "run");
        assert!(
            script.contains(r#"do script "cd '/a \"b\"' && run""#),
            "{script}"
        );
    }

    #[test]
    fn linux_tries_the_standard_terminals_in_order() {
        let t = linux_terminals(Some("alacritty"), "ls");
        let first: Vec<&str> = t.iter().map(|c| c[0].as_str()).collect();
        assert_eq!(
            first,
            [
                "xdg-terminal-exec",
                "alacritty",
                "x-terminal-emulator",
                "gnome-terminal",
                "konsole"
            ]
        );
        assert_eq!(linux_terminals(None, "ls").len(), 4);
        assert_eq!(t[3], ["gnome-terminal", "--", "sh", "-c", "ls"]);
    }

    #[test]
    fn windows_prefers_windows_terminal() {
        let t = windows_terminals(r"C:\code\shop", "rondun continue x");
        assert_eq!(t[0][0], "wt.exe");
        assert_eq!(t[1][0], "cmd.exe");
    }
}
