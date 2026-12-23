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
    /// The store alone, which never keeps anybody waiting for long.
    Store,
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
            // The titles of its sessions are read from their plans.
            "board" => Work::Files,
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

/// What was asked. Two requests that ask the same are the same work.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Asked {
    method: Method,
    path: String,
    body: String,
}

impl Asked {
    pub fn new(method: Method, path: &str, body: Option<&serde_json::Value>) -> Asked {
        Asked {
            method,
            path: path.to_owned(),
            body: body.map(ToString::to_string).unwrap_or_default(),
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
    /// Until the client hears that a write of files goes on ([`Work::Store`] waits for none).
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

/// How many answers may read files at once. Those whose file doesn't open stay until it does; this
/// many leave threads for the rest of the core.
pub const FILES_AT_ONCE: usize = 64;

/// The answers in work: one per core.
pub struct Works {
    pub waits: Waits,
    running: Mutex<HashMap<Asked, Running>>,
    files: Arc<Semaphore>,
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
        }
    }

    fn running(&self) -> MutexGuard<'_, HashMap<Asked, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `answer` on a thread of its own, off the ones that serve the socket and the hooks, and
    /// waits for it: at most [`Waits::answer`], unless it is long. One that takes longer goes on
    /// without the client. While the same is in work already, this waits for its turn, and is
    /// refused at once when that one takes long itself.
    pub async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        work: Work,
        asked: Asked,
        answer: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Refusal> {
        let done = async {
            let turn = self.turn(asked).await?;
            let place = match work {
                Work::Store => None,
                _ => Some(self.files.clone().try_acquire_owned().map_err(|_| late())?),
            };
            let work = tokio::task::spawn_blocking(move || {
                let _held = (turn, place);
                answer()
            });
            work.await.map_err(|_| Refusal::new(Code::Internal))
        };
        if work.is_long() {
            return done.await;
        }
        tokio::time::timeout(self.waits.answer, done)
            .await
            .unwrap_or_else(|_| Err(late()))
    }

    /// The right to do what was asked: at once, or when the same work ends that is under way.
    async fn turn(self: &Arc<Self>, asked: Asked) -> Result<Turn, Refusal> {
        // A read is asked again and again, and the one before is as good as over. A write asked
        // twice is a second one, and who asked for the first knows that it goes on.
        let patience = match asked.method {
            Method::Get => self.waits.answer,
            _ => self.waits.working,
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
