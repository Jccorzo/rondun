//! Linux: a StatusNotifierItem over D-Bus with its menu as dbusmenu (the `ksni` crate, pure
//! Rust, no GTK), the first terminal that starts, and XDG autostart.
//!
//! Stock GNOME has no tray host. `ksni` tells us when the watcher comes and goes; that sets the
//! one tray flag the app reads (`Tray::Shown` or `Tray::NoHost`).

use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ksni::blocking::{Handle, TrayMethods as _};
use ksni::menu::{MenuItem, StandardItem};

use crate::{MenuLine, Tray};

/// Whether a tray host shows our item now. Only the tray's callbacks write it.
static SHOWN: AtomicBool = AtomicBool::new(false);

struct SyncTray {
    lines: Vec<MenuLine>,
    badge: String,
    on_pick: Arc<dyn Fn(usize) + Send + Sync>,
}

impl ksni::Tray for SyncTray {
    // A left click opens the menu, as on the other systems.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        desktop_model::PRODUCT.into()
    }

    fn title(&self) -> String {
        if self.badge.is_empty() {
            desktop_model::PRODUCT.into()
        } else {
            format!("{}: {} need you", desktop_model::PRODUCT, self.badge)
        }
    }

    fn icon_name(&self) -> String {
        // Installed with the app (desktop/packaging/linux).
        "agent-sync".into()
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = Vec::new();
        for (i, line) in self.lines.iter().enumerate() {
            if line.separated && i > 0 {
                items.push(MenuItem::Separator);
            }
            let pick = self.on_pick.clone();
            items.push(
                StandardItem {
                    label: line.text.clone(),
                    enabled: line.enabled,
                    activate: Box::new(move |_: &mut SyncTray| pick(i)),
                    ..Default::default()
                }
                .into(),
            );
        }
        items
    }

    fn watcher_online(&self) {
        SHOWN.store(true, Ordering::SeqCst);
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        SHOWN.store(false, Ordering::SeqCst);
        // Keep running: the host may come back (an extension turned on).
        true
    }
}

pub struct StatusItem {
    handle: Handle<SyncTray>,
}

impl StatusItem {
    pub fn new(on_pick: Box<dyn Fn(usize) + Send>) -> io::Result<StatusItem> {
        let on_pick = std::sync::Mutex::new(on_pick);
        let tray = SyncTray {
            lines: Vec::new(),
            badge: String::new(),
            on_pick: Arc::new(move |i| {
                if let Ok(pick) = on_pick.lock() {
                    pick(i);
                }
            }),
        };
        let handle = tray
            .assume_sni_available(true)
            .spawn()
            .map_err(io::Error::other)?;
        Ok(StatusItem { handle })
    }

    pub fn set(&mut self, lines: &[MenuLine], badge: &str) {
        let lines = lines.to_vec();
        let badge = badge.to_owned();
        self.handle.update(move |t| {
            t.lines = lines;
            t.badge = badge;
        });
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        let _ = self.handle.shutdown();
    }
}

pub fn open_terminal(folder: &str, command: &str) -> io::Result<()> {
    let line = crate::terminal_line(folder, command);
    let env = std::env::var("TERMINAL").ok();
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no terminal found");
    for argv in crate::linux_terminals(env.as_deref(), &line) {
        match Command::new(&argv[0]).args(&argv[1..]).spawn() {
            Ok(_) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// GNOME's `enable-animations` is read through the settings portal by GPUI; until the app
/// reads it there, motion stays on (the default in desktop/experience.md, 6.1).
pub fn reduce_motion() -> bool {
    false
}

fn autostart_path() -> io::Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home folder"))?;
    Ok(config.join("autostart").join("agent-sync.desktop"))
}

pub fn start_at_login() -> bool {
    autostart_path().is_ok_and(|p| p.exists())
}

pub fn set_start_at_login(on: bool) -> io::Result<()> {
    let path = autostart_path()?;
    if on {
        let exe = std::env::current_exe()?;
        let dir = path.parent().expect("the autostart folder");
        std::fs::create_dir_all(dir)?;
        // Whole file: a temp file, then a rename.
        let tmp = dir.join(".agent-sync.desktop.tmp");
        std::fs::write(&tmp, crate::autostart_file(&exe.to_string_lossy()))?;
        std::fs::rename(&tmp, &path)
    } else {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

pub fn tray() -> Tray {
    if SHOWN.load(Ordering::SeqCst) {
        Tray::Shown
    } else {
        Tray::NoHost
    }
}
