//! The system pieces of the desktop app, one module per system behind one trait
//! (desktop/experience.md, sections 6.1 and 12.1): the menu bar item or tray icon, start at
//! login, opening a terminal. No GPUI. A stub for now.

/// The two states of the tray, set only by this crate's watcher and read by the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tray {
    Shown,
    NoHost,
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_builds_on_the_model() {
        let _ = desktop_model::SessionWord::Working;
        assert_ne!(super::Tray::Shown, super::Tray::NoHost);
    }
}
