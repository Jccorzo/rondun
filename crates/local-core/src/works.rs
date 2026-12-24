//! The answers this machine has in work for the clients of the core's socket.
//!
//! An answer may read a file of a repository or a project, and one whose disk or system keeps it
//! waiting (macOS asks the person first whether rondun may read a folder) can't be stopped: its
//! thread stays until the file opens. So the same question is in work once, however often it is
//! asked, and only so many answers read files at a time.

use api::routes::{Matched, Method};
use rules::{Code, Refusal};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, watch};

/// What an answer takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// The store alone, which never keeps anybody waiting for long, or the team server.
    Store,
    /// A board: the store, and files for some ([`crate::local::Part`]). The app asks for all of
    /// them at once.
    Board,
    /// Files too.
    Files,
    /// Git and checkpoints, or two versions of a file, and the team server: as long as they take.
    WithServer,
    /// A big file copied into its project as a stream, as long as it takes.
    PutFile,
}

impl Work {
    /// What the answer to a request takes. A route not named here may read files.
    pub fn of(matched: Option<&Matched<'_>>) -> Work {
        let Some(m) = matched else {
            return Work::Store;
        };
        match m.route.name {
            "local_continue_start"
            | "local_review_start"
            | "local_session_pause_and_save"
            | "local_project_file_resolve" => Work::WithServer,
            "local_project_file_put" => Work::PutFile,
            "board" => Work::Board,
            "local_card_aside"
            | "local_card_back"
            | "local_files_settings"
            | "local_files_settings_change"
            | "local_ledger"
            | "local_loop_dismiss"
            | "local_settings"
            | "local_settings_change"
            | "local_stop_drop"
            | "local_stop_notified"
            | "local_stops"
            | "local_sync"
            | "local_takeover_grade"
            | "local_team_create"
            | "local_transfers" => Work::Store,
            _ if m.route.caller == api::routes::Caller::Local => Work::Files,
            // Writes for a team, which wait in the store, and what only the server knows.
            _ => Work::Store,
        }
    }

    /// Whether the client waits for the answer however long it takes.
    pub fn is_long(self) -> bool {
        matches!(self, Work::WithServer | Work::PutFile)
    }
}

/// Whether a request changes something. Two of the POSTs only ask: what for is in their body.
pub fn is_write(method: Method, matched: Option<&Matched<'_>>) -> bool {
    let asks =
        matched.is_some_and(|m| matches!(m.route.name, "local_repositories_scan" | "plan_poll"));
    method != Method::Get && !asks
}

/// What was asked. Two requests that ask the same are the same work.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Asked {
    method: Method,
    path: String,
    body: String,
    is_write: bool,
}

impl Asked {
    pub fn new(method: Method, path: &str, body: Option<&serde_json::Value>) -> Asked {
        Asked {
            method,
            path: path.to_owned(),
            body: body.map(ToString::to_string).unwrap_or_default(),
            is_write: is_write(method, api::routes::find(method, path).as_ref()),
        }
    }
}

struct Running {
    since: Instant,
    /// Closed when the work ends.
    ended: watch::Receiver<()>,
}

/// How long clients wait.
#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// For an answer that isn't long ([`Work::is_long`]). It goes on without the client then.
    pub answer: Duration,
    /// Until the client hears that a write goes on.
    pub working: Duration,
}

impl Default for Waits {
    fn default() -> Waits {
        Waits {
            answer: Duration::from_secs(30),
            working: Duration::from_secs(3),
        }
    }
}

/// How many answers may read files at once; the others wait for a place. Those whose file doesn't
/// open stay until it does; this many leave threads for the rest of the core.
pub const FILES_AT_ONCE: usize = 64;

/// How many boards are read from the store at once. They take turns there anyway.
const BOARDS_AT_ONCE: usize = 8;

/// The answers in work: one per core.
pub struct Works {
    pub waits: Waits,
    running: Mutex<HashMap<Asked, Running>>,
    files: Arc<Semaphore>,
    boards: Arc<Semaphore>,
}

impl Default for Works {
    fn default() -> Works {
        Works::with_waits(Waits::default())
    }
}

/// One piece of work, in [`Works::running`] until this is dropped.
struct Turn {
    works: Arc<Works>,
    asked: Asked,
    /// Closed after the entry is gone, so whoever waits finds the place free.
    _ends: watch::Sender<()>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.works.running().remove(&self.asked);
    }
}

/// What a client hears when the system keeps an answer waiting.
fn late() -> Refusal {
    Refusal::with_message(
        Code::Unavailable,
        "This takes long: rondun waits for your system. If it asks whether rondun may read a \
         folder or use its sign-in, answer it, then try again.",
    )
}

impl Works {
    pub fn with_waits(waits: Waits) -> Works {
        Works {
            waits,
            running: Mutex::default(),
            files: Arc::new(Semaphore::new(FILES_AT_ONCE)),
            boards: Arc::new(Semaphore::new(BOARDS_AT_ONCE)),
        }
    }

    fn running(&self) -> MutexGuard<'_, HashMap<Asked, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `answer` on a thread of its own, off the ones that serve the socket and the hooks, and
    /// waits for it: at most [`Waits::answer`] from `began` on, unless it is long. One that takes
    /// longer goes on without the client. While the same is in work already, this waits for its
    /// turn, and is refused at once when that one takes long itself. So does one that reads files
    /// wait for a place: only places kept by files that don't open make it late.
    pub async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        work: Work,
        asked: Asked,
        began: Instant,
        answer: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Refusal> {
        let until = tokio::time::Instant::from_std(began + self.waits.answer);
        let begins = async {
            let turn = self.turn(asked).await?;
            let places = match work {
                Work::Store => return Ok((turn, None)),
                Work::Board => &self.boards,
                Work::Files | Work::WithServer | Work::PutFile => &self.files,
            };
            let place = places.clone().acquire_owned().await.map_err(|_| late())?;
            Ok((turn, Some(place)))
        };
        let held = tokio::time::timeout_at(until, begins)
            .await
            .unwrap_or_else(|_| Err(late()))?;
        let done = tokio::task::spawn_blocking(move || {
            let _held = held;
            answer()
        });
        let done = match work.is_long() {
            true => done.await,
            false => tokio::time::timeout_at(until, done)
                .await
                .map_err(|_| late())?,
        };
        done.map_err(|_| Refusal::new(Code::Internal))
    }

    /// The right to do what was asked: at once, or when the same work ends that is under way.
    async fn turn(self: &Arc<Self>, asked: Asked) -> Result<Turn, Refusal> {
        // A read is asked again and again, and the one before is as good as over. A write asked
        // twice is a second one, and who asked for the first knows that it goes on.
        let patience = match asked.is_write {
            false => self.waits.answer,
            true => self.waits.working,
        };
        loop {
            let (since, mut ended) = {
                let mut running = self.running();
                match running.get(&asked) {
                    Some(r) => (r.since, r.ended.clone()),
                    None => {
                        let (ends, ended) = watch::channel(());
                        let since = Instant::now();
                        running.insert(asked.clone(), Running { since, ended });
                        return Ok(Turn {
                            works: self.clone(),
                            asked,
                            _ends: ends,
                        });
                    }
                }
            };
            let left = patience.saturating_sub(since.elapsed());
            if tokio::time::timeout(left, ended.changed()).await.is_err() {
                return Err(late());
            }
        }
    }
}
