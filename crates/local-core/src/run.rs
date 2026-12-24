//! The core's loops: sending and reading for the team, passing over project files, and serving
//! the socket's clients.
//!
//! The sending loop's state is one [`Backoff`] value: a round runs at once when it is due, then
//! every [`api::feed::POLL_EVERY_MS`], later after failures (1 s doubling to 5 minutes), and at
//! once when poked (a client wrote something, or the network came back). Signed out, it looks
//! for a new token at each poll without asking the server; after 426 it waits for a poke.
//!
//! Files are read and written apart from the sending, each project on a thread of its own: a
//! file may take for ever to open (macOS asks the person first, a disk doesn't answer), and then
//! only that project waits.

use crate::backoff::Backoff;
use crate::config::{NotRead, SignIn};
use crate::connections::Connections;
use crate::local::{Local, LocalApi};
use crate::net::Server;
use crate::socket::{Connection, serve};
use crate::sync::{Stop, Sync};
use api::socket::SocketEvent;
use rules::Millis;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, broadcast, watch};

/// Something that hands out client connections: the core's socket or named pipe.
pub trait Accept {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    fn accept(&mut self) -> impl Future<Output = std::io::Result<Self::Stream>> + Send;
}

impl Accept for platform::socket::CoreListener {
    type Stream = platform::socket::CoreStream;
    fn accept(&mut self) -> impl Future<Output = std::io::Result<Self::Stream>> + Send {
        platform::socket::CoreListener::accept(self)
    }
}

/// How the last round ended, for `doctor` and the app. It changes only when a round ends, and
/// each change is sent to [`Core::health`]'s receivers, so a reader waits for a round's end
/// instead of asking again until it sees one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    /// How many rounds have ended since the core started.
    pub rounds: u64,
    /// When the server last answered (this machine's clock).
    pub last_answer: Option<Millis>,
    /// Why the last round stopped, if it did.
    pub stopped: Option<Stop>,
}

/// Where the core finds its server: the address and the machine token, read again whenever the
/// core has none, every [`SIGN_IN_READ_EVERY`], after a 401, and when a sign-in or a sign-out left
/// its mark ([`Core::sign_in_mark`]), which then takes effect at the next ask. `Ok(None)`: no
/// sign-in is stored.
pub type FindServer = Box<dyn Fn() -> Result<Option<Server>, NotRead> + Send + std::marker::Sync>;

/// How often the core reads the stored sign-in again while it has a server.
pub const SIGN_IN_READ_EVERY: Millis = Millis::MINUTE;

/// After the person refused rondun its sign-in, how long until it asks again: each time shows
/// them the system's question. A new sign-in or a sign-out ends the wait.
pub const SIGN_IN_ASK_AGAIN: Millis = Millis::minutes(5);

/// What is known of the stored sign-in, from the last read that had an answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum StoredSignIn {
    /// No read had an answer yet: signed in or not, nobody knows.
    #[default]
    Unknown,
    /// No sign-in is stored.
    Out,
    In {
        token: Option<String>,
    },
}

/// The core's reads of the stored sign-in.
#[derive(Debug, Default)]
struct SignInRead {
    known: StoredSignIn,
    /// When the read that gave `known` started (the core's clock): the answer is that old.
    /// `None`: read it at the next ask.
    at: Option<Millis>,
    /// The last read had no answer. The next one is when its wait is over, whoever asks before.
    unread: Option<Unread>,
    /// The mark of the last change ([`Core::sign_in_mark`]) that this state counts with.
    mark: Option<Vec<u8>>,
    /// The read that hasn't ended: the system may be asking the person whether rondun may have the
    /// sign-in. There is one at a time, so the person never sees two questions.
    reading: Option<Reading>,
}

/// A read without an answer: when it ended, how long until the next one, and why.
#[derive(Debug)]
struct Unread {
    at: Millis,
    wait: Millis,
    why: NotRead,
}

/// Whether `wait` is over since `at`. A clock that was set back in between ends it: the wait gets
/// no longer by that.
fn is_over(at: Millis, wait: Millis, now: Millis) -> bool {
    now < at || now - at >= wait
}

