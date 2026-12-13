//! The app's updater is the one in the `update` crate, shared with `agent-sync update`: the
//! signed list, the download into a part file, the SHA-256 and strict ed25519 checks, and the
//! swap, each step under the program folder's update lock. Its state is `rules::update::Update`.
//!
//! The app updates the command (`~/.agent-sync/bin/agent-sync`); the app itself will hand over
//! to the system's installer, which isn't built. Where updates come from and the key they are
//! checked with are release.conf's, read by the `release` crate ([`feed`]), as the command reads
//! them. Not wired to a schedule or a button yet: there is no download address and no signing
//! key (docs/owner-steps.md; docs/open-questions.md, D8).

use std::path::PathBuf;

pub use rules::update::{Update, UpdateFailure};
pub use update::{Entry, Feed, ReleaseKey, Want, allowed_url, newer, run, run_async, this_target};

/// The released feed: release.conf's download address and update key. An error says in plain
/// words why there is nothing to update from yet (no address, or no key).
pub fn feed() -> Result<Feed, String> {
    Feed::published()
}

/// What the app updates: the command at its fixed path, built for this system, from this app's
/// version.
pub fn the_command(command: PathBuf) -> Want {
    Want {
        program: "agent-sync".into(),
        target: this_target(),
        current: env!("CARGO_PKG_VERSION").into(),
        path: command,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_reads_the_same_release_conf_as_the_command() {
        match feed() {
            Ok(f) => assert_eq!(
                Ok(f.list),
                release::ReleasePlaces::get().versions_url(),
                "the app's list is release.conf's"
            ),
            // No domain or no key yet: nothing is checked or installed, and it says why.
            Err(why) => assert!(
                why.ends_with("Install new versions with the installer."),
                "{why}"
            ),
        }
    }
}
