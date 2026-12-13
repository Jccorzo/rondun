//! The link against testkit's fake core over a real Unix socket: requests and answers, the
//! live feed, answers out of order, and a core that restarts.
#![cfg(unix)]

use std::io::BufReader;
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use desktop_link::{Core, Link, LinkEvent, SocketMessage, SocketRequest};
use testkit::core::{FakeCore, REPO, STOPPED};

/// A socket path short enough for `sun_path` (104 bytes on macOS).
fn socket_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir();
    let p = dir.join(format!("as-{}-{name}.sock", std::process::id()));
    if p.as_os_str().len() < 100 {
        p
    } else {
        PathBuf::from(format!("/tmp/as-{}-{name}.sock", std::process::id()))
    }
}

/// The fake core served on a socket, with the connections it accepted.
struct Served {
    streams: Arc<Mutex<Vec<UnixStream>>>,
}

impl Served {
    /// Ends every accepted connection, as a core that stops does.
    fn kill(&self) {
        for s in self.streams.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

/// Serves `core` on `path`. The accepting thread lives as long as the test.
fn serve(core: Arc<FakeCore>, path: &PathBuf) -> Served {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).expect("bind the socket");
    let streams = Arc::new(Mutex::new(Vec::new()));
    let kept = streams.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            kept.lock().unwrap().push(stream.try_clone().unwrap());
            let core = core.clone();
            std::thread::spawn(move || {
                let read = BufReader::new(stream.try_clone().unwrap());
                let _ = core.serve(read, stream);
            });
        }
    });
    Served { streams }
}

fn next(rx: &Receiver<LinkEvent>) -> LinkEvent {
    rx.recv_timeout(Duration::from_secs(10))
        .expect("an event from the link")
}

fn answer_to(rx: &Receiver<LinkEvent>, id: u64) -> api::socket::SocketAnswer {
    loop {
        if let LinkEvent::Message(SocketMessage::Answer(a)) = next(rx)
            && a.id == id
        {
            return a;
        }
    }
}

fn get(id: u64, path: &str) -> SocketRequest {
    SocketRequest {
        id,
        method: api::Method::Get,
        path: path.into(),
        body: None,
    }
}

#[test]
fn requests_answers_and_the_live_feed_over_a_socket() {
    let path = socket_path("feed");
    let core = FakeCore::new();
    let _listener = serve(core.clone(), &path);
    let (tx, rx) = channel();
    let link = Link::start(
        Core(platform::CoreAddress::Socket(path.clone())),
        "app",
        move |e| {
            let _ = tx.send(e);
        },
    );
    let LinkEvent::Connected(hello) = next(&rx) else {
        panic!("first the hello")
    };
    assert!(hello.compatible);
    link.send(&get(1, "/v0/local/tools")).unwrap();
    let a = answer_to(&rx, 1);
    assert_eq!(a.status, 200);
    assert_eq!(a.body["tools"].as_array().unwrap().len(), 4);
    core.set_word(STOPPED, rules::words::SessionWord::Working, None);
    loop {
        if let LinkEvent::Message(SocketMessage::Event(e)) = next(&rx) {
            assert_eq!(e.repository.as_str(), REPO);
            assert_eq!(e.event.entity, STOPPED);
            break;
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_core_that_restarts_is_reached_again() {
    let path = socket_path("restart");
    let core = FakeCore::new();
    let served = serve(core.clone(), &path);
    let (tx, rx) = channel();
    let link = Link::start(
        Core(platform::CoreAddress::Socket(path.clone())),
        "app",
        move |e| {
            let _ = tx.send(e);
        },
    );
    assert!(matches!(next(&rx), LinkEvent::Connected(_)));
    // The core stops: its socket file goes and its connections end.
    let _ = std::fs::remove_file(&path);
    served.kill();
    assert_eq!(next(&rx), LinkEvent::Disconnected);
    assert!(link.send(&get(2, "/v0/local/tools")).is_err());
    let _listener = serve(core, &path);
    assert!(matches!(next(&rx), LinkEvent::Connected(_)));
    link.send(&get(3, "/v0/local/tools")).unwrap();
    assert_eq!(answer_to(&rx, 3).status, 200);
    let _ = std::fs::remove_file(&path);
}
