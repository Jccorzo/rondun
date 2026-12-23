//! The core's private socket (plan 01, 2 and 4.1): the desktop app and the IDE send `api`'s
//! paths and JSON, one object per line, and hear the live feed's events.
//!
//! The listening side (a Unix socket with mode `0600`, or a named pipe open to this user only)
//! comes from `platform`; this module serves one connection on any byte stream, so its tests
//! run on every system.
//!
//! A connection's states: `hello` (waiting for the client's [`api::socket::Hello`]), then `open`
//! (answering requests and pushing events), then closed. A client too old for this core gets
//! `compatible: false` and the connection closes.

use crate::config::SignIn;
use crate::local::{ApiAnswer, ApiCall, LocalApi, Part};
use crate::local_routes::LocalRoutes;
use crate::net::{Reply, Server, Surface};
use crate::works::{Asked, Work, Works, is_write};
use api::routes::Caller;
use api::socket::{Hello, HelloAnswer, SocketAnswer, SocketEvent, SocketMessage, SocketRequest};
use api::{ErrorBody, Version};
use rules::{Code, Millis, Refusal};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, broadcast, mpsc, watch};

/// The oldest desktop app or IDE panel this core talks to.
pub const MINIMUM_CLIENT: Version = Version::new(0, 1, 0);

/// The longest line a client may send: a request with its body.
pub const MAX_LINE: usize = 1 << 20;

/// Where a connection finds the team server at each request: the core's, which follows a
/// sign-in, a sign-out or another person while the connection stays open.
pub trait ServerSource: Send + std::marker::Sync {
    /// Whether this machine is signed in now, with its server. May wait for the system.
    fn sign_in(&self) -> SignIn;
    /// The server now, `None` without one.
    fn current(&self) -> Option<Server> {
        self.sign_in().server().ok().cloned()
    }
    /// The server answered 401: the stored sign-in is read again.
    fn signed_out(&self);
}

/// What a connection needs besides its stream.
pub struct Connection<A: LocalApi> {
    pub api: Arc<A>,
    /// Requests the store doesn't answer (a team's settings, members, a teammate's checkpoint)
    /// go to the server, when the machine is signed in. Used when there is no `source`.
    pub server: Option<Server>,
    /// The server at each request, when the core gives one; else `server`, as it was when the
    /// connection opened.
    pub source: Option<Arc<dyn ServerSource>>,
    pub events: broadcast::Receiver<SocketEvent>,
    pub now: fn() -> Millis,
    /// Told after each write, so the core sends it at once.
    pub poke: Option<Arc<Notify>>,
    /// The socket's own routes (`/v0/local/…`); `None` answers them `404 not_found`.
    pub routes: Option<Arc<LocalRoutes>>,
    /// Projects whose files changed on this machine: each is sent as `{"type":"files"}`, so the
    /// app reloads that project's list. `None`: no such messages.
    pub files: Option<broadcast::Receiver<api::ProjectId>>,
    /// The person's live feed: the desktop app (`Hello.client` is `desktop` or `app`) hears it as `me_ready`,
    /// `me_team` and `me_down`, and the stream is held open while it is connected. `None`: no
    /// such messages.
    pub me: Option<Arc<crate::me_feed::MeFeed>>,
    /// The answers in work, of all connections to this core.
    pub works: Arc<Works>,
}

/// What answers a connection's requests, each in a task of its own.
struct Answering<A: LocalApi> {
    api: Arc<A>,
    server: Option<Server>,
    source: Option<Arc<dyn ServerSource>>,
    poke: Option<Arc<Notify>>,
    routes: Option<Arc<LocalRoutes>>,
    works: Arc<Works>,
    /// The turn of the client's writes at the team server, in the order they were asked for: those
    /// that need no server don't wait for it.
    at_server: tokio::sync::Mutex<()>,
}

/// How long a read waits for the writes the same client asked for before it. They are over by then
/// as a rule, and the read shows what they did.
const READ_AFTER_WRITE: Duration = Duration::from_secs(1);

