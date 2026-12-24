//! The core's two loops: sending and reading for the team, and serving the socket's clients.
//!
//! The sending loop's state is one [`Backoff`] value: a round runs at once when it is due, then
//! every [`api::feed::POLL_EVERY_MS`], later after failures (1 s doubling to 5 minutes), and at
//! once when poked (a client wrote something, or the network came back). Signed out, it looks
//! for a new token at each poll without asking the server; after 426 it waits for a poke.

use crate::backoff::Backoff;
use crate::local::{Local, LocalApi};
use crate::net::Server;
use crate::socket::{Connection, serve};
use crate::sync::{Stop, Sync};
use api::socket::SocketEvent;
use rules::Millis;
use std::future::Future;
use std::sync::{Arc, Mutex};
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
/// core has none, every [`SIGN_IN_READ_EVERY`], and after a 401, so a sign-in, a sign-out or a
/// sign-in as another person while it runs takes effect within a minute.
pub type FindServer = Box<dyn Fn() -> Option<Server> + Send + std::marker::Sync>;

/// How often the core reads the stored sign-in again while it has a server.
pub const SIGN_IN_READ_EVERY: Millis = Millis::MINUTE;

/// What the core last read of the stored sign-in.
#[derive(Clone, Debug, Default)]
struct SignInRead {
    /// When it was read (the core's clock); `None`: read it at the next ask.
    at: Option<Millis>,
    /// The token found, `None` when no sign-in was stored. `None` before the first read.
    token: Option<Option<String>>,
}

/// A running core.
pub struct Core<L: Local + LocalApi + 'static> {
    pub local: Arc<L>,
    /// `None` until the machine signs in, and again after the server said "signed out".
    server: Mutex<Option<Server>>,
    find_server: FindServer,
    /// The token the server answered 401 to: until another one is found, the core is signed
    /// out and sends nothing.
    refused_token: Mutex<Option<String>>,
    /// When the stored sign-in was last read, and what it said.
    sign_in: Mutex<SignInRead>,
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
    /// The person's live feed, held open while a desktop app is connected
    /// ([`Core::me_feed_loop`]).
    pub me_feed: Arc<crate::me_feed::MeFeed>,
}

/// What the core's passes over project files use: their own connection to the store, held
/// for a whole pass (a pass waits on the network with it), and this machine's folders.
pub struct FilesCtx {
    pub store: tokio::sync::Mutex<store::Store>,
    pub folders: platform::Folders,
    /// When local history was last pruned (5.8): at start, then once a day.
    pruned: Mutex<Option<std::time::Instant>>,
    /// Where a line about a project's passes goes: the core's standard error (its log).
    log: Box<dyn Fn(&str) + Send + std::marker::Sync>,
}