#[derive(Debug)]
struct Reading {
    started: Millis,
    /// Someone asked for a new read after this one started: its answer may be the old sign-in, so
    /// it is thrown away and another read follows.
    outdated: bool,
    answer: mpsc::Receiver<Result<Option<Server>, NotRead>>,
}

/// How long the core waits for a read of the sign-in before it goes on with what it knew.
const SIGN_IN_WAIT: Duration = Duration::from_secs(2);

/// A running core.
pub struct Core<L: Local + LocalApi + 'static> {
    pub local: Arc<L>,
    /// `None` until the machine signs in, and again after the server said "signed out".
    server: Mutex<Option<Server>>,
    find_server: Arc<FindServer>,
    /// The token the server answered 401 to: until another one is found, the core is signed
    /// out and sends nothing.
    refused_token: Mutex<Option<String>>,
    /// When the stored sign-in was last read, and what it said.
    sign_in: Mutex<SignInRead>,
    /// The file whose content changes with each sign-in and sign-out on this machine
    /// (`config::mark_sign_in_change`). Unset in tests that don't need it.
    pub sign_in_mark: std::sync::OnceLock<std::path::PathBuf>,
    pub poke: Arc<Notify>,
    pub events: broadcast::Sender<SocketEvent>,
    /// Projects whose files changed on this machine (a scan, a send or a fetch settled):
    /// every open socket says so to its client.
    pub files_changed: broadcast::Sender<api::ProjectId>,
    pub now: fn() -> Millis,
    /// Set once per round, when it ends: `core.health.borrow()` reads it, `subscribe()` waits
    /// for the next round's end.
    pub health: watch::Sender<Health>,
    /// The socket's own routes, given to each connection.
    pub routes: Option<Arc<crate::local_routes::LocalRoutes>>,
    /// This machine's checkpoints: each round uploads those due (`crate::transfer`). Unset in
    /// tests that don't need it.
    pub shelf: std::sync::OnceLock<checkpoint::Shelf>,
    /// Project files (plan 07, 5): each round runs one pass per followed project. Unset in tests
    /// that don't need it.
    pub files: std::sync::OnceLock<FilesCtx>,
    /// The teams whose cloud ended (402): what this machine has for them waits, team by team
    /// (`crate::cloud_wait`).
    pub cloud_waits: Arc<crate::cloud_wait::CloudWaits>,
    /// The answers in work for the socket's clients.
    pub works: Arc<crate::works::Works>,
    /// The person's live feed, held open while a desktop app is connected
    /// ([`Core::me_feed_loop`]).
    pub me_feed: Arc<crate::me_feed::MeFeed>,
}

/// What the core's passes over project files use: their own connections to the store, one held
/// for a whole pass (a pass waits on the network with it), and this machine's folders.
pub struct FilesCtx {
    stores: Connections,
    pub folders: platform::Folders,
    /// The projects whose pass hasn't ended. A project has one pass at a time.
    passes: Arc<Mutex<HashMap<String, Pass>>>,
    /// How long a round waits for one project's pass before it goes on with the next.
    wait: Duration,
    /// When local history was last pruned (5.8): at start, then once a day.
    pruned: Mutex<Option<std::time::Instant>>,
    /// Where a line about a project's passes goes: the core's standard error (its log).
    log: Box<dyn Fn(&str) + Send + std::marker::Sync>,
}

impl FilesCtx {
    pub fn new(store: store::Store, folders: platform::Folders) -> FilesCtx {
        FilesCtx {
            stores: Connections::new(store, Duration::ZERO),
            folders,
            passes: Arc::default(),
            wait: FILES_PASS_WAIT,
            pruned: Mutex::new(None),
            log: Box::new(|line| eprintln!("{line}")),
        }
    }

    /// The same, waiting this long for one project's files (tests).
    pub fn waiting_at_most(mut self, wait: Duration) -> FilesCtx {
        self.wait = wait;
        self
    }

