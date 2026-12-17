//! The person's live feed: `GET /v0/me/feed`, a server-sent event stream for a signed-in
//! person, with the web app's cookie or a machine token (route `me_feed`). It is how the web
//! app and the desktop app see at once that an invitation was opened, accepted, revoked or sent
//! again, or that someone joined or left a team.
//!
//! An event is a wake-up and nothing more: "something about team T changed for you", with the
//! team's id and nothing else. The client then reads again what it already reads (`/v0/me`, and
//! the team's members and invitations if it shows them), so an event never carries data that
//! could be old or secret. There are no numbers and nothing to catch up on: a client reads
//! everything again when the stream opens ([`SSE_READY_EVENT`]), so an event lost while it was
//! not connected costs nothing. Clients keep polling as before, only slower while the stream is
//! live ([`POLL_WHILE_LIVE_MS`]).
//!
//! The request asks for `Accept: text/event-stream`; any other request is refused `bad_input`.
//! The answer is `200` with `Content-Type: text/event-stream`:
//!
//! - first `retry: <RECONNECT_FIRST_MS>`, then one [`SSE_READY_EVENT`] whose data is
//!   [`MeFeedReady`], sent once the server listens for changes, so nothing that changes after
//!   it is missed;
//! - one [`SSE_EVENT`] per change, its data a [`MeFeedEvent`]; no `id:` line, so a reconnect
//!   sends no `Last-Event-ID`;
//! - a comment line (`:`) every [`KEEP_ALIVE_MS`] when nothing else was sent;
//! - the server ends the stream after [`STREAM_MAX_MS`]; the client connects again at once.
//!
//! Signed out (`401`) or refused (`403`): the client stops and connects again only after
//! signing in. Any other failure, an older server's `404` included: the client connects again
//! after [`reconnect_after`] and keeps polling meanwhile.

use crate::common::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The SSE event name of a change; its data is a [`MeFeedEvent`].
pub const SSE_EVENT: &str = "team";
/// The SSE event the stream starts with; its data is a [`MeFeedReady`]. On it, the client reads
/// again everything the feed would have woken it for.
pub const SSE_READY_EVENT: &str = "ready";
/// The server sends a comment line this often when it sent nothing else, so a proxy keeps the
/// stream open and the client can tell a live stream from a dead one.
pub const KEEP_ALIVE_MS: i64 = 15_000;
/// A client that heard nothing on the stream, not even a comment, for this long takes it as
/// dead: it closes it and connects again at once.
pub const SILENT_AFTER_MS: i64 = 3 * KEEP_ALIVE_MS;
/// The server ends each stream after this long, so a stream never outlives the sign-in or the
/// membership it was opened with by more than this. The client connects again at once and
/// reads everything again on the new [`SSE_READY_EVENT`].
pub const STREAM_MAX_MS: i64 = 4 * 60_000;
/// The first wait before connecting again after a failure.
pub const RECONNECT_FIRST_MS: i64 = 1_000;
/// The longest wait before connecting again.
pub const RECONNECT_MAX_MS: i64 = 60_000;
/// While the stream is live, a client still reads again at least this often, in case a wake-up
/// was lost on the server's side. While it is not, the client polls as it did before the feed.
pub const POLL_WHILE_LIVE_MS: i64 = 60_000;

// The times fit together: several keep-alives are missed before a stream is taken as dead, a
// stream carries many of them, and the read while live is rarer than the repository feed's poll.
const _: () = assert!(SILENT_AFTER_MS >= 2 * KEEP_ALIVE_MS);
const _: () = assert!(STREAM_MAX_MS > 10 * KEEP_ALIVE_MS);
const _: () = assert!(POLL_WHILE_LIVE_MS > crate::feed::POLL_EVERY_MS);

/// How long to wait before connecting again after `failures` failed connections in a row:
/// none after a stream that ended normally (`0`), then 1 s, 2 s, 4 s … up to
/// [`RECONNECT_MAX_MS`]. A connection counts as a success once its [`SSE_READY_EVENT`] came.
pub fn reconnect_after(failures: u32) -> i64 {
    if failures == 0 {
        return 0;
    }
    let doublings = (failures - 1).min(16);
    (RECONNECT_FIRST_MS << doublings).min(RECONNECT_MAX_MS)
}

/// The data of an [`SSE_EVENT`]: something about this team changed for the reader. The team is
/// one the reader is in, or one the reader just left or was removed from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MeFeedEvent {
    pub team: TeamId,
}

/// The data of the [`SSE_READY_EVENT`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MeFeedReady {
    pub server_time: Time,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_waits_longer_after_each_failure_up_to_a_minute() {
        let waits: Vec<i64> = (0..10).map(reconnect_after).collect();
        assert_eq!(
            waits,
            [
                0, 1_000, 2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000, 60_000
            ]
        );
        assert_eq!(reconnect_after(u32::MAX), RECONNECT_MAX_MS);
    }

    #[test]
    fn an_event_carries_the_team_and_nothing_else() {
        let e = MeFeedEvent {
            team: TeamId::new("7ea70000-0000-4000-8000-000000000001"),
        };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            serde_json::json!({"team": "7ea70000-0000-4000-8000-000000000001"})
        );
    }
}