/// The next project whose files changed, or never when there is no channel.
async fn next_files(
    rx: &mut Option<broadcast::Receiver<api::ProjectId>>,
) -> Option<api::ProjectId> {
    let Some(rx) = rx.as_mut() else {
        return std::future::pending().await;
    };
    loop {
        match rx.recv().await {
            Ok(p) => return Some(p),
            // A slow client missed some: it reloads on the next one anyway.
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

/// The next message of the person's feed, or never when this client doesn't hear it.
async fn next_me(me: &mut Option<crate::me_feed::MeListener>) -> Option<SocketMessage> {
    match me.as_mut() {
        Some(me) => me.next().await,
        None => std::future::pending().await,
    }
}

/// Serves one connection until the client closes it or sends something unreadable.
pub async fn serve<S, A>(stream: S, mut c: Connection<A>) -> std::io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
    A: LocalApi + 'static,
{
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read);
    let mut line = Vec::new();

    // State `hello`.
    lines.read_until(b'\n', &mut line).await?;
    let Some(hello) = parse::<Hello>(&line)? else {
        return Ok(());
    };
    let compat = api::compat(
        hello.client_version,
        MINIMUM_CLIENT,
        Version::this(),
        Version::this(),
    );
    let answer = HelloAnswer::new(Version::this(), compat, (c.now)().into());
    send(&mut write, &answer).await?;
    if !answer.compatible {
        return Ok(());
    }

    // State `open`. Only the desktop app hears the person's feed.
    let mut me = match &c.me {
        Some(feed) if matches!(hello.client.as_str(), "desktop" | "app") => Some(feed.listen()),
        _ => None,
    };
    let answering = Arc::new(Answering {
        api: c.api,
        server: c.server,
        source: c.source,
        poke: c.poke,
        routes: c.routes,
        works: c.works,
        at_server: Default::default(),
    });
    // Each request has a task, and this loop alone writes: a slow answer holds up nothing else.
    let (answers, mut answered) = mpsc::unbounded_channel();
    // The newest write asked for: closed once the next one may start.
    let mut last_write: Option<watch::Receiver<()>> = None;
    line.clear();
    loop {
        tokio::select! {
            // What it read of a line stays in `line` when something else comes first.
            n = lines.read_until(b'\n', &mut line) => {
                if n? == 0 && line.is_empty() {
                    break;
                }
                let Some(req) = parse::<SocketRequest>(&line)? else {
                    break;
                };
                line.clear();
                let before = last_write.clone();
                let matched = api::routes::find(req.method, &req.path);
                let turn = is_write(req.method, matched.as_ref()).then(|| {
                    let (turn, over) = watch::channel(());
                    last_write = Some(over);
                    turn
                });
                tokio::spawn(answer_one(answering.clone(), req, before, turn, answers.clone()));
            }
            Some(msg) = answered.recv() => send(&mut write, &msg).await?,
            changed = next_files(&mut c.files) => match changed {
                Some(project) => {
                    let msg = SocketMessage::Files(api::project::FilesEvent { project });
                    send(&mut write, &msg).await?;
                }
                None => c.files = None,
            },
            heard = next_me(&mut me) => match heard {
                Some(msg) => send(&mut write, &msg).await?,
                None => me = None,
            },
            event = c.events.recv() => match event {
                Ok(e) => send(&mut write, &SocketMessage::Event(e)).await?,
                // A slow client missed events: it reads again on its own; carry on.
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
            },
        }
    }
    // The client asks nothing more. It may still listen for what it asked.
    drop(me);
    drop(answers);
    let rest = async {
        while let Some(msg) = answered.recv().await {
            send(&mut write, &msg).await?;
        }
        Ok(())
    };
    tokio::time::timeout(answering.works.waits.answer, rest)
        .await
        .unwrap_or(Ok(()))
}

/// One line of the client, or `None` when it isn't a `T`.
fn parse<T: serde::de::DeserializeOwned>(line: &[u8]) -> std::io::Result<Option<T>> {
    if line.len() > MAX_LINE {
        return Err(std::io::Error::other("line too long"));
    }
    Ok(serde_json::from_slice(line).ok())
}

/// Answers one request. The client's writes are done one after the other: this one begins when the
/// one before is over, and `turn` is held for the next. Goes on when the client is gone, as a write
/// that has begun must.
async fn answer_one<A: LocalApi + 'static>(
    c: Arc<Answering<A>>,
    req: SocketRequest,
    before: Option<watch::Receiver<()>>,
    turn: Option<watch::Sender<()>>,
    answers: mpsc::UnboundedSender<SocketMessage>,
) {
    let (id, is_write) = (req.id, turn.is_some());
    if let Some(mut before) = before {
        if is_write {
            let _ = before.changed().await;
        } else {
            let _ = tokio::time::timeout(READ_AFTER_WRITE, before.changed()).await;
        }
    }
    let mut writing = turn.map(|turn| Writing {
        id,
        _turn: turn,
        answers: answers.clone(),
        hears_at: tokio::time::Instant::now() + c.works.waits.working,
    });
    let (status, body) = respond(&c, req, &mut writing).await;
    let _ = answers.send(SocketMessage::Answer(SocketAnswer { id, status, body }));
    drop(writing);
    if is_write && let Some(poke) = &c.poke {
        poke.notify_one();
    }
}

/// A write under way whose client doesn't know yet that it takes long.
struct Writing {
    id: u64,
    /// The next write begins when this is dropped.
    _turn: watch::Sender<()>,
    answers: mpsc::UnboundedSender<SocketMessage>,
    hears_at: tokio::time::Instant,
}

/// Waits for `work`, a part of a request that can take long. When it does, the client of a write
/// hears that it goes on ([`SocketMessage::Working`]), once, and its next write begins.
async fn meanwhile<T>(writing: &mut Option<Writing>, work: impl Future<Output = T>) -> T {
    tokio::pin!(work);
    if let Some(w) = writing {
        tokio::select! {
            biased;
            done = &mut work => return done,
            () = tokio::time::sleep_until(w.hears_at) => {
                let _ = w.answers.send(SocketMessage::Working { id: w.id });
            }
        }
        *writing = None;
    }
    work.await
}

async fn send<W: AsyncWrite + Unpin, T: serde::Serialize>(
    w: &mut W,
    msg: &T,
) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    w.write_all(&bytes).await?;
    w.flush().await
}