impl FilesCtx {
    pub fn new(store: store::Store, folders: platform::Folders) -> FilesCtx {
        FilesCtx {
            store: tokio::sync::Mutex::new(store),
            folders,
            pruned: Mutex::new(None),
            log: Box::new(|line| eprintln!("{line}")),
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

/// How long one project's pass may start new work.
const FILES_PASS_BUDGET: Duration = Duration::from_secs(20);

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
            find_server,
            refused_token: Mutex::new(None),
            sign_in: Mutex::new(SignInRead::default()),
            poke: Arc::new(Notify::new()),
            events: broadcast::channel(256).0,
            files_changed: broadcast::channel(256).0,
            now,
            health: watch::Sender::new(Health::default()),
            shelf: std::sync::OnceLock::new(),
            files: std::sync::OnceLock::new(),
            cloud_waits: Arc::default(),
            me_feed: crate::me_feed::MeFeed::new(),
        })
    }

    /// The server to talk to. The stored sign-in is read again when there is none, every
    /// [`SIGN_IN_READ_EVERY`], and after a 401 ([`Core::told_signed_out`]): another address or
    /// token replaces the one in use. A token the server refused counts as none.
    ///
    /// A sign-out (no sign-in stored) or a sign-in with another token empties what this machine
    /// keeps of the person: who they are and the list of their teams (`Local::forget_person`).
    pub fn server(&self) -> Option<Server> {
        let now = (self.now)();
        let mut server = self.server.lock().expect("server lock");
        let mut read = self.sign_in.lock().expect("sign-in lock");
        let due = server.is_none()
            || read
                .at
                .is_none_or(|at| now < at || now - at >= SIGN_IN_READ_EVERY);
        if !due {
            return server.clone();
        }
        read.at = Some(now);
        let found = (self.find_server)();
        let token = found.as_ref().and_then(|s| s.token().map(str::to_owned));
        let changed = match &read.token {
            // The first read: only a sign-out is news (the person's teams may still be kept).
            None => found.is_none(),
            Some(before) => *before != token,
        };
        read.token = Some(token);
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
        server.clone()
    }

    /// The server answered 401 somewhere (the socket, a pass over files): the stored sign-in is
    /// read again at the next ask.
    pub fn told_signed_out(&self) {
        self.sign_in.lock().expect("sign-in lock").at = None;
    }

    /// One round, with its effect on the wait and the health.
    pub async fn round(&self, backoff: &mut Backoff) -> Option<Stop> {
        let Some(server) = self.server() else {
            // Signed out: a repository seen for the first time stays on this machine.
            let _ = crate::homes::place_signed_out(self.local.as_ref());
            self.health.send_modify(|h| {
                h.rounds += 1;
                h.stopped = Some(Stop::SignedOut);
            });
            return Some(Stop::SignedOut);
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
                match store.discover_project(view) {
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
    pub async fn files_round(&self) {
        let Some(ctx) = self.files.get() else {
            return;
        };
        let server = self.server();
        let mut store = ctx.store.lock().await;
        let lists = match &server {
            Some(server) => self.discover_projects(ctx, &mut store, server).await,
            None => Default::default(),
        };
        let Ok(projects) = store.projects() else {
            return;
        };
        for p in projects
            .into_iter()
            .filter(|p| p.follow == rules::project::Follow::On)
        {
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
            let list = p.team_id.as_ref().and_then(|id| lists.get(id));
            let r = crate::files::sync::pass_with_list(
                &mut store,
                &ctx.folders,
                &p.id,
                server.as_ref(),
                &options,
                list,
            )
            .await;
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
            if p.stopped != after {
                let _ = self.files_changed.send(api::ProjectId::new(&p.id));
            }
            if r.changed + r.sent + r.fetched + r.conflicts + r.held_back > 0 {
                // Nobody listening is fine.
                let _ = self.files_changed.send(api::ProjectId::new(&p.id));
            }
        }
        let due = {
            let mut last = ctx.pruned.lock().unwrap_or_else(|e| e.into_inner());
            let due = last.is_none_or(|at| at.elapsed() >= Duration::from_secs(86_400));
            if due {
                *last = Some(std::time::Instant::now());
            }
            due
        };
        if due && let Ok(freed) = store.prune_file_history((self.now)()) {
            let blobs = crate::files::blobs::Blobs::new(&ctx.folders);
            for sha in freed {
                let _ = blobs.remove(&sha);
            }
        }
    }

    /// Sends and reads until `stop` resolves. Signed out, it looks for a new token at each
    /// poll, which costs no request; after 426 it waits for a poke (a new version restarts it).
    pub async fn sync_loop(self: Arc<Self>, stop: impl Future<Output = ()>) {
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
                self.files_round().await;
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
                        server: self.server(),
                        source: Some(self.clone()),
                        events: self.events.subscribe(),
                        now: self.now,
                        poke: Some(self.poke.clone()),
                        routes: self.routes.clone(),
                        files: Some(self.files_changed.subscribe()),
                        me: Some(self.me_feed.clone()),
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
    fn current(&self) -> Option<Server> {
        self.server()
    }

    fn signed_out(&self) {
        self.told_signed_out();
    }
}
