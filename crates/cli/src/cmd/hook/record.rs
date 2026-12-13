//! Recording an event in the local store, and what the store has to say back.

use super::repo::Repo;
use adapters::{Event, Reply};

/// Records `ev` for the repository `repo`, with its files as repository paths. `carries`: text
/// given at this event reaches the agent. `None`: nothing to say, or the store couldn't take it.
pub fn record(_ev: &Event, _repo: &Repo, _paths: &[String], _carries: bool) -> Option<Reply> {
    None
}