/// A route of this machine that the server answers: the core makes the new team's id.
const MAKES_TEAM: &str = "local_team_create";

/// What this machine says to a request.
enum Here {
    Answer(ApiAnswer),
    /// The rest of the answer is in files.
    Rest(Box<dyn FnOnce() -> ApiAnswer + Send>),
    /// The store doesn't keep it: the server is asked for this path.
    AskServer(Server, String),
    /// Nobody can answer it.
    No(Refusal),
}

impl<A: LocalApi + 'static> Answering<A> {
    /// May wait for the system: not on the socket's threads.
    fn sign_in(&self) -> SignIn {
        match (&self.source, &self.server) {
            (Some(source), _) => source.sign_in(),
            (None, Some(server)) => SignIn::In(server.clone()),
            (None, None) => SignIn::Out,
        }
    }

    /// The store's answer or the routes', or where the server is asked.
    fn here(&self, req: &SocketRequest) -> Here {
        let matched = api::routes::find(req.method, &req.path);
        let call = ApiCall {
            method: req.method,
            path: &req.path,
            body: req.body.as_ref(),
            surface: Surface::App,
        };
        let makes_team = matched.as_ref().is_some_and(|m| m.route.name == MAKES_TEAM);
        let local = self
            .routes
            .as_ref()
            .filter(|_| !makes_team)
            .and_then(|routes| match Work::of(matched.as_ref()) {
                Work::WithServer => routes.facts.continue_with_server(&call, &self.sign_in()),
                _ => routes.answer(&call),
            })
            .map(Part::Whole)
            .or_else(|| self.api.begin(&call));
        match local {
            Some(Part::Whole(answer)) => return Here::Answer(answer),
            Some(Part::Files(rest)) => return Here::Rest(rest),
            None => {}
        }
        // `local` names this machine, and `/v0/local/…` routes are only the socket's: the server
        // knows nothing of them, so they are never forwarded and never "signed out".
        let only_here = matched.as_ref().is_some_and(|m| {
            m.param("team") == Some(api::LOCAL_TEAM) || m.route.caller == Caller::Local
        });
        if only_here && !makes_team {
            return Here::No(Refusal::new(Code::NotFound));
        }
        let sign_in = self.sign_in();
        match sign_in.server() {
            Ok(server) => Here::AskServer(
                server.clone(),
                server_path(self.api.as_ref(), matched.as_ref(), &req.path),
            ),
            Err(why) => Here::No(why),
        }
    }

    /// Keeps what the server's answer says about this machine.
    fn learn(&self, req: &SocketRequest, status: u16, body: &serde_json::Value) {
        if status == 401
            && let Some(source) = &self.source
        {
            source.signed_out();
        }
        let (Some(m), Some(routes)) = (api::routes::find(req.method, &req.path), &self.routes)
        else {
            return;
        };
        if status != 200 {
            return;
        }
        if m.route.name == "me"
            && let Ok(me) = serde_json::from_value::<api::requests::MeAnswer>(body.clone())
        {
            routes.facts.cache_teams(&me.teams);
        }
        // Space freed at the person's word: the stop ends here at once, and what the server
        // deleted for good is forgotten here too. The poke after this answer sends the writes
        // that waited.
        if let Some(freed) = crate::local_routes::Freed::of(m.route.name, m.param("file"))
            && let Some(project) = m.param("project")
        {
            routes.facts.space_freed(project, &freed);
        }
    }
}

