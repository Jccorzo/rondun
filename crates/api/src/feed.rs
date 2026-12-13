//! The live feed (plan 01, 4.5): numbered changes per repository. First `GET /feed?after=<n>`
//! every 5 seconds; later a server-sent event stream on the same numbers.
//!
//! An event says "claim X changed", never the content; the reader then reads the new state from
//! the API, so an event can't show old data.

use crate::common::*;
use crate::word::OpenWord;
use rules::closed_list;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

closed_list! {
    /// What kind of thing changed.
    pub enum FeedKind("feed_kind") {
        Item = "item", "Item",
        Session = "session", "Session",
        Claim = "claim", "Claim",
        Checkpoint = "checkpoint", "Checkpoint",
        Takeover = "takeover", "Takeover",
        Message = "message", "Message",
        Note = "note", "Note",
        Handoff = "handoff", "Handoff",
        Settings = "settings", "Settings",
        Member = "member", "Member",
    }
}

/// How often the core and an open web page ask, until the stream exists.
pub const POLL_EVERY_MS: i64 = 5_000;
/// How long numbered changes are kept. A reader further behind gets `reset`.
pub const KEEP_MS: i64 = 7 * 24 * 3_600_000;
/// The stream also checks the table this often, so a lost wake-up costs seconds.
pub const STREAM_CHECK_MS: i64 = 15_000;
/// The SSE event name of a change; its `id` is the change's number.
pub const SSE_EVENT: &str = "change";
/// The SSE event sent instead of changes when what the reader missed is no longer kept (after
/// [`KEEP_MS`]). Its `id` is the newest number: read everything again, then go on from it.
pub const SSE_RESET_EVENT: &str = "reset";

/// One numbered change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FeedEvent {
    /// Numbers grow by one per repository, with no gap: a reader at 8 never misses 7.
    pub seq: i64,
    pub kind: OpenWord<FeedKind>,
    /// The id of the thing that changed.
    pub entity: String,
    pub at: Time,
}

/// `GET /feed?after=<n>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FeedAnswer {
    pub server_time: Time,
    pub events: Vec<FeedEvent>,
    /// The newest number; ask again with `after` set to it.
    pub last_seq: i64,
    /// `after` is older than what is kept: read everything again, then continue from
    /// `last_seq`.
    pub reset: bool,
}
