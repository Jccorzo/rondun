//! The person's live feed (`api::me_feed`), held open by the core for the desktop app.
//!
//! The core, not the app, opens `GET /v0/me/feed`: it holds the machine token and the server's
//! address, follows a sign-in, a sign-out or another person ([`ServerSource`]), and already
//! talks to the server for the app; the app keeps neither the token nor the address. So there
//! is one stream per machine, open only while a desktop app is connected to the socket, and
//! what it hears goes to every connected app as `me_ready`, `me_team` and `me_down`
//! (`api::socket::SocketMessage`). The app then reads again what it shows; an event carries no
//! data of its own.
//!
//! The stream's state is one value, [`Link`], and [`next`] is the one place that decides what
//! follows each way a connection ends:
//!
//! - no app connected: no stream ([`Link::Idle`]);
//! - signed out, or the server answered 401 or 403 to this token: no stream until the stored
//!   sign-in changes ([`Link::SignedOut`]); a 401 also makes the core read the sign-in again;
//! - any other failure (no answer, a 5xx, an older server's 404, a stream that ended before its
//!   `ready`): connect again after `api::me_feed::reconnect_after` ([`Link::Waiting`]);
//! - a stream whose `ready` came and that then ended, went silent for
//!   `api::me_feed::SILENT_AFTER_MS`, or whose sign-in changed: connect again at once.
//!
//! While the stream isn't live the app polls as it did before; nothing here is said to the
//! person, so a server without the feed costs one request a minute and nothing else.

use crate::socket::ServerSource;
use api::me_feed::{MeFeedEvent, SILENT_AFTER_MS, SSE_EVENT, SSE_READY_EVENT, STREAM_MAX_MS};
use api::socket::SocketMessage;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, watch};

/// How often the core looks for a new sign-in while it has none, or while its token is refused;
/// and how often a live stream checks that its sign-in is still the one stored.
pub const SIGN_IN_CHECK: Duration = Duration::from_millis(api::feed::POLL_EVERY_MS as u64);

/// The stream's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// No desktop app is connected: no stream.
    Idle,
    /// No sign-in, or the server refused `refused` (401 or 403): no stream until another one.
    SignedOut { refused: Option<String> },
    /// Connecting after `failures` failed connections in a row, then reading the stream until
    /// it ends. It is live once its `ready` came ([`MeFeed::live`]).
    Connecting { failures: u32 },
    /// Waiting `wait_ms` before connecting again, after `failures` failures in a row.
    Waiting { failures: u32, wait_ms: i64 },
}

/// How one connection ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// The server answered 401 or 403.
    Refused { status: u16 },
    /// No answer, any other status, or the stream ended before its `ready`.
    Failed,
    /// The stream's `ready` came, and then it ended or went silent.
    Ended,
    /// The last app went away.
    Unwanted,
    /// The stored sign-in changed under a live stream.
    SignInChanged,
}

/// What follows a connection that ended as `end`, after `failures` failed connections in a row
/// before it, with `token` the sign-in it used.
pub fn next(failures: u32, end: &End, token: Option<&str>) -> Link {
    match end {
        End::Refused { .. } => Link::SignedOut {
            refused: token.map(str::to_owned),
        },
        End::Failed => {
            let failures = failures.saturating_add(1);
            Link::Waiting {
                failures,
                wait_ms: api::me_feed::reconnect_after(failures),
            }
        }
        End::Ended | End::SignInChanged => Link::Connecting { failures: 0 },
        End::Unwanted => Link::Idle,
    }
}

/// What the core heard on the stream, for the app's connections, and how many apps listen.
pub struct MeFeed {
    heard: broadcast::Sender<SocketMessage>,
    live: watch::Sender<bool>,
    listeners: watch::Sender<usize>,
}

impl MeFeed {
    pub fn new() -> Arc<MeFeed> {
        Arc::new(MeFeed {
            heard: broadcast::channel(64).0,
            live: watch::Sender::new(false),
            listeners: watch::Sender::new(0),
        })
    }

    /// A desktop app connected: it hears the feed until the listener is dropped, and the stream
    /// is held open meanwhile.
    pub fn listen(self: &Arc<Self>) -> MeListener {
        let rx = self.heard.subscribe();
        self.listeners.send_modify(|n| *n += 1);
        MeListener {
            feed: self.clone(),
            rx,
            greet: *self.live.borrow(),
        }
    }

    /// Whether the stream is live now.
    pub fn live(&self) -> bool {
        *self.live.borrow()
    }

    fn ready(&self) {
        self.live.send_replace(true);
        let _ = self.heard.send(SocketMessage::MeReady);
    }

    fn team(&self, event: MeFeedEvent) {
        let _ = self.heard.send(SocketMessage::MeTeam(event));
    }

