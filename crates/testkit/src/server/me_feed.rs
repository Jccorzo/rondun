//! A person's live feed in the test server: `GET /v0/me/feed` (`api::me_feed`), a server-sent
//! event stream.
//!
//! What it keeps to, because the core depends on it:
//!
//! - 401 for an unknown token, `bad_input` without `Accept: text/event-stream`;
//! - the stream starts with `retry:` and a `ready` event, then one `team` event per change to a
//!   team of the reader: an invitation made, sent again, revoked, opened or accepted, and a
//!   person added to the team or removed from it (the person removed hears it too);
//! - [`FakeServer::serve_me_feed`] `false` answers 404 `not_found`, as a server older than the
//!   feed does;
//! - [`FakeServer::end_me_feeds`] ends every stream, as the server does after
//!   `api::me_feed::STREAM_MAX_MS`; [`FakeServer::me_feed_keep_alive`] sends a comment line.
//!
//! It sends no keep-alive on its own: a test that needs one sends it.

use super::{FakeServer, World};
use api::me_feed::{MeFeedEvent, MeFeedReady, RECONNECT_FIRST_MS, SSE_EVENT, SSE_READY_EVENT};
use api::{TeamId, UserId};
use hyper::body::{Bytes, Frame};
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The open streams, and whether the route is served.
#[derive(Default)]
pub(super) struct MeFeeds {
    streams: Vec<(UserId, UnboundedSender<Bytes>)>,
    /// Set by [`FakeServer::serve_me_feed`]: an older server, which answers 404.
    pub off: bool,
}

/// The body of one stream: what the server writes to it, until it is ended.
pub struct FeedBody(UnboundedReceiver<Bytes>);

impl FeedBody {
    /// A body of what is sent on `rx`, until its sender is dropped.
    pub(super) fn of(rx: UnboundedReceiver<Bytes>) -> FeedBody {
        FeedBody(rx)
    }
}

impl hyper::body::Body for FeedBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.0.poll_recv(cx).map(|b| b.map(|b| Ok(Frame::data(b))))
    }
}

fn event(name: &str, data: &impl serde::Serialize) -> Bytes {
    let data = serde_json::to_string(data).expect("JSON");
    Bytes::from(format!("event: {name}\ndata: {data}\n\n"))
}

impl World {
    /// Opens a stream for `user`: `retry:` and `ready` first.
    pub(super) fn open_me_feed(&mut self, user: &UserId, now: rules::Millis) -> FeedBody {
        let (tx, rx) = unbounded_channel();
        let _ = tx.send(Bytes::from(format!("retry: {RECONNECT_FIRST_MS}\n\n")));
        let _ = tx.send(event(
            SSE_READY_EVENT,
            &MeFeedReady {
                server_time: now.into(),
            },
        ));
        self.me_feeds.streams.push((user.clone(), tx));
        FeedBody(rx)
    }

    /// Something about `team` changed: a `team` event to every stream of a person in it, and
    /// of `also` (someone who just left it).
    pub(super) fn wake(&mut self, team: &TeamId, also: Option<&UserId>) {
        let readers = self.teams.get(team).cloned().unwrap_or_default();
        let e = event(SSE_EVENT, &MeFeedEvent { team: team.clone() });
        self.me_feeds.streams.retain(|(user, tx)| {
            if readers.contains_key(user) || Some(user) == also {
                tx.send(e.clone()).is_ok()
            } else {
                !tx.is_closed()
            }
        });
    }
}

impl FakeServer {
    /// `false`: `me_feed` answers 404 `not_found`, as a server older than the feed. On by
    /// default.
    pub fn serve_me_feed(&self, on: bool) {
        self.with(|w| w.me_feeds.off = !on);
    }

    /// How many streams are open now (a closed one is counted until the server writes to it).
    pub fn me_feeds(&self) -> usize {
        self.with(|w| {
            w.me_feeds.streams.retain(|(_, tx)| !tx.is_closed());
            w.me_feeds.streams.len()
        })
    }

    /// Ends every stream, as the server does after `api::me_feed::STREAM_MAX_MS`.
    pub fn end_me_feeds(&self) {
        self.with(|w| w.me_feeds.streams.clear());
    }

    /// A keep-alive comment line on every stream.
    pub fn me_feed_keep_alive(&self) {
        self.with(|w| {
            w.me_feeds
                .streams
                .retain(|(_, tx)| tx.send(Bytes::from_static(b":\n\n")).is_ok());
        });
    }

    /// A `team` event for `team` to everyone in it, as any change to it sends.
    pub fn wake_team(&self, team: &TeamId) {
        self.with(|w| w.wake(team, None));
    }
}
