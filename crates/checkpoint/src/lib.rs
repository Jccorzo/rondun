//! Checkpoints: the code bundle, the facts, redaction and encryption (plan 01, section 6).
//!
//! It runs the `git` command, not a git library, and sets `GIT_DIR`, `GIT_WORK_TREE`,
//! `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY` and `GIT_ALTERNATE_OBJECT_DIRECTORIES` itself on every
//! call. The client's encryption is written new here; nothing comes from the private server.
//! The states of a checkpoint are in `rules::checkpoint`.

// Dependency edges of the crate map, used by the code to come.
use chacha20poly1305 as _;

pub use rules::checkpoint::{CheckpointMode, CheckpointState};

/// The newest bundle format.
pub const BUNDLE_FORMAT: u32 = 1;

#[cfg(test)]
mod tests {
    #[test]
    fn only_stored_checkpoints_are_read() {
        let state = super::CheckpointState::Stored;
        assert!(rules::checkpoint::readable(
            state,
            rules::Millis(10),
            rules::Millis(1)
        ));
    }
}