    /// The stream is not live: said once, when it was.
    fn down(&self) {
        if self.live.send_replace(false) {
            let _ = self.heard.send(SocketMessage::MeDown);
        }
    }

    fn wanted(&self) -> bool {
        *self.listeners.borrow() > 0
    }

    /// Resolves once an app listens.
    async fn until_wanted(&self) {
        let mut rx = self.listeners.subscribe();
        let _ = rx.wait_for(|n| *n > 0).await;
    }

    /// Resolves once no app listens.
    async fn until_unwanted(&self) {
        let mut rx = self.listeners.subscribe();
        let _ = rx.wait_for(|n| *n == 0).await;
    }
}

/// One desktop app's end of the feed.
pub struct MeListener {
    feed: Arc<MeFeed>,
    rx: broadcast::Receiver<SocketMessage>,
    /// The stream was live when the app connected: it hears `me_ready` first.
    greet: bool,
}

impl MeListener {
    /// The next message for the app.
    pub async fn next(&mut self) -> Option<SocketMessage> {
        if std::mem::take(&mut self.greet) {
            return Some(SocketMessage::MeReady);
        }
        loop {
            match self.rx.recv().await {
                Ok(m) => return Some(m),
                // A slow app missed some: it reads everything again, as on `ready`.
                Err(broadcast::error::RecvError::Lagged(_)) if self.feed.live() => {
                    return Some(SocketMessage::MeReady);
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

impl Drop for MeListener {
    fn drop(&mut self) {
        self.feed
            .listeners
            .send_modify(|n| *n = n.saturating_sub(1));
    }
}

/// One server-sent event: its name and its data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// Reads a server-sent event stream as its bytes come, in any pieces: lines end with `\n`,
/// `\r\n` or `\r`; a blank line ends an event; a line starting with `:` is a comment; `data`
/// lines are joined with `\n`; `retry` and `id` are not used (the wait is
/// `api::me_feed::reconnect_after`'s, and the feed sends no ids).
#[derive(Debug, Default)]
pub struct SseReader {
    line: Vec<u8>,
    /// The last byte was `\r`: a `\n` right after it ends nothing more.
    after_cr: bool,
    event: Option<String>,
    data: Option<String>,
}

impl SseReader {
    /// The events these bytes complete.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        let mut out = Vec::new();
        for &b in bytes {
            if b == b'\n' && std::mem::take(&mut self.after_cr) {
                continue;
            }
            self.after_cr = b == b'\r';
            if b == b'\n' || b == b'\r' {
                let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
                if let Some(e) = self.line_done(&line) {
                    out.push(e);
                }
            } else {
                self.line.push(b);
            }
        }
        out
    }

    fn line_done(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            let data = self.data.take();
            let event = self.event.take();
            return data.map(|data| SseEvent {
                event: event.unwrap_or_else(|| "message".into()),
                data,
            });
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => match &mut self.data {
                Some(d) => {
                    d.push('\n');
                    d.push_str(value);
                }
                None => self.data = Some(value.to_owned()),
            },
            _ => {}
        }
        None
    }
}

/// Holds the stream open while an app listens, until `stop` resolves. The state and its moves
/// are [`Link`] and [`next`].
pub async fn run(feed: Arc<MeFeed>, source: Arc<dyn ServerSource>, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    let mut link = Link::Idle;
    loop {
        // Between connections the stream is not live.
        feed.down();
        if !feed.wanted() {
            link = Link::Idle;
        }
        link = match link {
            Link::Idle => {
                tokio::select! {
                    () = &mut stop => return,
                    () = feed.until_wanted() => Link::Connecting { failures: 0 },
                }
            }
            Link::SignedOut { refused } => {
                let found = source.current();
                let token = found.as_ref().map(|s| s.token().map(str::to_owned));
                match token {
                    Some(t) if t != refused => Link::Connecting { failures: 0 },
                    _ => {
                        tokio::select! {
                            () = &mut stop => return,
                            () = feed.until_unwanted() => Link::Idle,
                            () = tokio::time::sleep(SIGN_IN_CHECK) => {
                                // Read the stored sign-in again at the next look.
                                source.signed_out();
                                Link::SignedOut { refused }
                            }
                        }
                    }
                }
            }
            Link::Waiting { failures, wait_ms } => {
                tokio::select! {
                    () = &mut stop => return,
                    () = feed.until_unwanted() => Link::Idle,
                    () = tokio::time::sleep(Duration::from_millis(wait_ms.max(0) as u64)) => {
                        Link::Connecting { failures }
                    }
                }
            }
            Link::Connecting { failures } => {
                let Some(server) = source.current() else {
                    link = Link::SignedOut { refused: None };
                    continue;
                };
                let token = server.token().map(str::to_owned);
                let mut heard_ready = false;
                let end = tokio::select! {
                    () = &mut stop => {
                        feed.down();
                        return;
                    }
                    end = stream_once(&feed, source.as_ref(), &server, &mut heard_ready) => end,
                };
                // A stream whose `ready` came counts as a success, however it ended.
                let failures = if heard_ready { 0 } else { failures };
                if let End::Refused { status: 401 } = end {
                    source.signed_out();
                }
                next(failures, &end, token.as_deref())
            }
        };
    }
}

/// One connection, from asking to its end. `heard_ready` is set once its `ready` came.
async fn stream_once(
    feed: &MeFeed,
    source: &dyn ServerSource,
    server: &crate::net::Server,
    heard_ready: &mut bool,
) -> End {
    let server = server.for_surface(crate::net::Surface::App);
    let path = api::routes::route("me_feed").expect("me_feed").path;
    let longest = Duration::from_millis((STREAM_MAX_MS + SILENT_AFTER_MS) as u64);
    let opened = tokio::select! {
        () = feed.until_unwanted() => return End::Unwanted,
        opened = server.open_stream(path, longest) => opened,
    };
    let mut resp = match opened {
        Ok(resp) => resp,
        Err(Some(status @ (401 | 403))) => return End::Refused { status },
        Err(_) => return End::Failed,
    };
    let silent = Duration::from_millis(SILENT_AFTER_MS as u64);
    let ended = |ready: bool| if ready { End::Ended } else { End::Failed };
    let mut reader = SseReader::default();
    let mut check = tokio::time::interval(SIGN_IN_CHECK);
    check.tick().await;
    loop {
        tokio::select! {
            () = feed.until_unwanted() => return End::Unwanted,
            _ = check.tick() => {
                let now = source.current();
                let same = now.as_ref().is_some_and(|s| {
                    s.base() == server.base() && s.token() == server.token()
                });
                if !same {
                    return End::SignInChanged;
                }
            }
            chunk = tokio::time::timeout(silent, resp.chunk()) => {
                let bytes = match chunk {
                    Ok(Ok(Some(bytes))) => bytes,
                    // Silent too long, the stream ended, or it broke.
                    Err(_) | Ok(Ok(None) | Err(_)) => return ended(*heard_ready),
                };
                for e in reader.push(&bytes) {
                    if e.event == SSE_READY_EVENT {
                        *heard_ready = true;
                        feed.ready();
                    } else if e.event == SSE_EVENT
                        && *heard_ready
                        && let Ok(event) = serde_json::from_str::<MeFeedEvent>(&e.data)
                    {
                        feed.team(event);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_is_read_in_any_pieces() {
        let text = "retry: 1000\r\n\r\n: keep\nevent: ready\ndata: {\"server_time\":1}\n\nevent: team\ndata: {\"team\":\"t1\"}\r\rdata: a\ndata: b\n\n";
        let whole = SseReader::default().push(text.as_bytes());
        let want = vec![
            SseEvent {
                event: "ready".into(),
                data: "{\"server_time\":1}".into(),
            },
            SseEvent {
                event: "team".into(),
                data: "{\"team\":\"t1\"}".into(),
            },
            SseEvent {
                event: "message".into(),
                data: "a\nb".into(),
            },
        ];
        assert_eq!(whole, want);
        for size in 1..7 {
            let mut r = SseReader::default();
            let got: Vec<SseEvent> = text
                .as_bytes()
                .chunks(size)
                .flat_map(|c| r.push(c))
                .collect();
            assert_eq!(got, want, "{size}");
        }
    }

    /// Each way a connection ends, and what follows it.
    #[test]
    fn what_follows_each_end() {
        assert_eq!(
            next(0, &End::Refused { status: 401 }, Some("tok")),
            Link::SignedOut {
                refused: Some("tok".into())
            }
        );
        assert_eq!(
            next(2, &End::Refused { status: 403 }, Some("tok")),
            Link::SignedOut {
                refused: Some("tok".into())
            }
        );
        let waits: Vec<Link> = (0..4).map(|f| next(f, &End::Failed, Some("t"))).collect();
        assert_eq!(
            waits,
            [
                Link::Waiting {
                    failures: 1,
                    wait_ms: 1_000
                },
                Link::Waiting {
                    failures: 2,
                    wait_ms: 2_000
                },
                Link::Waiting {
                    failures: 3,
                    wait_ms: 4_000
                },
                Link::Waiting {
                    failures: 4,
                    wait_ms: 8_000
                },
            ]
        );
        assert_eq!(
            next(5, &End::Failed, None),
            Link::Waiting {
                failures: 6,
                wait_ms: 32_000
            }
        );
        for end in [End::Ended, End::SignInChanged] {
            assert_eq!(next(0, &end, None), Link::Connecting { failures: 0 });
        }
        assert_eq!(next(3, &End::Unwanted, None), Link::Idle);
    }
}