/// The answer to one request: the store's, or the server's for what the store doesn't keep.
async fn respond<A: LocalApi + 'static>(
    c: &Arc<Answering<A>>,
    req: SocketRequest,
    writing: &mut Option<Writing>,
) -> (u16, serde_json::Value) {
    let matched = api::routes::find(req.method, &req.path);
    let work = Work::of(matched.as_ref());
    let is_write = is_write(req.method, matched.as_ref());
    let makes_team = matched.is_some_and(|m| m.route.name == MAKES_TEAM);
    let asked = Asked::new(req.method, &req.path, req.body.as_ref());
    let began = Instant::now();
    let (of, whole) = (c.clone(), req.clone());
    let here = c
        .works
        .run(work, asked.clone(), began, move || of.here(&whole));
    // The store is quick, and a write for the server gets its place there in its turn.
    let here = match work {
        Work::Store | Work::Board => here.await,
        Work::Files | Work::WithServer | Work::PutFile => meanwhile(writing, here).await,
    };
    let (server, path) = match here {
        Ok(Here::Answer(a)) => return (a.status, a.body),
        Ok(Here::Rest(rest)) => {
            return match c.works.run(Work::Files, asked, began, rest).await {
                Ok(a) => (a.status, a.body),
                Err(why) => refused(why),
            };
        }
        Ok(Here::No(why)) | Err(why) => return refused(why),
        Ok(Here::AskServer(server, path)) => (server, path),
    };
    let ask = async {
        let _in_order = match is_write {
            true => Some(c.at_server.lock().await),
            false => None,
        };
        if makes_team {
            return create_team(&server, c.routes.clone(), req.body.as_ref()).await;
        }
        forward(&server, &req, &path).await
    };
    let (status, body) = meanwhile(writing, ask).await;
    if makes_team {
        return (status, body);
    }
    let c = c.clone();
    tokio::task::spawn_blocking(move || {
        c.learn(&req, status, &body);
        (status, body)
    })
    .await
    .unwrap_or_else(|_| refused(Refusal::new(Code::Internal)))
}

