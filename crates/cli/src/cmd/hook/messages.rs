//! The messages others sent to the session, given to its agent at a start, at a prompt, and after
//! a tool on the session's main thread (`adapters::Event::gives_messages`).
//!
//! They wait in the store (`store::Store::take_messages`), put there by the core on a person's
//! machine and by this hook in a cloud sandbox. The hook takes them right before it prints its
//! answer and then notes that it did; what it took and didn't print is given by a later hook, and
//! so is what it printed and couldn't note. The report to the team server, which makes a message
//! shown, goes with the core's next round, which the hook asks for at once ([`Waking`]). Until then
//! another machine may give the message to a session that takes the work over.
//!
//! In a sandbox the hook goes on for some seconds after its answer: the project files, and the
//! request to the team server. A tool that stops a hook drops what it printed (Claude Code's hooks
//! reference: "cancels it and discards its output"). So there the note is the last thing the hook
//! does ([`Unnoted`]), and the report goes with the next event's request. A hook that is stopped
//! leaves the message waiting.
//!
//! A hook also runs for a subagent, which would get a message meant for the session: often after
//! a tool, and in Claude Code at a start, when the subagent compacts. After a tool nothing is
//! given unless the input proves the main thread, and at a start or a prompt nothing is given
//! when it proves a subagent (`rules::message::given_at`). The message waits for the next event.

use super::limits::{Deadline, NOTE_WAIT};
use api::routes::route;
use api::socket::{Hello, SocketRequest};
use api::version::Version;
use local_core::cloud_pair::{Hears, Moment, Pairing};
use local_core::daemon::system_now;
use platform::Folders;
use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};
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

/// The messages a sandbox's hook printed and hasn't noted yet: noted when the hook ends by itself,
/// also when its time is over, and never when the tool stops it.
#[derive(Clone, Default)]
pub struct Unnoted(Arc<Mutex<Option<(Messages, TakenMessages)>>>);

impl Unnoted {
    fn lock(&self) -> MutexGuard<'_, Option<(Messages, TakenMessages)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn keep(&self, messages: Messages, taken: TakenMessages) {
        *self.lock() = Some((messages, taken));
    }

    /// The hook is done: notes them, tried again until its deadline ([`Messages::printed`]).
    pub fn note(&self, deadline: &Deadline) {
        let mut unnoted = self.lock();
        if let Some((messages, taken)) = unnoted.take() {
            deadline.extend_to(Instant::now() + NOTE_WAIT);
            deadline.retry(|| messages.note_last(&taken));
        }
    }

    /// The hook's time is over: one try, unless [`Unnoted::note`] did it.
    pub fn note_now(&self) {
        if let Some((messages, taken)) = self.lock().take() {
            messages.note_last(&taken);
        }
    }
}

/// The messages of one session. Every failure leaves them where they are, for the next event.
#[derive(Clone)]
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

    /// One try of [`Messages::printed`] as the last thing this process does: whether the store has
    /// the note. The store isn't closed. Closing the last connection writes the log back into the
    /// file, which takes longer than the note, and a tool that stops the hook then would drop a
    /// message that is noted. The next hook reads the log, as after any hook that was stopped.
    fn note_last(&self, taken: &TakenMessages) -> bool {
        let Ok(mut store) = Store::open(&self.file) else {
            return false;
        };
        let noted = store.messages_printed(&self.session, &taken.messages, system_now());
        std::mem::forget(store);
        noted.is_ok()
    }

    /// The session's agent sent these notices through the connector: they aren't given back to it.
    /// Noted before anything is taken or asked for. Tried once, because the tool waits: with a busy
    /// store the agent gets its own words back once.
    pub fn sent(&self, notices: &[api::MessageId]) {
        if !notices.is_empty() {
            self.with(|s| s.sent_through_connector(&self.session, notices, system_now()));
        }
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
