//! Whether the system shows our tray item (desktop/experience.md, 6.1). Set only by
//! `desktop-native`'s watcher; read by the model, the Tools screen and closing the window.

/// The two states of the tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tray {
    /// The item shows: closing the window keeps the app in the menu bar or tray.
    #[default]
    Shown,
    /// No tray host (stock GNOME): closing the window keeps the app running for notifications,
    /// and starting the app again shows the window.
    NoHost,
}

impl Tray {
    /// The line the Tools screen shows, if any.
    pub fn tools_line(self) -> Option<&'static str> {
        match self {
            Tray::Shown => None,
            Tray::NoHost => Some(
                "Your desktop hides tray icons. Turn on the \"AppIndicator and KStatusNotifierItem Support\" extension to see agent-sync there. Notifications still arrive.",
            ),
        }
    }
}
