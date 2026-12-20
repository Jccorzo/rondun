//! The link against testkit's fake core over the core's real connection: requests and answers,
//! the live feed, answers out of order, and a core that restarts. A Unix socket on macOS and
//! Linux; on Windows the named pipe of `platform`, which the core listens on there.

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use desktop_link::{Core, Link, LinkEvent, SocketMessage, SocketRequest};
use served::{place, serve};
use testkit::core::{FakeCore, REPO, STOPPED};

#[cfg(unix)]
mod served {
    use std::io::BufReader;
    use std::net::Shutdown;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use testkit::core::FakeCore;

    /// Where a test's fake core listens.
    pub struct Place(PathBuf);

    /// A socket path short enough for `sun_path` (104 bytes on macOS).
    pub fn place(name: &str) -> Place {
        let dir = std::env::temp_dir();
        let p = dir.join(format!("as-{}-{name}.sock", std::process::id()));
        Place(if p.as_os_str().len() < 100 {
            p
        } else {
            PathBuf::from(format!("/tmp/as-{}-{name}.sock", std::process::id()))
        })
    }

    impl Place {
        pub fn address(&self) -> platform::CoreAddress {
            platform::CoreAddress::Socket(self.0.clone())
        }

        /// The socket file goes, as when the core stops.
        pub fn remove(&self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// The fake core served on a socket, with the connections it accepted.
    pub struct Served {
        streams: Arc<Mutex<Vec<UnixStream>>>,
    }

    impl Served {
        /// Ends every accepted connection, as a core that stops does.
        pub fn kill(&mut self) {
            for s in self.streams.lock().unwrap().drain(..) {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
    }

    /// Serves `core` at `place`. The accepting thread lives as long as the test.
    pub fn serve(core: Arc<FakeCore>, place: &Place) -> Served {
        let path = &place.0;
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
}

#[cfg(windows)]
mod served {
    use std::io::{self, BufReader, Read, Write};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use platform::socket::{CoreListener, CoreStream};
    use testkit::core::FakeCore;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
    use tokio::runtime::{Handle, Runtime};
    use tokio::sync::watch;

    /// Where a test's fake core listens: the pipe of a `RONDUN_HOME` of its own.
    pub struct Place(platform::Folders);

    pub fn place(name: &str) -> Place {
        let dir = std::env::temp_dir().join(format!("as-{}-{name}", std::process::id()));
        let mut vars = platform::Vars::from_process().expect("this process's variables");
        vars.rondun_home = Some(dir);
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        folders.create().unwrap();
        Place(folders)
    }

    impl Place {
        pub fn address(&self) -> platform::CoreAddress {
            self.0.core_address().clone()
        }

        /// A pipe leaves no file: it goes with its last handle.
        pub fn remove(&self) {}
    }

    /// The fake core served on the pipe by `platform`'s listener, as the core serves it.
    pub struct Served {
        /// Runs the listener and every connection's reads and writes; kept for the test.
        _runtime: Runtime,
        accepting: tokio::task::JoinHandle<()>,
        stop: watch::Sender<bool>,
        lock: Option<platform::CoreLock>,
    }

    impl Served {
        /// Stops listening and ends every connection, as a core that stops does: each
        /// connection's read ends, its serving thread returns and closes the pipe's handles.
        pub fn kill(&mut self) {
            self.accepting.abort();
            let _ = self.stop.send(true);
            self.lock = None;
        }
    }

    impl Drop for Served {
        fn drop(&mut self) {
            self.kill();
        }
    }

    /// The reading half of a connection, for `FakeCore::serve`, which reads without tokio. It
    /// reads nothing more once the core is stopped.
    struct SyncRead(Handle, ReadHalf<CoreStream>, watch::Receiver<bool>);

    impl Read for SyncRead {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let SyncRead(handle, read, stop) = self;
            handle.block_on(async {
                tokio::select! {
                    n = read.read(buf) => n,
                    _ = stop.wait_for(|stopped| *stopped) => Ok(0),
                }
            })
        }
    }

    /// The writing half of a connection.
    struct SyncWrite(Handle, WriteHalf<CoreStream>);

    impl Write for SyncWrite {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.block_on(self.1.write(buf))
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.block_on(self.1.flush())
        }
    }

    /// Serves `core` at `place` until [`Served::kill`] or the end of the test.
    pub fn serve(core: Arc<FakeCore>, place: &Place) -> Served {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let lock = platform::CoreLock::try_acquire(&place.0)
            .unwrap()
            .expect("the core lock is free");
        // The pipe of a core stopped just before goes with its last handle, closed by its
        // serving threads: wait for it.
        let start = Instant::now();
        let mut listener = loop {
            let _in = runtime.enter();
            match CoreListener::bind(place.0.core_address(), &lock) {
                Ok(l) => break l,
                Err(_) if start.elapsed() < Duration::from_secs(5) => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("bind the pipe: {e}"),
            }
        };
        let handle = runtime.handle().clone();
        let (stop, stopped) = watch::channel(false);
        let accepting = runtime.spawn(async move {
            while let Ok(stream) = listener.accept().await {
                let (read, write) = tokio::io::split(stream);
                let (core, handle, stopped) = (core.clone(), handle.clone(), stopped.clone());
                std::thread::spawn(move || {
                    let read = BufReader::new(SyncRead(handle.clone(), read, stopped));
                    let _ = core.serve(read, SyncWrite(handle, write));
                });
            }
        });
        Served {
            _runtime: runtime,
            accepting,
            stop,
            lock: Some(lock),
        }
    }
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
    let place = place("feed");
    let core = FakeCore::new();
    let _served = serve(core.clone(), &place);
    let (tx, rx) = channel();
    let link = Link::start(Core(place.address()), "app", move |e| {
        let _ = tx.send(e);
    });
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
    place.remove();
}

#[test]
fn a_core_that_restarts_is_reached_again() {
    let place = place("restart");
    let core = FakeCore::new();
    let mut served = serve(core.clone(), &place);
    let (tx, rx) = channel();
    let link = Link::start(Core(place.address()), "app", move |e| {
        let _ = tx.send(e);
    });
    assert!(matches!(next(&rx), LinkEvent::Connected(_)));
    // The core stops: its socket file goes and its connections end.
    place.remove();
    served.kill();
    assert_eq!(next(&rx), LinkEvent::Disconnected);
    assert!(link.send(&get(2, "/v0/local/tools")).is_err());
    let _served = serve(core, &place);
    assert!(matches!(next(&rx), LinkEvent::Connected(_)));
    link.send(&get(3, "/v0/local/tools")).unwrap();
    assert_eq!(answer_to(&rx, 3).status, 200);
    place.remove();
}
