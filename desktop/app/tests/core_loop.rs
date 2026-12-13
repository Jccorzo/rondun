//! The app's loop without a window: testkit's fake core on a real socket, the link, the model
//! and the app's own wiring between them.
#![cfg(unix)]

use std::io::BufReader;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use desktop::wire;
use desktop_link::{Core, Link, LinkEvent};
use desktop_model::{AppModel, Msg};
use testkit::core::{FakeCore, STOPPED};

/// A socket path short enough for `sun_path` (104 bytes on macOS).
fn socket_path(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("as-{}-{name}.sock", std::process::id()));
    if p.as_os_str().len() < 100 {
        p
    } else {
        PathBuf::from(format!("/tmp/as-{}-{name}.sock", std::process::id()))
    }
}

/// Serves `core` on `path`; the accepting thread lives as long as the test.
fn serve(core: Arc<FakeCore>, path: &PathBuf) {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).expect("bind the socket");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let core = core.clone();
            std::thread::spawn(move || {
                let read = BufReader::new(stream.try_clone().unwrap());
                let _ = core.serve(read, stream);
            });
        }
    });
}

/// The model and the link together: the app's loop without a window. Sessions, claims and a
/// takeover reach the model; an app that quits and starts again finds everything again,
/// because the app keeps nothing.
#[test]
fn the_model_sees_sessions_claims_and_a_takeover_through_the_socket() {
    let path = socket_path("model");
    let core = FakeCore::new();
    serve(core.clone(), &path);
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
        let link = Link::start(
            Core(platform::CoreAddress::Socket(path.clone())),
            "app",
            move |e| {
                let _ = tx.send(e);
            },
        );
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
    let _ = std::fs::remove_file(&path);
}
