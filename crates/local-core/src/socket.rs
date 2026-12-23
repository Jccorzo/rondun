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

use crate::local::{ApiAnswer, ApiCall, LocalApi};
use crate::net::{Reply, Server, Surface};
use api::socket::{Hello, HelloAnswer, SocketAnswer, SocketEvent, SocketMessage, SocketRequest};
use api::{ErrorBody, Version};
use rules::{Code, Millis, Refusal};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, Semaphore, broadcast};

/// The oldest desktop app or IDE panel this core talks to.
pub const MINIMUM_CLIENT: Version = Version::new(0, 1, 0);

/// The longest line a client may send: a request with its body.
pub const MAX_LINE: usize = 1 << 20;

/// Where a connection finds the team server at each request: the core's, which follows a
/// sign-in, a sign-out or another person while the connection stays open.
pub trait ServerSource: Send + std::marker::Sync {
    /// The server now, `None` when signed out.
    fn current(&self) -> Option<Server>;
    /// The server answered 401: the stored sign-in is read again.
    fn signed_out(&self);
    /// Whether there is no server only because the stored sign-in couldn't be read yet.
    fn waits(&self) -> bool {
        false
    }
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
    pub routes: Option<Arc<crate::local_routes::LocalRoutes>>,
    /// Projects whose files changed on this machine: each is sent as `{"type":"files"}`, so the
    /// app reloads that project's list. `None`: no such messages.
    pub files: Option<broadcast::Receiver<api::ProjectId>>,
    /// The person's live feed: the desktop app (`Hello.client` is `desktop` or `app`) hears it as `me_ready`,
    /// `me_team` and `me_down`, and the stream is held open while it is connected. `None`: no
    /// such messages.
    pub me: Option<Arc<crate::me_feed::MeFeed>>,
}

