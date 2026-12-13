//! The system pieces of the desktop app, one module per system (desktop/experience.md, 6.1 and
//! 12.1): the menu bar item or tray icon and its menu, opening a terminal with a command,
//! reduced motion, start at login, and whether a tray host exists. No GPUI.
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
        pub fn set(&mut self, _lines: &[MenuLine], _badge: &str) {}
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
    pub fn start_at_login() -> bool {
        false
    }
    pub fn set_start_at_login(_on: bool) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "not on this system",
        ))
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
        self.inner.set(&menu_lines(menu), &badge_text(menu));
    }

    /// What line `i` does, in the menu drawn last.
    pub fn action(&self, i: usize) -> Option<MenuAction> {
        self.menu.rows.get(i).map(|r| r.action.clone())
    }
}

/// Opens a terminal in `folder` that runs `command`.
pub fn open_terminal(folder: &str, command: &str) -> io::Result<()> {
    system::open_terminal(folder, command)
}

/// Whether the person asked the system for less motion.
pub fn reduce_motion() -> bool {
    system::reduce_motion()
}

/// Whether the app starts at login.
pub fn start_at_login() -> bool {
    system::start_at_login()
}

/// Turns start at login on or off. Off at first.
pub fn set_start_at_login(on: bool) -> io::Result<()> {
    system::set_start_at_login(on)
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

/// The XDG autostart file that starts the app at login on Linux.
pub fn autostart_file(executable: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
        name = desktop_model::PRODUCT,
        exec = executable,
    )
}

#[cfg(test)]
mod tests {
    use desktop_model::menu::MenuRow;

    use super::*;

    fn row(text: &str, action: MenuAction, separated: bool) -> MenuRow {
        MenuRow {
            text: text.into(),
            detail: String::new(),
            tone: None,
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
        };
        let lines = menu_lines(&menu);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].enabled && !lines[1].enabled && lines[1].separated);
        assert_eq!(badge_text(&menu), "1");
        assert_eq!(badge_text(&Menu::default()), "");
    }

    #[test]
    fn commands_keep_odd_folders_whole() {
        let line = terminal_line("/Users/ana/it's here", "agent-sync continue x");
        assert_eq!(
            line,
            r"cd '/Users/ana/it'\''s here' && agent-sync continue x"
        );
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
        let t = windows_terminals(r"C:\code\shop", "agent-sync continue x");
        assert_eq!(t[0][0], "wt.exe");
        assert_eq!(t[1][0], "cmd.exe");
    }

    #[test]
    fn the_autostart_file_starts_the_app() {
        let f = autostart_file("/home/ana/.local/share/agent-sync/agent-sync-desktop");
        assert!(f.starts_with("[Desktop Entry]\n"));
        assert!(f.contains("Exec=/home/ana/.local/share/agent-sync/agent-sync-desktop\n"));
    }
}
