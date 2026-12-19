//! Checkpoints: the code bundle, the facts, redaction and encryption (plan 01, section 6), and
//! the handover the next agent reads (3.7).
//!
//! It runs the `git` command, not a git library, and sets `GIT_DIR`, `GIT_WORK_TREE`,
//! `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY` and `GIT_ALTERNATE_OBJECT_DIRECTORIES` itself on every
//! call. The client's encryption is written new here; nothing comes from the private server.
//! The states of a checkpoint are in `rules::checkpoint`; on this machine a checkpoint folder's
//! name is its state ([`shelf::state_of`]).
//!
//! What the hooks and the core call:
//!
//! - [`Shelf::take`] at the end of each turn (`turn_done`, `turn_failed`), and after a tool call
//!   when [`due`] says three minutes passed;
//! - [`Shelf::sweep`] from the core, for retention;
//! - [`handover::confirm_hint`], [`handover::is_restatement`] and [`handover::read_restated`]
//!   from the edit hook while a new session hasn't restated the work.

pub mod capture;
pub mod crypt;
mod endings;
pub mod facts;
pub mod git;
pub mod handover;
pub mod launch;
pub mod redact;
pub mod requests;
pub mod restore;
pub mod session_plan;
pub mod shelf;
pub mod tests_run;
pub mod trailer;
pub mod transcript;

pub use rules::checkpoint::{CheckpointMode, CheckpointState};
pub use shelf::{EVERY, Saved, Shelf, Take, TakeError, due};

#[cfg(test)]
mod testutil;
