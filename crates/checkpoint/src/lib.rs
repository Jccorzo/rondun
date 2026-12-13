//! Checkpoints: the code bundle, the facts, redaction and encryption (plan 01, section 6).
//!
//! It runs the `git` command, not a git library, and sets `GIT_DIR`, `GIT_WORK_TREE`,
//! `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY` and `GIT_ALTERNATE_OBJECT_DIRECTORIES` itself on every
//! call. The client's encryption is written new here; nothing comes from the private server.
//! The states of a checkpoint are in `rules::checkpoint`.

pub mod capture;
pub mod crypt;
pub mod git;
pub mod redact;

pub use rules::checkpoint::{CheckpointMode, CheckpointState};

#[cfg(test)]
mod testutil;