async fn create_team(
    server: &Server,
    routes: Option<Arc<LocalRoutes>>,
    body: Option<&serde_json::Value>,
) -> (u16, serde_json::Value) {
    let Some(body) = body else {
        return refused(Refusal::with_message(
            Code::BadInput,
            "Give a name for the new team.",
        ));
    };
    if serde_json::from_value::<api::requests::TeamCreate>(body.clone()).is_err() {
        return refused(Refusal::with_message(
            Code::BadInput,
            "Give a name for the new team.",
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let path = api::routes::fill(
        api::routes::route("team_create").expect("team_create").path,
        &[&id],
    );
    match server
        .for_surface(Surface::App)
        .raw(api::routes::Method::Put, &path, Some(body))
        .await
    {
        Reply::Done { status, answer } => {
            if (200..300).contains(&status)
                && let Some(routes) = routes
                && let Ok(one) = serde_json::from_value::<api::requests::One<api::views::TeamView>>(
                    answer.clone(),
                )
            {
                let _ =
                    tokio::task::spawn_blocking(move || routes.facts.cache_team(&one.view)).await;
            }
            (status, answer)
        }
        Reply::Refused { status, body } => (status, json(&body)),
        Reply::SignedOut => refused(Refusal::new(Code::SignedOut)),
        Reply::NotMember(body) | Reply::UpdateRequired(body) => (body.http_status(), json(&body)),
        Reply::NoAnswer(why) => (
            503,
            json(&ErrorBody {
                error: api::ErrorDetail {
                    code: Code::NoAnswer.into(),
                    message: format!("The team server didn't answer: {why}"),
                },
                current: None,
                team_copy: None,
                retry_after_ms: None,
            }),
        ),
    }
}

/// The path to ask the server: the request's, with the team's id for a repository the
/// request named by this machine's id. The app knows a repository of this machine by this
/// machine's id; the server knows it only by the team's.
fn server_path<A: LocalApi + ?Sized>(
    api: &A,
    matched: Option<&api::routes::Matched<'_>>,
    path: &str,
) -> String {
    let Some(m) = matched else {
        return path.to_owned();
    };
    let (Some(team), Some(repository)) = (m.param("team"), m.param("repository")) else {
        return path.to_owned();
    };
    let Some(server_id) = api.server_repository(team, repository) else {
        return path.to_owned();
    };
    let at = m
        .route
        .path
        .split('/')
        .filter(|s| s.starts_with('{'))
        .position(|s| s == "{repository}");
    let mut params: Vec<&str> = m.params.clone();
    if let Some(slot) = at.and_then(|i| params.get_mut(i)) {
        *slot = server_id.as_str();
    }
    let mut out = api::routes::fill(m.route.path, &params);
    if let Some(q) = m.query {
        out.push('?');
        out.push_str(q);
    }
    out
}

async fn forward(server: &Server, req: &SocketRequest, path: &str) -> (u16, serde_json::Value) {
    if api::routes::find(req.method, path).is_none() {
        return refused(Refusal::new(Code::NotFound));
    }
    match server
        .for_surface(Surface::App)
        .raw_for_person(req.method, path, req.body.as_ref())
        .await
    {
        Reply::Done { status, answer } => (status, answer),
        Reply::Refused { status, body } => (status, json(&body)),
        Reply::SignedOut => refused(Refusal::new(Code::SignedOut)),
        Reply::NotMember(body) | Reply::UpdateRequired(body) => (body.http_status(), json(&body)),
        // The server didn't answer: the app shows the time of its last answer.
        Reply::NoAnswer(why) => (
            503,
            json(&ErrorBody {
                error: api::ErrorDetail {
                    code: Code::NoAnswer.into(),
                    message: format!("The team server didn't answer: {why}"),
                },
                current: None,
                team_copy: None,
                retry_after_ms: None,
            }),
        ),
    }
}

fn refused(r: Refusal) -> (u16, serde_json::Value) {
    let body = ErrorBody::from_refusal(&r, None);
    (body.http_status(), json(&body))
}

fn json<T: serde::Serialize>(t: &T) -> serde_json::Value {
    serde_json::to_value(t).unwrap_or(serde_json::Value::Null)
}
