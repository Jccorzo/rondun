//! Serves testkit's demo core on a Unix socket, for trying the app without the real core:
//!
//! ```sh
//! cargo run -p desktop-link --example fake_core -- /tmp/agent-sync-demo.sock
//! AGENT_SYNC_CORE_SOCKET=/tmp/agent-sync-demo.sock cargo desktop-run
//! ```
//!
//! A takeover the app offers is accepted five seconds later, as if Antigravity had started.
//! After twenty seconds the working Claude Code session stops at its usage limit.

#[cfg(unix)]
fn main() {
    use std::io::BufReader;
    use std::os::unix::net::UnixListener;
    use std::time::Duration;

    use rules::session::{Agent, PauseReason};
    use rules::words::SessionWord;
    use testkit::core::FakeCore;

    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: fake_core <socket path>");
        std::process::exit(2);
    };
    let core = FakeCore::demo(api::examples::NOW);
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).expect("bind the socket");
    println!("demo core on {path}");

    let story = core.clone();
    std::thread::spawn(move || {
        let mut ticks = 0u32;
        let mut seen = 0;
        loop {
            std::thread::sleep(Duration::from_secs(5));
            ticks += 1;
            let requests = story.requests();
            for r in &requests[seen..] {
                println!("{:?} {}", r.method, r.path);
            }
            seen = requests.len();
            for id in story.offered() {
                story.accept_takeover(&id, Agent::Antigravity);
                println!("takeover {id} accepted");
            }
            if ticks == 4 {
                let working = story
                    .board()
                    .sessions
                    .iter()
                    .find(|s| {
                        s.agent.known() == Some(Agent::ClaudeCode)
                            && s.word.known() == Some(SessionWord::Working)
                    })
                    .map(|s| s.id.as_str().to_owned());
                if let Some(id) = working {
                    story.set_word(&id, SessionWord::Stopped, Some(PauseReason::RateLimit));
                    println!("session {id} stopped");
                }
            }
        }
    });

    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let core = core.clone();
        std::thread::spawn(move || {
            let read = BufReader::new(stream.try_clone().expect("clone the stream"));
            let _ = core.serve(read, stream);
        });
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!(
        "the demo core serves a Unix socket; on Windows the app's named pipe is not built yet"
    );
}
