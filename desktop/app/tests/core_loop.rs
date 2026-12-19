//! The app's loop without a window: testkit's fake core on the core's real connection (a Unix
//! socket, or the named pipe on Windows), the link, the model and the app's own wiring between
//! them.

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use desktop::wire;
use desktop_link::{Core, Link, LinkEvent};
use desktop_model::{AppModel, Msg};
use served::{place, serve};
use testkit::core::{FakeCore, STOPPED};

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

/// The model and the link together: the app's loop without a window. Sessions, claims and a
/// takeover reach the model; an app that quits and starts again finds everything again,
/// because the app keeps nothing.
#[test]
fn the_model_sees_sessions_claims_and_a_takeover_through_the_socket() {
    let place = place("model");
    let core = FakeCore::new();
    let _served = serve(core.clone(), &place);
    let t0 = rules::Millis(api::examples::NOW.0);
    let run = |model: &mut AppModel,
               link: &Link,
               rx: &Receiver<LinkEvent>,
               until: &dyn Fn(&AppModel) -> bool| {
        for _ in 0..200 {
            if until(model) {
                return;
            }
            let event = rx.recv_timeout(Duration::from_secs(10)).expect("an event");
            let msg = wire::msg(event, t0);
            wire::send(link, model.update(msg));
        }
        panic!("the model never got there");
    };
    let start = || {
        let (tx, rx) = channel();
        let link = Link::start(Core(place.address()), "app", move |e| {
            let _ = tx.send(e);
        });
        (link, rx)
    };

    let (link, rx) = start();
    let mut model = AppModel::new(desktop_model::clock::Offset(0));
    run(&mut model, &link, &rx, &|m| {
        m.rows().len() == 6 && m.pending() == 0
    });
    let stopped = model
        .rows()
        .into_iter()
        .find(|r| r.session.as_str() == STOPPED)
        .unwrap();
    assert_eq!(stopped.style.word, "Stopped: usage limit");
    assert_eq!(stopped.claim.as_deref(), Some("paused"));
    assert_eq!(model.needs_you(), 2);

    // Continue with Antigravity.
    wire::send(
        &link,
        model.update(Msg::OpenWork {
            session: stopped.session.clone(),
        }),
    );
    wire::send(&link, model.update(Msg::OpenContinue));
    wire::send(
        &link,
        model.update(Msg::PickTool(rules::session::Agent::Antigravity)),
    );
    wire::send(
        &link,
        model.update(Msg::Continue {
            takeover: api::TakeoverId::new("7a4e0000-0000-4000-8000-0000000000d1"),
            now: t0,
        }),
    );
    run(
        &mut model,
        &link,
        &rx,
        &|m| matches!(&m.screen, desktop_model::app::Screen::Work(w) if matches!(w.cont, desktop_model::work::Continue::Waiting { .. })),
    );
    // Until the new tool starts, the row stays stopped.
    assert_eq!(
        model
            .rows()
            .iter()
            .find(|r| r.session.as_str() == STOPPED)
            .unwrap()
            .style
            .word,
        "Stopped: usage limit"
    );
    core.accept_takeover(
        "7a4e0000-0000-4000-8000-0000000000d1",
        rules::session::Agent::Antigravity,
    );
    run(&mut model, &link, &rx, &|m| {
        matches!(&m.screen, desktop_model::app::Screen::Work(w) if matches!(w.cont, desktop_model::work::Continue::Continued { .. }))
            && m.rows()
                .iter()
                .any(|r| r.session.as_str() == STOPPED && r.style.word == "Continued elsewhere")
    });

    // Quit the app: drop the link and the model. Start again: nothing was lost.
    drop(link);
    drop(model);
    let (link, rx) = start();
    let mut model = AppModel::new(desktop_model::clock::Offset(0));
    run(&mut model, &link, &rx, &|m| {
        m.rows().len() == 7 && m.pending() == 0
    });
    assert!(
        model
            .rows()
            .iter()
            .any(|r| r.tool == "Antigravity" && r.title == "Checkout fails when the cart is empty")
    );
    place.remove();
}