    /// A connection for one piece of work. `None`, with a line in the log, when the store can't be
    /// opened: the next round tries again.
    fn store(&self) -> Option<crate::connections::Lent<'_>> {
        let taken = self.stores.take();
        if let Err(e) = &taken {
            (self.log)(&format!("rondun core: files: {e}"));
        }
        taken.ok()
    }

    fn passes(&self) -> MutexGuard<'_, HashMap<String, Pass>> {
        self.passes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts a project's pass; `None` while its last one hasn't ended.
    fn start(&self, project: &str) -> Option<Passing> {
        match self.passes().entry(project.to_owned()) {
            Entry::Occupied(_) => None,
            Entry::Vacant(free) => {
                free.insert(Pass::OnTime);
                Some(Passing {
                    all: self.passes.clone(),
                    project: project.to_owned(),
                })
            }
        }
    }

    /// The same, with its log lines going to `log` (tests).
    pub fn logging_to(
        mut self,
        log: impl Fn(&str) + Send + std::marker::Sync + 'static,
    ) -> FilesCtx {
        self.log = Box::new(log);
        self
    }
}

/// Where a project's pass is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pass {
    OnTime,
    /// The round went on without it.
    Late,
}

/// A pass that hasn't ended; dropped when it has, however it ended.
struct Passing {
    all: Arc<Mutex<HashMap<String, Pass>>>,
    project: String,
}

impl Drop for Passing {
    fn drop(&mut self) {
        let mut all = self.all.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(&self.project);
    }
}

/// How long one project's pass may start new work.
const FILES_PASS_BUDGET: Duration = Duration::from_secs(20);

/// How long a round waits for one project's pass. A pass that takes longer goes on beside the
/// next ones.
const FILES_PASS_WAIT: Duration = Duration::from_secs(10);

/// How long a stopped core lets the round over project files go on.
const FILES_STOP_WAIT: Duration = Duration::from_secs(3);

