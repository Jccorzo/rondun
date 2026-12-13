//! The agent-sync desktop app. A stub for now: the desktop agent builds it (desktop/experience.md,
//! section 8).

// Dependency edges of the crate map, used by the app to come.
use desktop_link as _;
use desktop_model as _;
use desktop_native as _;
use desktop_views as _;

fn main() {
    println!("agent-sync desktop: not built yet");
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_app_links_its_crates() {
        let _ = desktop_model::SessionWord::Working;
        let _ = desktop_views::SessionWord::Working;
    }
}
