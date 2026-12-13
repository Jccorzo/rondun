//! Recording an event in the local store, and what the store has to say back.
//!
//! One event is one short write transaction in the store. When the store's lock isn't free in
//! 500 ms, or the store can't be opened, the event goes to `spool/` as a whole file and the tool
//! goes on; the store reads the spool back later.
//!
//! Around the store's write, the hook also:
//!
//! - at a start with `AGENT_SYNC_TAKEOVER` set, accepts the takeover it names (the store);
//! - refuses an edit while its session is taken over, or its accepted takeover isn't confirmed
//!   (`rules::takeover::edits_wait_for_confirm`), with `checkpoint::handover::confirm_hint()`;
//! - saves a checkpoint at a turn's end, and after tools when one is due (`checkpoint::due`).
//!
//! Those three wait for the store's and checkpoint's functions; until then they do nothing, and
//! the hook still fails open.

use super::repo::Repo;
use adapters::{Event, Reply};

/// Records `ev` for `repo`, with its files as repository paths. `carries`: text given at this
/// event reaches the agent. `None`: nothing to say.
pub fn record(ev: &Event, repo: &Repo, paths: &[String], carries: bool) -> Option<Reply> {
    takeover::accept_at_start(ev, repo);
    if let Some(refused) = takeover::refuse_edit(ev, repo) {
        return Some(refused);
    }
    let reply = store_write(ev, repo, paths, carries);
    checkpoints::maybe_save(ev, repo);
    reply
}

/// The store's write. Waits for `store::Store::apply_event`.
fn store_write(_ev: &Event, _repo: &Repo, _paths: &[String], _carries: bool) -> Option<Reply> {
    None
}

/// Takeovers at the hook (plan 01, 3.7).
mod takeover {
    use super::*;

    /// At a start with `AGENT_SYNC_TAKEOVER` set: accept the takeover it names. Waits for the
    /// store's `accept_takeover`.
    pub fn accept_at_start(_ev: &Event, _repo: &Repo) {}

    /// Before an edit: the refusal when the session may not edit yet. Waits for the store's
    /// session read and `checkpoint::handover::confirm_hint`.
    pub fn refuse_edit(_ev: &Event, _repo: &Repo) -> Option<Reply> {
        None
    }
}

/// Checkpoints at the hook (plan 01, section 6).
mod checkpoints {
    use super::*;

    /// At `turn_done` and `turn_failed`, and at `after_tools` when one is due: save a
    /// checkpoint. Waits for `checkpoint::take` and `checkpoint::due`.
    pub fn maybe_save(_ev: &Event, _repo: &Repo) {}
}
