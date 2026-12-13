//! The desktop app's client for the core's socket (desktop/experience.md, section 12.1). No GPUI.
//!
//! [`Link::start`] runs one thread that connects, says hello, reads answers and feed events,
//! and connects again when the core goes away. It reports each of these as a [`LinkEvent`].
//! [`Link::send`] writes one request; its `id` is the generation the model gave it, so an answer
//! is matched to what asked for it there, and an old one is dropped there.
//!
//! The transport is a [`Connect`]: a Unix socket here, a named pipe on Windows, an in-memory
//! pipe in tests.

use std::io::{self, BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use api::socket::{Hello, HelloAnswer, SocketAnswer, SocketEvent, SocketMessage, SocketRequest};
use api::Version;

/// What the link tells the app.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    /// The core answered our hello.
    Connected(HelloAnswer),
    /// An answer or a feed event.
    Message(SocketMessage),
    /// The connection ended, or the core couldn't be reached at the first try.
    Disconnected,
}

/// A reader and a writer to the core.
pub type Pipe = (Box<dyn BufRead + Send>, Box<dyn Write + Send>);

/// Opens a connection to the core.
pub trait Connect: Send + 'static {
    fn connect(&self) -> io::Result<Pipe>;
}

impl<F> Connect for F
where
    F: Fn() -> io::Result<Pipe> + Send + 'static,
{
    fn connect(&self) -> io::Result<Pipe> {
        self()
    }
}

/// The core's socket at `path`.
#[cfg(unix)]
pub struct UnixSocket(pub std::path::PathBuf);

#[cfg(unix)]
impl Connect for UnixSocket {
    fn connect(&self) -> io::Result<Pipe> {
        let stream = std::os::unix::net::UnixStream::connect(&self.0)?;
        let read = stream.try_clone()?;
        Ok((Box::new(BufReader::new(read)), Box::new(stream)))
    }
}

/// The core's named pipe on Windows. Not built yet: a synchronous pipe handle serializes a
/// blocking read and a write, so this needs overlapped I/O (docs/open-questions.md).
#[cfg(windows)]
pub struct NamedPipe(pub String);

#[cfg(windows)]
impl Connect for NamedPipe {
    fn connect(&self) -> io::Result<Pipe> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("the named pipe {} isn't supported by the app yet", self.0),
        ))
    }
}

/// How long to wait before connecting again: 250 ms, doubling up to 4 seconds.
pub fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(250u64 << attempt.min(4))
}

/// A running link.
pub struct Link {
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    stop: Arc<AtomicBool>,
}

/// The request couldn't be written: no connection now. The model fails it at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotConnected;

impl Link {
    /// Starts the link's thread. `on_event` runs on that thread.
    pub fn start(
        connect: impl Connect,
        client: &str,
        on_event: impl Fn(LinkEvent) + Send + 'static,
    ) -> Link {
        let writer: Arc<Mutex<Option<Box<dyn Write + Send>>>> = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (w, s) = (writer.clone(), stop.clone());
        let hello = Hello {
            client_version: Version::this(),
            client: client.to_owned(),
        };
        std::thread::Builder::new()
            .name("desktop-link".into())
            .spawn(move || run(connect, hello, w, s, on_event))
            .expect("the link's thread starts");
        Link { writer, stop }
    }

    /// Writes one request. Fails at once when there is no connection.
    pub fn send(&self, request: &SocketRequest) -> Result<(), NotConnected> {
        let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let Some(w) = guard.as_mut() else {
            return Err(NotConnected);
        };
        let ok = serde_json::to_writer(&mut *w, request).is_ok()
            && w.write_all(b"\n").is_ok()
            && w.flush().is_ok();
        if ok {
            Ok(())
        } else {
            // The reader sees the end too and reports `Disconnected`.
            *guard = None;
            Err(NotConnected)
        }
    }

    /// Whether a connection is open now.
    pub fn is_connected(&self) -> bool {
        self.writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Closing our end lets the core close the connection, which ends the reader.
        self.writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

fn run(
    connect: impl Connect,
    hello: Hello,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    stop: Arc<AtomicBool>,
    on_event: impl Fn(LinkEvent),
) {
    let mut attempt = 0;
    // The first failure is reported, so the window can say the core isn't there; later ones
    // only while the app believed it was connected.
    let mut reported_down = false;
    while !stop.load(Ordering::SeqCst) {
        // How the connection ended doesn't matter: either way we connect again.
        let _ = session(&connect, &hello, &writer, &stop, &on_event);
        let was_up = writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some();
        if stop.load(Ordering::SeqCst) {
            return;
        }
        if was_up {
            attempt = 0;
            reported_down = false;
        }
        if !reported_down {
            on_event(LinkEvent::Disconnected);
            reported_down = true;
        }
        std::thread::sleep(backoff(attempt));
        attempt += 1;
    }
}

/// One connection, from hello to its end.
fn session(
    connect: &impl Connect,
    hello: &Hello,
    writer: &Mutex<Option<Box<dyn Write + Send>>>,
    stop: &AtomicBool,
    on_event: &impl Fn(LinkEvent),
) -> io::Result<()> {
    let (mut reader, mut w) = connect.connect()?;
    serde_json::to_writer(&mut w, hello).map_err(io::Error::other)?;
    w.write_all(b"\n")?;
    w.flush()?;
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let answer: HelloAnswer = serde_json::from_str(&line).map_err(io::Error::other)?;
    *writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
    on_event(LinkEvent::Connected(answer));
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        // A line this version can't read is skipped, not fatal: the core may be newer.
        if let Ok(msg) = serde_json::from_str::<SocketMessage>(&line) {
            on_event(LinkEvent::Message(msg));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_stops_growing() {
        assert_eq!(backoff(0), Duration::from_millis(250));
        assert_eq!(backoff(2), Duration::from_millis(1000));
        assert_eq!(backoff(4), Duration::from_millis(4000));
        assert_eq!(backoff(40), Duration::from_millis(4000));
    }

    #[test]
    fn requests_use_the_api_paths() {
        let board = api::routes::route("board").expect("board route");
        let req = SocketRequest {
            id: 1,
            method: board.method,
            path: api::routes::fill(board.path, &[api::LOCAL_TEAM, "r1"]),
            body: None,
        };
        assert_eq!(req.path, "/v0/teams/local/repositories/r1/board");
    }
}
