//! The system pieces of the desktop app, one module per system behind one trait
//! (desktop/experience.md, sections 6.1 and 12.1): the menu bar item or tray icon, start at
//! login, opening a terminal. No GPUI. Being built.

/// The tray's state lives in the model; this crate's watcher is the only one that sets it.
pub use desktop_model::Tray;

#[cfg(test)]
mod tests {
    #[test]
    fn the_tray_state_is_the_models() {
        assert_ne!(super::Tray::Shown, super::Tray::NoHost);
    }
}