impl<L: Local + LocalApi + 'static> Core<L> {
    pub fn new(local: Arc<L>, find_server: FindServer, now: fn() -> Millis) -> Arc<Core<L>> {
        Core::serving(local, find_server, now, None)
    }

    /// A core whose socket also answers its own routes (`/v0/local/…`).
    pub fn serving(
        local: Arc<L>,
        find_server: FindServer,
        now: fn() -> Millis,
        routes: Option<Arc<crate::local_routes::LocalRoutes>>,
    ) -> Arc<Core<L>> {
        Arc::new(Core {
            routes,
            local,
            server: Mutex::new(None),
            find_server: Arc::new(find_server),
            refused_token: Mutex::new(None),
            sign_in: Mutex::new(SignInRead::default()),
            sign_in_mark: std::sync::OnceLock::new(),
            poke: Arc::new(Notify::new()),
            events: broadcast::channel(256).0,
            files_changed: broadcast::channel(256).0,
            now,
            health: watch::Sender::new(Health::default()),
            shelf: std::sync::OnceLock::new(),
            files: std::sync::OnceLock::new(),
            cloud_waits: Arc::default(),
            works: Arc::default(),
            me_feed: crate::me_feed::MeFeed::new(),
        })
    }

    /// The server to talk to, if this machine is signed in ([`Core::sign_in`]).
    pub fn server(&self) -> Option<Server> {
        match self.sign_in() {
            SignIn::In(server) => Some(server),
            _ => None,
        }
    }

    /// Whether this machine is signed in. The stored sign-in is read again when there is none, every
    /// [`SIGN_IN_READ_EVERY`], after a 401 ([`Core::told_signed_out`]), and when another process
    /// changed it ([`Core::sign_in_mark`]): another address or token replaces the one in use. A
    /// token the server refused counts as none.
    ///
    /// A sign-out (no sign-in stored) or a sign-in with another token empties what this machine
    /// keeps of the person: who they are and the list of their teams (`Local::forget_person`).
    ///
    /// The read is on a thread of its own. While it hasn't ended, and when it had no answer (the
    /// person refused it, it failed), the server stays what it was: only a read that found no
    /// sign-in is a sign-out.
    pub fn sign_in(&self) -> SignIn {
        let mut server = self.server.lock().expect("server lock");
        let mut read = self.sign_in.lock().expect("sign-in lock");
        self.look_at_mark(&mut read);
        self.read_again_when_due(&mut server, &mut read);
        if let Some(server) = &*server {
            return SignIn::In(server.clone());
        }
        // A read under way or without an answer may be about a new sign-in: what an earlier one
        // found is no answer to this one.
        if read.reading.is_some() {
            return SignIn::Waiting;
        }
        match (&read.unread, &read.known) {
            (Some(unread), _) => SignIn::Unreadable(unread.why.clone()),
            (None, StoredSignIn::In { .. }) => SignIn::Ended,
            (None, StoredSignIn::Unknown) => SignIn::Waiting,
            (None, StoredSignIn::Out) => SignIn::Out,
        }
    }

    /// Another process stored a sign-in or took it away since the last look: what was read, or
    /// refused, is about the one before. One change is one new read, so the person isn't asked
    /// more often than they sign in.
    fn look_at_mark(&self, read: &mut SignInRead) {
        let Some(file) = self.sign_in_mark.get() else {
            return;
        };
        let mark = match std::fs::read(file) {
            Ok(mark) => Some(mark),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            // It can't be looked at now: that is no news.
            Err(_) => return,
        };
        if mark == read.mark {
            return;
        }
        read.mark = mark;
        read.at = None;
        read.unread = None;
        if let Some(reading) = &mut read.reading {
            reading.outdated = true;
        }
    }

    fn read_again_when_due(&self, server: &mut Option<Server>, read: &mut SignInRead) {
        let now = (self.now)();
        let due = match &read.unread {
            Some(unread) => is_over(unread.at, unread.wait, now),
            None => {
                server.is_none()
                    || read
                        .at
                        .is_none_or(|at| is_over(at, SIGN_IN_READ_EVERY, now))
            }
        };
        if !due {
            return;
        }
        let Some((started, answer)) = self.sign_in_answer(read, now) else {
            return;
        };
        let found = match answer {
            Ok(found) => found,
            Err(why) => {
                let wait = match why {
                    NotRead::Refused(_) => SIGN_IN_ASK_AGAIN,
                    NotRead::Failed(_) => SIGN_IN_READ_EVERY,
                };
                read.unread = Some(Unread { at: now, wait, why });
                return;
            }
        };
        read.unread = None;
        read.at = Some(started);
        let stored = match &found {
            Some(s) => StoredSignIn::In {
                token: s.token().map(str::to_owned),
            },
            None => StoredSignIn::Out,
        };
        let changed = match &read.known {
            // The first answer: only a sign-out is news (the person's teams may still be kept).
            StoredSignIn::Unknown => stored == StoredSignIn::Out,
            before => *before != stored,
        };
        read.known = stored;
        if changed {
            // Nothing kept is fine: the list is read again from the server when shown.
            let _ = self.local.forget_person();
        }
        let refused = self.refused_token.lock().expect("token lock").clone();
        let found = found.filter(|s| refused.is_none() || s.token() != refused.as_deref());
        let same = match (&*server, &found) {
            (Some(a), Some(b)) => a.base() == b.base() && a.token() == b.token(),
            (None, None) => true,
            _ => false,
        };
        if !same {
            *server = found;
        }
    }

    /// The answer of the read under way, or of a new one, and when that read started. `None`: it
    /// hasn't ended. A new read is waited for a moment; one that hasn't ended by then is looked at
    /// again at the next ask.
    fn sign_in_answer(
        &self,
        read: &mut SignInRead,
        now: Millis,
    ) -> Option<(Millis, Result<Option<Server>, NotRead>)> {
        loop {
            let (reading, wait) = match read.reading.take() {
                Some(reading) => (reading, Duration::ZERO),
                None => {
                    let (tell, answer) = mpsc::channel();
                    let find = self.find_server.clone();
                    std::thread::spawn(move || {
                        let _ = tell.send(find());
                    });
                    let reading = Reading {
                        started: now,
                        outdated: false,
                        answer,
                    };
                    (reading, SIGN_IN_WAIT)
                }
            };
            let answer = match reading.answer.recv_timeout(wait) {
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    read.reading = Some(reading);
                    return None;
                }
                // The thread is gone without an answer.
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(NotRead::Failed(
                    "the read of the sign-in ended early".into(),
                )),
                Ok(answer) => answer,
            };
            if !reading.outdated {
                return Some((reading.started, answer));
            }
        }
    }

    /// The server answered 401 somewhere (the socket, a pass over files): the stored sign-in is
    /// read again at the next ask, by a read that starts after now. With no server in use nothing
    /// was refused, and a read under way is as good as a new one.
    pub fn told_signed_out(&self) {
        let server = self.server.lock().expect("server lock");
        let mut read = self.sign_in.lock().expect("sign-in lock");
        read.at = None;
        if server.is_some()
            && let Some(reading) = &mut read.reading
        {
            reading.outdated = true;
        }
    }

    /// One round, with its effect on the wait and the health.
    pub async fn round(&self, backoff: &mut Backoff) -> Option<Stop> {
        let sign_in = self.sign_in();
        let server = match sign_in.server() {
            Ok(server) => server.clone(),
            Err(why) => {
                if matches!(sign_in, SignIn::Out) {
                    // A repository seen for the first time stays on this machine.
                    let _ = crate::homes::place_signed_out(self.local.as_ref());
                }
                let stop = match why.code {
                    rules::Code::SignedOut => Stop::SignedOut,
                    _ => Stop::NoAnswer(why.message),
                };
                self.health.send_modify(|h| {
                    h.rounds += 1;
                    h.stopped = Some(stop.clone());
                });
                return Some(stop);
            }
        };
        let now = (self.now)();
        // New repositories and moves first, so a join to the workspace started here is sent in
        // the same round.
        let homes = crate::homes::pass(self.local.as_ref(), &server, &self.cloud_waits, now).await;
        let mut result = match homes {
            Err(stop) => Err(stop),
            Ok(_) => {
                Sync::new(self.local.clone(), server.clone())
                    .waiting(self.cloud_waits.clone(), now)
                    .round()
                    .await
            }
        };
        // After the outbox, so a checkpoint never reaches the server before the session's
        // events saved before it.
        if let (Ok(_), Some(shelf)) = (&result, self.shelf.get())
            && let Err(stop) = crate::transfer::pass_waiting(
                self.local.as_ref(),
                &server,
                shelf,
                (self.now)(),
                &self.cloud_waits,
            )
            .await
        {
            result = Err(stop);
        }
        if matches!(result, Err(Stop::SignedOut)) {
            // The token is no longer good: wait for the next sign-in's.
            *self.refused_token.lock().expect("token lock") = server.token().map(str::to_owned);
            *self.server.lock().expect("server lock") = None;
        }
        match result {
            Ok(round) => {
                backoff.reached();
                for e in round.events {
                    // Nobody listening is fine.
                    let _ = self.events.send(e);
                }
                self.health.send_modify(|h| {
                    h.rounds += 1;
                    h.last_answer = Some(now);
                    h.stopped = None;
                });
                None
            }
            Err(stop) => {
                // Signed out, asking again changes nothing until a new token: no wait grows.
                if !matches!(stop, Stop::SignedOut) {
                    backoff.failed(now);
                }
                self.health.send_modify(|h| {
                    h.rounds += 1;
                    if !matches!(stop, Stop::NoAnswer(_)) {
                        h.last_answer = Some(now);
                    }
                    h.stopped = Some(stop.clone());
                });
                Some(stop)
            }
        }
    }

    /// A team can have projects even when this computer has no repositories or projects.
    async fn discover_projects(
        &self,
        ctx: &FilesCtx,
        store: &mut store::Store,
        server: &Server,
    ) -> std::collections::HashMap<String, api::project::Projects> {
        use crate::net::Reply;
        use api::requests::One;
        let mut lists = std::collections::HashMap::new();
        let now = (self.now)();
        let cached = store.cached_teams(now).unwrap_or_default();
        let teams: Vec<String> =
            if cached.is_empty() || cached.iter().any(|t| now - t.updated_at >= Millis::MINUTE) {
                match crate::homes::me(self.local.as_ref(), server).await {
                    Ok(Some(me)) => me
                        .teams
                        .into_iter()
                        .map(|t| t.id.as_str().to_owned())
                        .collect(),
                    Err(Stop::SignedOut) => {
                        self.told_signed_out();
                        return lists;
                    }
                    _ => return lists,
                }
            } else {
                cached.into_iter().map(|t| t.id).collect()
            };
        for team in teams {
            let reply: Reply<One<api::project::Projects>> = server
                .route::<(), _>("projects", &[&team], None, None)
                .await;
            let Reply::Done { answer, .. } = reply else {
                continue;
            };
            for view in &answer.view.projects {
                if view.team.as_str() != team
                    || view.state.known() != Some(rules::project::ProjectState::Active)
                {
                    continue;
                }
                // Before the project is added: one of this machine may be it, in its folder.
                match crate::files::left::place(store, &ctx.folders, view) {
                    Ok(changed) => {
                        for id in changed {
                            let _ = self.files_changed.send(api::ProjectId::new(id));
                        }
                    }
                    Err(e) => {
                        (ctx.log)(&format!(
                            "rondun core: could not use the team's project {}: {}",
                            view.id.as_str(),
                            e.refusal().message
                        ));
                        continue;
                    }
                }
                let in_use = |name: &str| crate::files::still_holds(&ctx.folders, name);
                match store.discover_project(view, &in_use, now) {
                    Ok(true) => {
                        let _ = self.files_changed.send(view.id.clone());
                    }
                    Ok(false) => {}
                    Err(e) => (ctx.log)(&format!(
                        "rondun core: could not add project {}: {e}",
                        view.id.as_str()
                    )),
                }
            }
            lists.insert(team, answer.view);
        }
        lists
    }

    /// One pass over each followed project's files, signed in or not: a project of this
    /// machine is scanned all the same. Each project whose files moved is said on the socket.
    /// A project whose pass takes long doesn't hold up the next one; it is left out of the
    /// rounds until that pass ends.
    pub async fn files_round(self: &Arc<Self>) {
        let Some(ctx) = self.files.get() else {
            return;
        };
        let server = self.server();
        let (projects, lists) = {
            let Some(mut store) = ctx.store() else {
                return;
            };
            match crate::files::identity::settle(&mut store, &ctx.folders) {
                Ok(changed) => {
                    for id in changed {
                        let _ = self.files_changed.send(api::ProjectId::new(id));
                    }
                }
                Err(e) => (ctx.log)(&format!(
                    "rondun core: could not bring two projects of one repository together: {}",
                    e.refusal().message
                )),
            }
            let lists = match &server {
                Some(server) => self.discover_projects(ctx, &mut store, server).await,
                None => Default::default(),
            };
            match crate::files::left::come_again(&mut store, &ctx.folders) {
                Ok(again) => {
                    for id in again {
                        let _ = self.files_changed.send(api::ProjectId::new(id));
                    }
                }
                Err(e) => (ctx.log)(&format!(
                    "rondun core: could not look into the folders of projects that are gone: {}",
                    e.refusal().message
                )),
            }
            let Ok(projects) = store.projects() else {
                return;
            };
            (projects, Arc::new(lists))
        };
        for p in projects
            .into_iter()
            .filter(|p| p.follow == rules::project::Follow::On)
        {
            let Some(passing) = ctx.start(&p.id) else {
                continue;
            };
            let (id, name) = (p.id.clone(), p.name.clone());
            let (core, server, lists) = (self.clone(), server.clone(), lists.clone());
            let runtime = tokio::runtime::Handle::current();
            let pass = tokio::task::spawn_blocking(move || {
                let _passing = passing;
                runtime.block_on(core.project_pass(p, server.as_ref(), &lists));
            });
            if tokio::time::timeout(ctx.wait, pass).await.is_err()
                && let Some(pass) = ctx.passes().get_mut(&id)
            {
                *pass = Pass::Late;
                (ctx.log)(&format!(
                    "rondun core: files: project {name} ({id}) takes long: a file may not open; \
                     the others go on"
                ));
            }
        }
        // A pass that hasn't ended may be about to use a blob: another day.
        if !ctx.passes().is_empty() {
            return;
        }
        let due = {
            let mut last = ctx.pruned.lock().unwrap_or_else(|e| e.into_inner());
            let due = last.is_none_or(|at| at.elapsed() >= Duration::from_secs(86_400));
            if due {
                *last = Some(std::time::Instant::now());
            }
            due
        };
        if due
            && let Some(mut store) = ctx.store()
            && let Ok(freed) = store.prune_file_history((self.now)())
        {
            let blobs = crate::files::blobs::Blobs::new(&ctx.folders);
            for sha in freed {
                let _ = blobs.remove(&sha);
            }
        }
    }

    /// One project's pass: its mirrors in this machine's checkouts, and its files with the
    /// server's.
    async fn project_pass(
        &self,
        p: store::ProjectRow,
        server: Option<&Server>,
        lists: &HashMap<String, api::project::Projects>,
    ) {
        let Some(ctx) = self.files.get() else {
            return;
        };
        let Some(mut store) = ctx.store() else {
            return;
        };
        let pre_mirror =
            crate::files::mirror::sync_project_mirrors(&mut store, &ctx.folders, &p.id).ok();
        let mut options = crate::files::PassOptions::core(FILES_PASS_BUDGET);
        let team = p.team_id.as_deref().map(api::TeamId::new);
        if let Some(team) = &team
            && !self.cloud_waits.may_send(team, (self.now)())
        {
            // The team's cloud ended: its files are read, not sent, until it is on again.
            options.push = false;
        }
        let list = match &p.team_id {
            Some(team) => lists.get(team),
            // Only here: a team may have it all the same.
            None => lists
                .values()
                .find(|l| l.projects.iter().any(|v| v.id.as_str() == p.id)),
        };
        let r = crate::files::sync::pass_with_list(
            &mut store,
            &ctx.folders,
            &p.id,
            server,
            &options,
            list,
        )
        .await;
        if r.cut_short {
            // The core is going. The next one goes on from what is recorded.
            return;
        }
        if let (Some(team), Some(why)) = (&team, &r.stopped)
            && why.code == rules::Code::CloudEnded
        {
            self.cloud_waits
                .ended(team, api::ErrorBody::from_refusal(why, None), (self.now)());
        } else if let Some(team) = &team
            && options.push
            && r.sent > 0
        {
            self.cloud_waits.ended_wait(team);
        }
        if r.stopped.as_ref().map(|s| s.code) == Some(rules::Code::SignedOut) {
            self.told_signed_out();
        }
        if r.fetched + r.conflicts > 0 || pre_mirror.is_some_and(|m| m.canonical_changed > 0) {
            let _ = crate::files::mirror::sync_project_mirrors(&mut store, &ctx.folders, &p.id);
        }
        // Said once when a project stops on an error, and once when it runs again; not at
        // every pass while it stays stopped.
        let after = store.project(&p.id).ok().and_then(|now| now.stopped);
        match &r.failed {
            Some(f) if after != p.stopped || after.is_none() => {
                let at = f
                    .path
                    .as_deref()
                    .map(|a| format!(" at {a}"))
                    .unwrap_or_default();
                (ctx.log)(&format!(
                    "rondun core: files: project {} ({}) stopped{at}: {} ({})",
                    p.name,
                    p.id,
                    f.why.message,
                    rules::ClosedList::as_str(f.why.code)
                ));
            }
            None if p.stopped.is_some() && after.is_none() => {
                (ctx.log)(&format!(
                    "rondun core: files: project {} ({}) runs again",
                    p.name, p.id
                ));
            }
            _ => {}
        }
        if ctx.passes().get(&p.id) == Some(&Pass::Late) {
            (ctx.log)(&format!(
                "rondun core: files: project {} ({}) goes on",
                p.name, p.id
            ));
        }
        let cleared = r.failed.is_none()
            && crate::files::left::clear(&mut store, &ctx.folders, &p.id).unwrap_or(false);
        if p.stopped != after || cleared {
            let _ = self.files_changed.send(api::ProjectId::new(&p.id));
        }
        if r.changed + r.sent + r.fetched + r.conflicts + r.held_back > 0 {
            // Nobody listening is fine.
            let _ = self.files_changed.send(api::ProjectId::new(&p.id));
        }
    }

    /// Sends and reads until `stop` resolves, and passes over project files after each round,
    /// beside it: the next round doesn't wait for them.
    pub async fn sync_loop(self: Arc<Self>, stop: impl Future<Output = ()>) {
        let round_over = Notify::new();
        let (stopping, stopped) = watch::channel(false);
        let send = async {
            self.send_loop(&round_over, stop).await;
            let _ = stopping.send(true);
        };
        tokio::join!(send, self.files_loop(&round_over, stopped));
    }

    /// A round over project files after each round of [`Core::send_loop`], or after several
    /// when it takes longer, until `stop`.
    async fn files_loop(self: &Arc<Self>, round_over: &Notify, mut stop: watch::Receiver<bool>) {
        let stop = async {
            let _ = stop.wait_for(|s| *s).await;
        };
        tokio::pin!(stop);
        loop {
            tokio::select! {
                () = &mut stop => return,
                () = round_over.notified() => {}
            }
            let round = self.files_round();
            tokio::pin!(round);
            tokio::select! {
                () = &mut round => {}
                () = &mut stop => {
                    let _ = tokio::time::timeout(FILES_STOP_WAIT, round).await;
                    return;
                }
            }
        }
    }

    /// Signed out, it looks for a new token at each poll, which costs no request; after 426 it
    /// waits for a poke (a new version restarts it).
    async fn send_loop(self: &Arc<Self>, round_over: &Notify, stop: impl Future<Output = ()>) {
        tokio::pin!(stop);
        let mut backoff = Backoff::default();
        loop {
            let now = (self.now)();
            let mut only_poke = false;
            if backoff.due(now)
                && let Some(Stop::UpdateRequired(_)) = self.round(&mut backoff).await
            {
                only_poke = true;
            }
            if !only_poke {
                round_over.notify_one();
            }
            let poll = Duration::from_millis(api::feed::POLL_EVERY_MS as u64);
            let wait = backoff
                .next_at()
                .map(|at| Duration::from_millis((at - (self.now)()).0.max(0) as u64))
                .map_or(poll, |w| w.max(poll));
            tokio::select! {
                () = &mut stop => return,
                () = self.poke.notified() => backoff.reached(),
                () = tokio::time::sleep(wait), if !only_poke => {}
            }
        }
    }

    /// Holds the person's live feed open while a desktop app is connected, until `stop`
    /// resolves (`crate::me_feed`).
    pub async fn me_feed_loop(self: Arc<Self>, stop: impl Future<Output = ()>) {
        let feed = self.me_feed.clone();
        crate::me_feed::run(feed, self, stop).await;
    }

    /// Serves clients until `stop` resolves; each connection runs on its own.
    pub async fn serve_loop<A: Accept>(
        self: Arc<Self>,
        mut listener: A,
        stop: impl Future<Output = ()>,
    ) {
        tokio::pin!(stop);
        loop {
            tokio::select! {
                () = &mut stop => return,
                conn = listener.accept() => {
                    let Ok(stream) = conn else { continue };
                    let c = Connection {
                        api: self.local.clone(),
                        server: None,
                        source: Some(self.clone()),
                        events: self.events.subscribe(),
                        now: self.now,
                        poke: Some(self.poke.clone()),
                        routes: self.routes.clone(),
                        files: Some(self.files_changed.subscribe()),
                        me: Some(self.me_feed.clone()),
                        works: self.works.clone(),
                    };
                    tokio::spawn(async move {
                        let _ = serve(stream, c).await;
                    });
                }
            }
        }
    }
}

impl<L: Local + LocalApi + 'static> crate::socket::ServerSource for Core<L> {
    fn sign_in(&self) -> SignIn {
        Core::sign_in(self)
    }

    fn signed_out(&self) {
        self.told_signed_out();
    }
}