impl<A: LocalApi> Connection<A> {
    fn server(&self) -> Option<Server> {
        match &self.source {
            Some(source) => source.current(),
            None => self.server.clone(),
        }
    }
}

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
    let mut line = String::new();

    // State `hello`.
    if read_line(&mut lines, &mut line).await? == 0 {
        return Ok(());
    }
    let Ok(hello) = serde_json::from_str::<Hello>(&line) else {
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
    loop {
        line.clear();
        tokio::select! {
            n = read_line(&mut lines, &mut line) => {
                if n? == 0 {
                    return Ok(());
                }
                let Ok(req) = serde_json::from_str::<SocketRequest>(&line) else {
                    return Ok(());
                };
                let answer = respond(&c, &req).await;
                send(&mut write, &SocketMessage::Answer(answer)).await?;
                if req.method != api::routes::Method::Get
                    && let Some(poke) = &c.poke
                {
                    poke.notify_one();
                }
            }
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
}

async fn read_line<R: AsyncBufReadExt + Unpin>(
    r: &mut R,
    line: &mut String,
) -> std::io::Result<usize> {
    let n = r.read_line(line).await?;
    if line.len() > MAX_LINE {
        return Err(std::io::Error::other("line too long"));
    }
    Ok(n)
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

/// What an answer of this machine takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    /// A read or a small write: at most [`ANSWER_WAIT`].
    Short,
    /// As long as the team server and git take.
    WithServer,
    /// A big file copied into its project as a stream, as long as it takes.
    PutFile,
}

/// How long a client waits for a [`Work::Short`] answer.
const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// How many answers may be in work at once. Those whose file doesn't open stay until it does;
/// this many leave threads for the rest of the core.
const ANSWERS_AT_ONCE: usize = 64;

static ANSWERS: Semaphore = Semaphore::const_new(ANSWERS_AT_ONCE);

/// What a client hears when the system keeps an answer waiting.
fn late() -> Refusal {
    Refusal::with_message(
        Code::Unavailable,
        "This takes long: rondun waits for your system. If it asks whether rondun may read a \
         folder or use its sign-in, answer it, then try again.",
    )
}

/// Runs `answer` on a thread of its own and waits for it, at most `wait` when there is one. An
/// answer that takes longer goes on without the client.
async fn apart(
    wait: Option<Duration>,
    answer: impl FnOnce() -> Option<ApiAnswer> + Send + 'static,
) -> Option<ApiAnswer> {
    let failed = |refusal| {
        let (status, body) = refused(refusal);
        Some(ApiAnswer { status, body })
    };
    let Ok(turn) = ANSWERS.try_acquire() else {
        return failed(late());
    };
    let work = tokio::task::spawn_blocking(move || {
        let _turn = turn;
        answer()
    });
    let done = match wait {
        Some(wait) => match tokio::time::timeout(wait, work).await {
            Ok(done) => done,
            Err(_) => return failed(late()),
        },
        None => work.await,
    };
    done.unwrap_or_else(|_| failed(Refusal::new(Code::Internal)))
}

/// The answer to one request: the store's, or the server's for what the store doesn't keep.
async fn respond<A: LocalApi + 'static>(c: &Connection<A>, req: &SocketRequest) -> SocketAnswer {
    let matched = api::routes::find(req.method, &req.path);
    if matched
        .as_ref()
        .is_some_and(|m| m.route.name == "local_team_create")
    {
        let (status, body) = match &c.server() {
            Some(server) => create_team(server, c.routes.as_deref(), req.body.as_ref()).await,
            None => refused(Refusal::new(Code::SignedOut)),
        };
        return SocketAnswer {
            id: req.id,
            status,
            body,
        };
    }
    // The answer may read files of a repository or a project, one of which may not open: off
    // the socket's threads, which also send and serve the hooks.
    let work = match matched.as_ref().map(|m| m.route.name) {
        // Git and checkpoint work, and an answer to two versions of a file, which waits for the
        // team server.
        Some(
            "local_continue_start"
            | "local_review_start"
            | "local_session_pause_and_save"
            | "local_project_file_resolve",
        ) => Work::WithServer,
        Some("local_project_file_put") => Work::PutFile,
        _ => Work::Short,
    };
    let wait = (work == Work::Short).then_some(ANSWER_WAIT);
    let (routes, api, server) = (c.routes.clone(), c.api.clone(), c.server());
    let (method, path, body) = (req.method, req.path.clone(), req.body.clone());
    let local = apart(wait, move || {
        let call = ApiCall {
            method,
            path: &path,
            body: body.as_ref(),
            surface: Surface::App,
        };
        routes
            .and_then(|routes| match work {
                Work::WithServer => routes.facts.continue_with_server(&call, server.as_ref()),
                Work::PutFile => routes.facts.project_route(&call),
                Work::Short => routes.answer(&call),
            })
            .or_else(|| api.answer(&call))
    })
    .await;
    // `local` names this machine, and `/v0/local/…` routes are only the socket's: the server
    // knows nothing of them, so they are never forwarded and never "signed out".
    let here = matched.as_ref().is_some_and(|m| {
        m.param("team") == Some(api::LOCAL_TEAM) || m.route.caller == api::routes::Caller::Local
    });
    let (status, body) = match (local, &c.server()) {
        (Some(a), _) => (a.status, a.body),
        (None, _) if here => refused(Refusal::new(Code::NotFound)),
        (None, Some(server)) => {
            let path = server_path(c.api.as_ref(), matched.as_ref(), &req.path);
            let (status, body) = forward(server, req, &path).await;
            if status == 401
                && let Some(source) = &c.source
            {
                source.signed_out();
            }
            if status == 200
                && matched.as_ref().is_some_and(|m| m.route.name == "me")
                && let Some(routes) = &c.routes
                && let Ok(me) = serde_json::from_value::<api::requests::MeAnswer>(body.clone())
            {
                routes.facts.cache_teams(&me.teams);
            }
            // Space freed at the person's word: the stop ends here at once, and what the
            // server deleted for good is forgotten here too. The poke after this answer sends
            // the writes that waited.
            if status == 200
                && let Some(m) = &matched
                && let Some(freed) = crate::local_routes::Freed::of(m.route.name, m.param("file"))
                && let Some(project) = m.param("project")
                && let Some(routes) = &c.routes
            {
                let (facts, project) = (routes.facts.clone(), project.to_owned());
                let _ =
                    tokio::task::spawn_blocking(move || facts.space_freed(&project, &freed)).await;
            }
            (status, body)
        }
        (None, None) if c.source.as_ref().is_some_and(|s| s.waits()) => refused(late()),
        (None, None) => refused(Refusal::new(Code::SignedOut)),
    };
    SocketAnswer {
        id: req.id,
        status,
        body,
    }
}

async fn create_team(
    server: &Server,
    routes: Option<&crate::local_routes::LocalRoutes>,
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
                routes.facts.cache_team(&one.view);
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
