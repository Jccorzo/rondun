//! The messages others sent to the session, given to its agent at a start, at a prompt, and after
//! a tool on the session's main thread (`adapters::Event::gives_messages`).
//!
//! They wait in the store (`store::Store::take_messages`), put there by the core on a person's
//! machine and by this hook in a cloud sandbox. The hook takes them right before it prints its
//! answer and notes right after that it did; what it took and didn't print is given by a later
//! hook, and so is what it printed and couldn't note. The report to the team server, which makes
//! a message shown, goes with the core's next round, which the hook asks for at once
//! ([`Waking`]), or in a sandbox with the request after the answer. Until then another machine
//! may give the message to a session that takes the work over.
//!
//! A hook also runs for a subagent, which would get a message meant for the session: often after
//! a tool, and in Claude Code at a start, when the subagent compacts. After a tool nothing is
//! given unless the input proves the main thread, and at a start or a prompt nothing is given
//! when it proves a subagent (`rules::message::given_at`). The message waits for the next event.

use super::limits::Deadline;
use api::routes::route;
use api::socket::{Hello, SocketRequest};
use api::version::Version;
use local_core::cloud_pair::{Hears, Moment, Pairing};
use local_core::daemon::system_now;
use platform::Folders;
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc;
use std::time::Duration;
use store::{Store, TakenMessages};

/// How long the hook waits for the core to take [`Waking`]'s request, at its end.
const WAKE_WAIT: Duration = Duration::from_millis(300);

/// The core is asked to begin its next round, on a thread of its own: the rest of the hook goes on.
/// With no core that answers, the report waits for one.
pub struct Waking(mpsc::Receiver<()>);

impl Waking {
    pub fn start(folders: &Folders) -> Waking {
        let (done, waking) = mpsc::channel();
        let core = folders.core_address().clone();
        std::thread::spawn(move || {
            let _ = ask_for_a_round(&core);
            let _ = done.send(());
        });
        Waking(waking)
    }

    /// Returns when the core has the request, or didn't take it in time.
    pub fn finish(self) {
        let _ = self.0.recv_timeout(WAKE_WAIT);
    }
}

fn ask_for_a_round(core: &platform::CoreAddress) -> std::io::Result<()> {
    let Some(sync) = route("local_sync") else {
        return Ok(());
    };
    let (read, mut write) = platform::socket::connect_blocking(core)?;
    let hello = Hello {
        client_version: Version::this(),
        client: "command".to_owned(),
    };
    let request = SocketRequest {
        id: 1,
        method: sync.method,
        path: sync.path.to_owned(),
        body: None,
    };
    let mut lines = serde_json::to_vec(&hello)?;
    lines.push(b'\n');
    serde_json::to_writer(&mut lines, &request)?;
    lines.push(b'\n');
    write.write_all(&lines)?;
    write.flush()?;
    // Its hello, and the answer: gone before that, the request might not be read. A core that
    // doesn't know the route begins a round all the same, as after every write.
    let mut read = BufReader::new(read);
    for _ in 0..2 {
        read.read_until(b'\n', &mut Vec::new())?;
    }
    Ok(())
}

/// The messages of one session. Every failure leaves them where they are, for the next event.
pub struct Messages {
    file: std::path::PathBuf,
    session: String,
}

impl Messages {
    pub fn of(folders: &Folders, session: &str) -> Messages {
        Messages {
            file: folders.data().join(store::FILE_NAME),
            session: session.to_owned(),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Store) -> store::Result<T>) -> Option<T> {
        f(&mut Store::open(&self.file).ok()?).ok()
    }

    /// Takes what waits, as much as fits after `context` in the tool's answer.
    pub fn take(&self, context: Option<&str>) -> Option<TakenMessages> {
        // An empty line goes between the two.
        let used = context.map_or(0, |c| c.chars().count() + 2);
        let room = adapters::CONTEXT_MAX.saturating_sub(used);
        self.with(|s| s.take_messages(&self.session, room, system_now()))
            .flatten()
    }

    /// The answer with `taken` was printed. This is noted in the store, tried again until the
    /// hook's deadline when the store is busy: a message without the note counts as waiting again
    /// after `rules::message::GIVING_FOR`. So when the store stays busy for longer, or the hook is
    /// stopped between the print and the note, the agent gets the message a second time. That is
    /// better than to note it before the print, which could lose it.
    pub fn printed(&self, taken: &TakenMessages, deadline: &Deadline) {
        deadline.retry(|| {
            self.with(|s| s.messages_printed(&self.session, &taken.messages, system_now()))
                .is_some()
        });
    }

    fn hears(&self) -> Hears {
        let shown = self
            .with(|s| s.reports_due(&self.session, system_now()))
            .unwrap_or_default();
        Hears {
            session: api::SessionId::new(&self.session),
            shown,
        }
    }

    pub fn reports_due(&self) -> bool {
        !self.hears().shown.is_empty()
    }

    /// In a cloud sandbox: sends the queued events with the report of what was given, and keeps
    /// what the session hasn't been shown.
    pub async fn exchange(
        &self,
        pairing: &Pairing,
        url: &str,
        repository: &str,
        repository_name: &str,
        moment: Moment,
    ) {
        let hears = self.hears();
        let listed = pairing
            .send(
                url,
                repository,
                repository_name,
                Some(&hears),
                moment,
                system_now(),
            )
            .await;
        if let Some(listed) = listed {
            self.with(|s| s.save_messages(&self.session, &listed, &hears.shown, system_now()));
        }
    }
}
