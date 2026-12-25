//! A team server for tests: the routes of `api::ROUTES` that machines call, in memory, on a local
//! port, with the moves taken from `rules`. The local core's tests run two or more "machines"
//! against one of these.
//!
//! It is a fake, not the server: one lock around the whole world stands in for Postgres's row
//! locks, and its clock is a [`FakeClock`] the test moves. What it keeps to, because the core
//! depends on it:
//!
//! - ids are made by the machines; a repeated request with the same id gets the same answer;
//! - `POST /join` matches an issue by its number, keeps `(machine, local id) → shared id`, and
//!   finds the repository by its root key;
//! - `POST /batch` answers once per change id, and applies a session event only when the
//!   machine's number is higher than the last one applied to that session;
//! - claims, takeovers, messages and checkpoints move only by `rules`' step functions;
//! - every change adds a numbered feed event; the change of a session that is only its person's
//!   ([`FakeServer::make_private`]) is left out for everyone else, and its number still counts;
//! - project files: a write says the version it saw; a late one becomes a conflict copy, and
//!   the answer is 409 `stale` (`files`);
//! - links between sessions: the last word about a pair stands, one stop has one link, only the
//!   caller's own sessions, and boards list them (`links`);
//! - the week's counts of a machine: the last ones sent stand (`weeks`);
//! - a cloud key acts as an agent of its maker, on its repository's project and shortcuts only
//!   (`cloud`);
//! - 401 for an unknown token, 403 `not_member` for someone not in the team;
//! - a person's own workspace ([`FakeServer::add_workspace`]) and the cloud of each person
//!   ([`FakeServer::set_cloud`]): a team whose owners may not use the cloud gets 402
//!   `cloud_ended` on every write (`rules::people::may_use_cloud`);
//! - a move from the workspace to a team (`move`) is checked by `rules::moves::move_check`,
//!   answers the same to the same id and `id_reused` to the same id with another body; a path
//!   that names the team a repository moved out of is read as its team now; a join
//!   carries done items and past sessions as `rules::moves::join_carries` allows; `team_copies`
//!   finds the teams that have a repository already.
//!
//! - a person's live feed, `me_feed`, a server-sent event stream (`me_feed`).
//!
//! Tests can also stop answering ([`FakeServer::set_reachable`]): connections are then closed
//! without an answer, which is what a client sees when the network is down.

use crate::FakeClock;
use api::delivery::{DeliveriesAnswer, DeliveriesRequest, SessionMessages};
use api::requests::*;
use api::views::*;
use api::*;
use http_body_util::{BodyExt, Either, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{Request, Response};
use rules::Millis;
use rules::actions::Surface;
use rules::checkpoint::{CheckpointMode, CheckpointState};
use rules::claim::{ClaimState, ClaimStatus, PathMode};
use rules::item::{Intake, ItemStatus, Source, TrackerState};
use rules::message::{MessageKind, MessageState};
use rules::people::{Cloud, CloudAccess, Role, SignInState};
use rules::repository::{Home, ShareStatus};
use rules::session::{
    Agent, HookEvent, PauseReason, SessionMove, SessionState, SessionStatus, SessionWord,
};
use rules::takeover::{TakeoverReason, TakeoverState};
use rules::{Code, Refusal};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

mod big_files;
mod cloud;
mod files;
mod links;
mod me_feed;
mod people;
mod weeks;
pub use big_files::{BucketRequest, ServerUpload};
pub use files::ServerFile;
pub(crate) use files::sha_hex;
pub use me_feed::FeedBody;

/// A running test server. Dropping it stops it.
pub struct FakeServer {
    pub url: String,
    pub clock: Arc<FakeClock>,
    world: Arc<Mutex<World>>,
    reachable: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A person the test made.
#[derive(Clone, Debug)]
pub struct TestPerson {
    pub id: UserId,
    pub name: String,
}

impl FakeServer {
    /// Starts a server on a free local port, with its own clock at [`crate::NOW`].
    pub async fn start() -> FakeServer {
        FakeServer::start_with(Arc::new(FakeClock::default())).await
    }

    /// Starts a server with the given clock.
    pub async fn start_with(clock: Arc<FakeClock>) -> FakeServer {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a local port");
        let addr: SocketAddr = listener.local_addr().expect("local address");
        let url = format!("http://{addr}");
        let world = Arc::new(Mutex::new(World::new(url.clone())));
        let reachable = Arc::new(AtomicBool::new(true));
        let (w, c, r) = (world.clone(), clock.clone(), reachable.clone());
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                if !r.load(Ordering::SeqCst) {
                    drop(stream);
                    continue;
                }
                let (w, c, r) = (w.clone(), c.clone(), r.clone());
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |req| {
                        let (w, c, r) = (w.clone(), c.clone(), r.clone());
                        async move { serve(req, &w, &c, &r).await }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        FakeServer {
            url,
            clock,
            world,
            reachable,
            task,
        }
    }

    /// The `rondun-surface` header of each request to `route` so far, in order (`None`:
    /// no header, the command's).
    pub fn surfaces(&self, route: &str) -> Vec<Option<String>> {
        self.with(|w| {
            w.surfaces
                .iter()
                .filter(|(r, _)| r == route)
                .map(|(_, s)| s.clone())
                .collect()
        })
    }

    /// The oldest client version the server accepts from now on: an older one gets 426
    /// `update_required` on every route but `version`, as the server answers.
    pub fn require_client(&self, minimum: Version) {
        self.with(|w| w.minimum_client = Some(minimum));
    }

    /// `false`: every connection is closed without an answer, as when the network is down.
    pub fn set_reachable(&self, on: bool) {
        self.reachable.store(on, Ordering::SeqCst);
    }

    /// The next batch applies nothing: each change it carries is answered with `status` and no
    /// error, and is not remembered, so it is applied when it is sent again.
    pub fn answer_changes_once(&self, status: u16) {
        self.with(|w| w.change_status_once = Some(status));
    }

    /// The next call of `route` is refused with `refusal`, as the server answers a refusal, and
    /// changes nothing. Later calls are answered as usual.
    pub fn refuse_once(&self, route: &str, refusal: Refusal) {
        self.with(|w| w.refuse_once = Some((route.to_owned(), refusal)));
    }

    /// The server does what the next call of `route` asks, and its answer is lost: the connection
    /// closes without one.
    pub fn lose_answer_once(&self, route: &str) {
        self.with(|w| w.lose_answer_once = Some(route.to_owned()));
    }

    fn with<T>(&self, f: impl FnOnce(&mut World) -> T) -> T {
        f(&mut self.world.lock().expect("world lock"))
    }

    /// Adds a person.
    pub fn add_person(&self, name: &str) -> TestPerson {
        self.with(|w| {
            let id = UserId::new(new_id());
            w.people.insert(id.clone(), name.to_owned());
            TestPerson {
                id,
                name: name.to_owned(),
            }
        })
    }

    /// Adds a team with its owner.
    pub fn add_team(&self, owner: &TestPerson) -> TeamId {
        self.with(|w| {
            let id = TeamId::new(new_id());
            w.teams.insert(
                id.clone(),
                BTreeMap::from([(owner.id.clone(), Role::Owner)]),
            );
            id
        })
    }

    /// Names a team (`GET /v0/me` shows it); a team is named by its id until then.
    pub fn name_team(&self, team: &TeamId, name: &str) {
        self.with(|w| w.team_names.insert(team.clone(), name.to_owned()));
    }

    /// Adds a person's own workspace (`is_personal`), with them as its owner, as the server
    /// makes it at the first sign-in.
    pub fn add_workspace(&self, owner: &TestPerson) -> TeamId {
        let id = self.add_team(owner);
        self.with(|w| w.personal.insert(id.clone()));
        id
    }

    /// Sets a person's cloud from now on (everyone's is `free` until set). A team's cloud is the
    /// best of its owners' (`rules::people::team_cloud`); a team that may not use it refuses
    /// every write with 402 `cloud_ended`.
    pub fn set_cloud(&self, person: &TestPerson, access: CloudAccess) {
        let now = self.clock.now();
        let trial_ends = match access {
            CloudAccess::Trial => Some(now + rules::people::TRIAL),
            CloudAccess::Ended => Some(now),
            CloudAccess::Paid | CloudAccess::Free => None,
        };
        self.with(|w| {
            w.clouds
                .insert(person.id.clone(), Cloud { access, trial_ends })
        });
    }

    /// Project file bytes a team holds beyond the files of this server, as a move counts them
    /// against `rules::project_file::MAX_TEAM_BYTES` (0 until set).
    pub fn set_extra_bytes(&self, team: &TeamId, bytes: i64) {
        self.with(|w| w.extra_bytes.insert(team.clone(), bytes));
    }

    /// The team a repository is in now.
    pub fn repository_team(&self, repository: &RepositoryId) -> Option<TeamId> {
        self.with(|w| w.repositories.get(repository).map(|r| r.team.clone()))
    }

    /// Only its own person sees this session from now on, as one a move or a join kept theirs.
    pub fn make_private(&self, session: &SessionId) {
        self.with(|w| w.private.insert(session.clone()));
    }

    /// Whether a join carried the session (it was closed when it came).
    pub fn session_carried(&self, session: &SessionId) -> Option<bool> {
        self.with(|w| w.sessions.get(session).map(|s| s.carried))
    }

    /// Adds a person to a team, or changes their role.
    pub fn add_member(&self, team: &TeamId, person: &TestPerson, role: Role) {
        self.with(|w| {
            w.teams
                .get_mut(team)
                .expect("team")
                .insert(person.id.clone(), role);
            w.wake(team, None);
        });
    }

    /// Removes a person from a team.
    pub fn remove_member(&self, team: &TeamId, person: &TestPerson) {
        self.with(|w| {
            w.teams.get_mut(team).expect("team").remove(&person.id);
            w.wake(team, Some(&person.id));
        });
    }

    /// Gives a machine a token directly, as if it had signed in. Returns the token.
    pub fn add_machine(&self, person: &TestPerson, machine: &MachineId, name: &str) -> String {
        let now = self.clock.now();
        self.with(|w| w.register_machine(machine, name, &person.id, now))
    }

    /// The person approves a waiting sign-in code in the browser.
    pub fn approve_sign_in(&self, code: &str, person: &TestPerson) -> Result<(), Refusal> {
        let now = self.clock.now();
        self.with(|w| {
            let s = w
                .sign_ins
                .get_mut(code)
                .ok_or(Refusal::new(Code::NotFound))?;
            s.state = rules::people::sign_in_step(
                s.state,
                rules::people::SignInMove::Approve,
                s.expires_at,
                now,
            )?;
            s.user = Some(person.id.clone());
            Ok(())
        })
    }

    /// Removes a machine: its next request gets 401.
    pub fn remove_machine(&self, machine: &MachineId) {
        self.with(|w| {
            if let Some(m) = w.machines.get_mut(machine) {
                m.removed = true;
            }
        });
    }

    /// The code of the newest sign-in that is waiting, as the browser page would show it.
    pub fn waiting_sign_in(&self) -> Option<String> {
        self.with(|w| {
            w.sign_in_order
                .iter()
                .rev()
                .find(|c| w.sign_ins[*c].state == SignInState::Waiting)
                .cloned()
        })
    }

    /// The sessions a message was shown to.
    pub fn shown_to(&self, message: &MessageId) -> Vec<SessionId> {
        self.with(|w| {
            let mut v: Vec<SessionId> = w
                .receipts
                .keys()
                .filter(|(m, _)| m == message)
                .map(|(_, s)| s.clone())
                .collect();
            v.sort();
            v
        })
    }

    /// Every item of a repository: `(id, number, title)`.
    pub fn items(&self, repository: &RepositoryId) -> Vec<(ItemId, Option<i64>, String)> {
        self.with(|w| {
            let mut v: Vec<_> = w
                .items
                .iter()
                .filter(|(_, i)| &i.repository == repository)
                .map(|(id, i)| (id.clone(), i.number, i.title.clone()))
                .collect();
            v.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.cmp(&b.2)));
            v
        })
    }

    /// Every repository: `(id, team, root key)`.
    /// What `GET …/gate-setup` answers for `repository` from now on; without it, 404.
    pub fn set_gate_setup(&self, repository: &RepositoryId, view: GateSetupView) {
        self.with(|w| w.gate_setups.insert(repository.clone(), view));
    }

    pub fn repositories(&self) -> Vec<(RepositoryId, TeamId, String)> {
        self.with(|w| {
            w.repositories
                .iter()
                .map(|(id, r)| (id.clone(), r.team.clone(), r.root_key.clone()))
                .collect()
        })
    }

    /// Sets a repository's checkpoint setting (`code` until set).
    pub fn set_checkpoints(
        &self,
        repository: &RepositoryId,
        setting: rules::repository::CheckpointSetting,
    ) {
        self.with(|w| {
            if let Some(r) = w.repositories.get_mut(repository) {
                r.checkpoints = setting;
            }
        })
    }

    /// The state of a checkpoint as stored.
    pub fn checkpoint_state(&self, session: &SessionId, seq: i64) -> Option<CheckpointState> {
        self.with(|w| w.checkpoints.get(&(session.clone(), seq)).map(|c| c.state))
    }

    /// The state of a session as stored.
    pub fn session_state(&self, session: &SessionId) -> Option<SessionState> {
        self.with(|w| w.sessions.get(session).map(|s| s.state))
    }

    /// The machine number of the last event applied to a session.
    pub fn session_last_seq(&self, session: &SessionId) -> Option<i64> {
        self.with(|w| w.sessions.get(session).and_then(|s| s.last_seq))
    }

    /// The session holding an item now (a `held` claim), and its claim's status.
    pub fn holder(&self, item: &ItemId) -> Option<(SessionId, ClaimStatus)> {
        let now = self.clock.now();
        self.with(|w| {
            w.held_claim(item)
                .map(|(_, c)| (c.session.clone(), w.claim_status(c, now)))
        })
    }

    /// How many requests of a route this server answered.
    pub fn count(&self, route: &str) -> usize {
        self.with(|w| w.counts.get(route).copied().unwrap_or(0))
    }
}

/// A data key as the server sends it: 32 random bytes, in base64.
fn data_key() -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(33);
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A fresh UUID.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

// ---- The world ----

struct Machine {
    user: UserId,
    name: String,
    removed: bool,
}

struct SignIn {
    machine: MachineId,
    machine_name: String,
    state: SignInState,
    user: Option<UserId>,
    expires_at: Millis,
}

struct Repo {
    team: TeamId,
    root_key: String,
    name: String,
    lease: Millis,
    idle_lease: Millis,
    checkpoints: rules::repository::CheckpointSetting,
    events: Vec<api::feed::FeedEvent>,
}

struct Item {
    repository: RepositoryId,
    source: Source,
    number: Option<i64>,
    title: String,
    tracker: TrackerState,
    intake: Intake,
    version: i64,
}

struct Session {
    repository: RepositoryId,
    user: UserId,
    machine: MachineId,
    agent: Agent,
    attended: bool,
    state: SessionState,
    pause_reason: Option<PauseReason>,
    last_event_at: Millis,
    ended_at: Option<Millis>,
    last_seq: Option<i64>,
    /// Paths it edited, with the last time.
    touched: BTreeMap<String, Millis>,
    /// A join carried it, closed, so its newest checkpoint may still upload.
    carried: bool,
    /// The tool's id of the conversation, and which of its sessions this is.
    external_id: String,
    generation: i32,
    is_child: bool,
    title: Option<String>,
    /// Its last work, by its machine's clock; `None` when a join carried it.
    worked_at: Option<Millis>,
}

struct Claim {
    item: ItemId,
    session: SessionId,
    state: ClaimState,
    lease_until: Millis,
    paths: Vec<(String, PathMode)>,
    paths_version: i64,
}

struct Takeover {
    item: ItemId,
    from_session: SessionId,
    offered_by: Option<UserId>,
    reason: TakeoverReason,
    state: TakeoverState,
    to_session: Option<SessionId>,
    from_seq: Option<i64>,
    offered_until: Millis,
}

struct Message {
    repository: RepositoryId,
    kind: MessageKind,
    state: MessageState,
    to_item: Option<ItemId>,
    to_session: Option<SessionId>,
    from_session: Option<SessionId>,
    from_user: UserId,
    about_item: Option<ItemId>,
    body: String,
    answer: Option<String>,
    answered_at: Option<Millis>,
    due_at: Option<Millis>,
    created_at: Millis,
}

struct Checkpoint {
    item: Option<ItemId>,
    manifest: String,
    state: CheckpointState,
    mode: CheckpointMode,
    base_sha: String,
    facts: serde_json::Value,
    files: Vec<CheckpointFile>,
    data_key: String,
    created_at: Millis,
    stored_at: Option<Millis>,
}

/// How long the fake keeps a checkpoint.
const CHECKPOINT_KEEP: Millis = Millis::days(14);

struct World {
    url: String,
    /// Set by [`FakeServer::require_client`].
    minimum_client: Option<Version>,
    /// Team names, set by [`FakeServer::name_team`].
    team_names: HashMap<TeamId, String>,
    /// Each request's route and its `rondun-surface` header, in order.
    surfaces: Vec<(String, Option<String>)>,
    people: HashMap<UserId, String>,
    teams: HashMap<TeamId, BTreeMap<UserId, Role>>,
    machines: HashMap<MachineId, Machine>,
    tokens: HashMap<String, MachineId>,
    sign_ins: HashMap<String, SignIn>,
    sign_in_order: Vec<String>,
    repositories: HashMap<RepositoryId, Repo>,
    /// What `gate_setup` answers, set by [`FakeServer::set_gate_setup`].
    gate_setups: HashMap<RepositoryId, GateSetupView>,
    items: HashMap<ItemId, Item>,
    /// `(machine, local id) → shared id`.
    mappings: HashMap<(MachineId, ItemId), ItemId>,
    sessions: HashMap<SessionId, Session>,
    /// Set by [`FakeServer::make_private`].
    private: HashSet<SessionId>,
    claims: HashMap<ClaimId, Claim>,
    takeovers: HashMap<TakeoverId, Takeover>,
    messages: HashMap<MessageId, Message>,
    /// Which message was shown to which session, and when.
    receipts: HashMap<(MessageId, SessionId), Millis>,
    checkpoints: BTreeMap<(SessionId, i64), Checkpoint>,
    bucket: HashMap<String, Vec<u8>>,
    /// The answer to each change, by machine and change id.
    changes: HashMap<(MachineId, ChangeId), ChangeResult>,
    /// Set by [`FakeServer::answer_changes_once`].
    change_status_once: Option<u16>,
    /// Set by [`FakeServer::refuse_once`]: the route's next call is refused with it.
    refuse_once: Option<(String, Refusal)>,
    /// Set by [`FakeServer::lose_answer_once`].
    lose_answer_once: Option<String>,
    counts: HashMap<String, usize>,
    /// Projects and their files.
    files: files::Files,
    /// Every request body, in order, so a test can say a content was never sent.
    bodies: Vec<Vec<u8>>,
    /// Cloud keys and repositories' shortcuts.
    cloud: cloud::Cloud,
    /// The personal workspaces, set by [`FakeServer::add_workspace`].
    personal: HashSet<TeamId>,
    /// Each person's cloud, set by [`FakeServer::set_cloud`]; `free` when missing.
    clouds: HashMap<UserId, Cloud>,
    /// Set by [`FakeServer::set_extra_bytes`].
    extra_bytes: HashMap<TeamId, i64>,
    /// Each accepted move by its id: the team it left, its request and its answer.
    moves: HashMap<MoveId, (TeamId, MoveRequest, MoveAnswer)>,
    /// Invitations, and how the server sends email.
    invites: people::People,
    /// Each person's live feed (`me_feed`).
    me_feeds: me_feed::MeFeeds,
    links: links::Links,
    weeks: weeks::Weeks,
}

/// Who calls: the machine and its person. A cloud key calls as an agent of its maker, limited
/// to the scope of its repository.
struct Caller {
    machine: MachineId,
    user: UserId,
    scope: Option<rules::project::Scope>,
}

type Answer = (u16, serde_json::Value);

fn refusal(r: Refusal) -> Answer {
    let body = ErrorBody::from_refusal(&r, None);
    (body.http_status(), json(&body))
}

fn refusal_with(r: Refusal, current: Current) -> Answer {
    let body = ErrorBody::from_refusal(&r, Some(current));
    (body.http_status(), json(&body))
}

fn json<T: Serialize>(t: &T) -> serde_json::Value {
    serde_json::to_value(t).expect("answer to JSON")
}

fn handle_of(session: &SessionId) -> SessionHandle {
    let hex: String = session
        .as_str()
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(4)
        .collect();
    SessionHandle::new(format!("s_{hex}"))
}

impl World {
    fn new(url: String) -> World {
        World {
            url,
            minimum_client: None,
            team_names: HashMap::new(),
            surfaces: Vec::new(),
            people: HashMap::new(),
            teams: HashMap::new(),
            machines: HashMap::new(),
            tokens: HashMap::new(),
            sign_ins: HashMap::new(),
            sign_in_order: Vec::new(),
            repositories: HashMap::new(),
            gate_setups: HashMap::new(),
            items: HashMap::new(),
            mappings: HashMap::new(),
            sessions: HashMap::new(),
            private: HashSet::new(),
            claims: HashMap::new(),
            takeovers: HashMap::new(),
            messages: HashMap::new(),
            receipts: HashMap::new(),
            checkpoints: BTreeMap::new(),
            bucket: HashMap::new(),
            changes: HashMap::new(),
            change_status_once: None,
            refuse_once: None,
            lose_answer_once: None,
            counts: HashMap::new(),
            files: files::Files::default(),
            bodies: Vec::new(),
            cloud: cloud::Cloud::default(),
            personal: HashSet::new(),
            clouds: HashMap::new(),
            extra_bytes: HashMap::new(),
            moves: HashMap::new(),
            invites: people::People::default(),
            me_feeds: me_feed::MeFeeds::default(),
            links: links::Links::default(),
            weeks: weeks::Weeks::default(),
        }
    }

    fn register_machine(
        &mut self,
        machine: &MachineId,
        name: &str,
        user: &UserId,
        _now: Millis,
    ) -> String {
        let token = format!("mt_{}", new_id().replace('-', ""));
        self.machines.insert(
            machine.clone(),
            Machine {
                user: user.clone(),
                name: name.to_owned(),
                removed: false,
            },
        );
        self.tokens.insert(token.clone(), machine.clone());
        token
    }

    fn person(&self, user: &UserId) -> PersonRef {
        PersonRef {
            id: user.clone(),
            name: self.people.get(user).cloned().unwrap_or_default(),
        }
    }

    fn team_name(&self, team: &TeamId) -> String {
        self.team_names
            .get(team)
            .cloned()
            .unwrap_or_else(|| team.as_str().to_owned())
    }

    fn person_cloud(&self, user: &UserId) -> Cloud {
        self.clouds.get(user).copied().unwrap_or(Cloud {
            access: CloudAccess::Free,
            trial_ends: None,
        })
    }

    /// The best of the owners' clouds, as the server answers it.
    fn team_cloud(&self, team: &TeamId) -> Cloud {
        let owners = self.teams.get(team).into_iter().flat_map(|m| {
            m.iter()
                .filter(|(_, r)| **r == Role::Owner)
                .map(|(u, _)| self.person_cloud(u))
        });
        rules::people::team_cloud(owners)
    }

    fn role(&self, team: &TeamId, user: &UserId) -> Option<Role> {
        self.teams.get(team).and_then(|m| m.get(user)).copied()
    }

    fn event(&mut self, repo: &RepositoryId, kind: api::feed::FeedKind, entity: &str, now: Millis) {
        if let Some(r) = self.repositories.get_mut(repo) {
            let seq = r.events.len() as i64 + 1;
            r.events.push(api::feed::FeedEvent {
                seq,
                kind: kind.into(),
                entity: entity.to_owned(),
                at: now.into(),
            });
        }
    }

    fn is_hidden(&self, session: &SessionId, reader: &UserId) -> bool {
        self.private.contains(session) && &self.sessions[session].user != reader
    }

    fn allowed(&self, s: &Session) -> bool {
        let machine_ok = self.machines.get(&s.machine).is_some_and(|m| !m.removed);
        let member = self
            .repositories
            .get(&s.repository)
            .is_some_and(|r| self.role(&r.team, &s.user).is_some());
        machine_ok && (!s.attended || member)
    }

    fn session_status(&self, id: &SessionId) -> Option<SessionStatus> {
        self.sessions
            .get(id)
            .map(|s| rules::session::session_status(s.state, self.allowed(s)))
    }

    fn claim_status(&self, c: &Claim, now: Millis) -> ClaimStatus {
        let session = self
            .session_status(&c.session)
            .unwrap_or(SessionStatus::Ended);
        rules::claim::claim_status(c.state, c.lease_until.is_after(now), session)
    }

    fn held_claim(&self, item: &ItemId) -> Option<(&ClaimId, &Claim)> {
        self.claims
            .iter()
            .find(|(_, c)| &c.item == item && c.state == ClaimState::Held)
    }

    fn session_claim(&self, session: &SessionId) -> Option<(&ClaimId, &Claim)> {
        self.claims
            .iter()
            .find(|(_, c)| &c.session == session && c.state == ClaimState::Held)
    }

    fn lease_for(&self, session: &SessionId) -> Millis {
        let Some(s) = self.sessions.get(session) else {
            return rules::repository::LEASE_DEFAULT;
        };
        let r = &self.repositories[&s.repository];
        rules::claim::lease_length(s.state, s.attended, r.lease, r.idle_lease)
    }

    // ---- Views ----

    /// The team a repository is in now, when a move took it out of `team`.
    fn moved_out(&self, team: &TeamId, repository: &RepositoryId) -> Option<TeamId> {
        let moved = self
            .moves
            .values()
            .any(|(from, req, _)| from == team && req.repositories.contains(repository));
        let now_in = &self.repositories.get(repository)?.team;
        (moved && now_in != team).then(|| now_in.clone())
    }

    fn repository_ref(&self, id: &RepositoryId) -> RepositoryRef {
        let r = &self.repositories[id];
        RepositoryRef {
            id: id.clone(),
            name: r.name.clone(),
            home: Home::Team.into(),
            team: Some(r.team.clone()),
        }
    }

    fn team_copy(&self, id: &RepositoryId, root_key: &str) -> TeamCopy {
        let team = self.repositories[id].team.clone();
        TeamCopy {
            team_name: self.team_name(&team),
            team,
            repository: self.repository_ref(id),
            root_key: root_key.to_owned(),
        }
    }

    fn session_view(&self, id: &SessionId, now: Millis) -> SessionView {
        let s = &self.sessions[id];
        let status = rules::session::session_status(s.state, self.allowed(s));
        let fresh = rules::session::is_fresh(s.last_event_at, self.lease_for(id), now);
        let m = &self.machines[&s.machine];
        SessionView {
            id: id.clone(),
            handle: handle_of(id),
            agent: s.agent.into(),
            person: Some(self.person(&s.user)),
            machine: MachineRef {
                id: s.machine.clone(),
                name: m.name.clone(),
            },
            word: rules::session::session_word(status, fresh).into(),
            pause_reason: s.pause_reason.map(Into::into),
            item: self.session_claim(id).map(|(_, c)| c.item.clone()),
            title: s.title.clone(),
            last_event_at: s.last_event_at.into(),
            ended_at: s.ended_at.map(Into::into),
            share: ShareStatus::Shared.into(),
            actions: Vec::new(),
            touched: if s.state.is_open() {
                let mut t: Vec<TouchView> = s
                    .touched
                    .iter()
                    .map(|(path, at)| TouchView {
                        path: path.clone(),
                        at: (*at).into(),
                    })
                    .collect();
                t.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.path.cmp(&b.path)));
                t
            } else {
                Vec::new()
            },
            // The real server fills these; the fake one doesn't keep them.
            limit_resets_at: None,
            plan: None,
            // Only on a board, for its reader.
            worked_at: None,
        }
    }

    fn item_view(&self, id: &ItemId, now: Millis) -> ItemView {
        let i = &self.items[id];
        let held = self.held_claim(id);
        let claim_status = held.map(|(_, c)| self.claim_status(c, now));
        let holder = held.and_then(|(_, c)| {
            let s = self.sessions.get(&c.session)?;
            Some(HolderView {
                session: c.session.clone(),
                handle: handle_of(&c.session),
                agent: s.agent.into(),
                person: Some(self.person(&s.user)),
                claim: self.claim_status(c, now).into(),
                lease_until: c.lease_until.into(),
                paths: c
                    .paths
                    .iter()
                    .map(|(p, m)| PathView {
                        path: p.clone(),
                        mode: (*m).into(),
                    })
                    .collect(),
            })
        });
        let saved_work_at = self
            .checkpoints
            .values()
            .filter(|c| c.item.as_ref() == Some(id))
            .filter(|c| rules::checkpoint::readable(c.state, c.created_at + CHECKPOINT_KEEP, now))
            .filter_map(|c| c.stored_at)
            .max();
        ItemView {
            id: id.clone(),
            source: i.source.into(),
            number: i.number,
            title: i.title.clone(),
            status: rules::item::item_status(i.tracker, false, claim_status, i.intake).into(),
            holder,
            saved_work_at: saved_work_at.map(Into::into),
            version: i.version,
            share: ShareStatus::Shared.into(),
            actions: Vec::new(),
        }
    }

    fn claim_view(&self, id: &ClaimId, now: Millis) -> ClaimView {
        let c = &self.claims[id];
        ClaimView {
            id: id.clone(),
            item: c.item.clone(),
            session: c.session.clone(),
            status: self.claim_status(c, now).into(),
            lease_until: c.lease_until.into(),
            paths: c
                .paths
                .iter()
                .map(|(p, m)| PathView {
                    path: p.clone(),
                    mode: (*m).into(),
                })
                .collect(),
            paths_version: c.paths_version,
        }
    }

    fn takeover_view(&self, id: &TakeoverId, now: Millis) -> TakeoverView {
        let t = &self.takeovers[id];
        TakeoverView {
            id: id.clone(),
            item: t.item.clone(),
            from_session: t.from_session.clone(),
            to_session: t.to_session.clone(),
            reason: t.reason.into(),
            status: rules::takeover::takeover_status_at(t.state, t.offered_until, now).into(),
            offered_until: t.offered_until.into(),
            from_seq: t.from_seq,
        }
    }

    fn message_view(&self, id: &MessageId, now: Millis) -> MessageView {
        let m = &self.messages[id];
        let over = m
            .to_session
            .as_ref()
            .and_then(|s| self.sessions.get(s))
            .is_some_and(|s| !s.state.is_open());
        // As the team server in production says it: every notice is `sent`, and it knows of no
        // session that goes on with another's work.
        let fate: rules::message::Fate<()> = match m.kind {
            MessageKind::Question if over => {
                rules::message::Fate::NotArrived(rules::message::NotArrived::Over)
            }
            _ => rules::message::Fate::Waits,
        };
        let word = rules::message::message_word(m.kind, m.state, m.due_at, &fate, now);
        MessageView {
            id: id.clone(),
            kind: m.kind.into(),
            word: word.into(),
            to_item: m.to_item.clone(),
            to_session: m.to_session.clone(),
            from_session: m.from_session.clone(),
            from_person: Some(self.person(&m.from_user)),
            about_item: m.about_item.clone(),
            body: m.body.clone(),
            answer: m.answer.clone(),
            answered_at: m.answered_at.map(Into::into),
            due_at: m.due_at.map(Into::into),
            created_at: m.created_at.into(),
            shown_at: self
                .receipts
                .iter()
                .filter(|((m, _), _)| m == id)
                .map(|(_, at)| *at)
                .min()
                .map(Into::into),
            actions: Vec::new(),
        }
    }

    fn checkpoint_view(&self, key: &(SessionId, i64)) -> CheckpointView {
        let c = &self.checkpoints[key];
        CheckpointView {
            session: key.0.clone(),
            seq: key.1,
            item: c.item.clone(),
            state: c.state.into(),
            mode: c.mode.into(),
            base_sha: c.base_sha.clone(),
            created_at: c.created_at.into(),
            stored_at: c.stored_at.map(Into::into),
            delete_after: (c.created_at + CHECKPOINT_KEEP).into(),
            actions: Vec::new(),
        }
    }

    fn board(&self, repo: &RepositoryId, reader: &UserId, surface: Surface, now: Millis) -> Board {
        let mut items: Vec<&ItemId> = self
            .items
            .iter()
            .filter(|(_, i)| &i.repository == repo)
            .map(|(id, _)| id)
            .collect();
        items.sort_by_key(|id| (self.items[*id].number, (*id).clone()));
        let items: Vec<ItemView> = items
            .into_iter()
            .map(|id| self.item_view(id, now))
            .collect();
        let mut sessions: Vec<&SessionId> = self
            .sessions
            .iter()
            .filter(|(id, s)| &s.repository == repo && !self.is_hidden(id, reader))
            .map(|(id, _)| id)
            .collect();
        sessions.sort();
        let sessions: Vec<SessionView> = sessions
            .into_iter()
            .map(|id| SessionView {
                worked_at: self.worked_at(id, reader).map(Into::into),
                ..self.session_view(id, now)
            })
            .collect();
        let links = self.board_links(repo, reader, surface, now);
        // The reader's stopped sessions, without those whose work went on in another one.
        let went_on: HashSet<&SessionId> = links
            .iter()
            .flatten()
            .filter(|l| l.link.current)
            .map(|l| &l.link.from.session)
            .collect();
        let needs_you = sessions
            .iter()
            .filter(|s| s.person.as_ref().is_some_and(|p| &p.id == reader))
            .filter(|s| s.word.known() == Some(SessionWord::Stopped) && !went_on.contains(&s.id))
            .count() as u32;
        let mut questions: Vec<&MessageId> = self
            .messages
            .iter()
            .filter(|(_, m)| &m.repository == repo && m.state == MessageState::Open)
            .map(|(id, _)| id)
            .collect();
        questions.sort_by_key(|id| (self.messages[*id].created_at, *id));
        questions.truncate(rules::message::QUESTIONS_LISTED);
        let questions: Vec<MessageView> = questions
            .into_iter()
            .map(|id| self.message_view(id, now))
            .collect();
        let count =
            |s: ItemStatus| items.iter().filter(|i| i.status.known() == Some(s)).count() as u32;
        Board {
            server_time: now.into(),
            repository: self.repository_ref(repo),
            counts: Counts {
                needs_you,
                ready: count(ItemStatus::Ready),
                in_progress: count(ItemStatus::InProgress),
                open_questions: questions.len() as u32,
            },
            items,
            sessions,
            questions,
            notices: self.notices(repo, reader, now),
            notes: Vec::new(),
            links,
            as_of: None,
        }
    }

    /// The notices of the last day the reader is told of, newest first: to everyone, to a session
    /// of theirs (over or not), and to an item one of those holds.
    fn notices(&self, repo: &RepositoryId, reader: &UserId, now: Millis) -> Vec<MessageView> {
        let theirs = |s: &SessionId| self.sessions.get(s).is_some_and(|s| &s.user == reader);
        let mut ids: Vec<&MessageId> = self
            .messages
            .iter()
            .filter(|(_, m)| &m.repository == repo && m.kind == MessageKind::Notice)
            .filter(|(_, m)| now - m.created_at < rules::message::NEWS_FOR)
            .filter(|(_, m)| match (&m.to_item, &m.to_session) {
                (Some(i), _) => self.held_claim(i).is_some_and(|(_, c)| theirs(&c.session)),
                (None, Some(s)) => theirs(s),
                (None, None) => true,
            })
            .map(|(id, _)| id)
            .collect();
        ids.sort_by_key(|id| (std::cmp::Reverse(self.messages[*id].created_at), *id));
        ids.into_iter()
            .map(|id| self.message_view(id, now))
            .collect()
    }

    /// Whether `session` hears a message: an open question or a notice to the item it holds now
    /// (so they follow the item after a takeover) or to it by name, a recent notice to everyone,
    /// and the answer to its own question. Never its own words.
    fn hears(&self, session: &SessionId, m: &Message, now: Millis) -> bool {
        let Some(s) = self.sessions.get(session) else {
            return false;
        };
        if m.repository != s.repository {
            return false;
        }
        if m.from_session.as_ref() == Some(session) {
            return m.kind == MessageKind::Question && m.state == MessageState::Answered;
        }
        let item = self.session_claim(session).map(|(_, c)| c.item.clone());
        let to_it = m.to_session.as_ref() == Some(session)
            || (m.to_session.is_none() && m.to_item.is_some() && m.to_item == item);
        let to_everyone = m.to_session.is_none() && m.to_item.is_none();
        match m.kind {
            MessageKind::Notice => {
                to_it || (to_everyone && now - m.created_at < rules::message::NEWS_FOR)
            }
            MessageKind::Question => to_it && m.state == MessageState::Open,
        }
    }

    /// The messages a session should hear, oldest first.
    fn messages_for(&self, session: &SessionId, now: Millis) -> Vec<MessageView> {
        let mut ids: Vec<&MessageId> = self
            .messages
            .iter()
            .filter(|(_, m)| self.hears(session, m, now))
            .map(|(id, _)| id)
            .collect();
        ids.sort_by_key(|id| (self.messages[*id].created_at, *id));
        ids.into_iter()
            .map(|id| self.message_view(id, now))
            .collect()
    }

    /// Those of them it hasn't been shown.
    fn unshown(&self, session: &SessionId, now: Millis) -> Vec<MessageView> {
        let mut v = self.messages_for(session, now);
        v.retain(|m| !self.receipts.contains_key(&(m.id.clone(), session.clone())));
        v
    }
}

// ---- Serving ----

async fn serve(
    req: Request<Incoming>,
    world: &Mutex<World>,
    clock: &FakeClock,
    reachable: &AtomicBool,
) -> Result<Response<Either<Full<Bytes>, FeedBody>>, std::io::Error> {
    if req.uri().path().starts_with("/files-bucket/") {
        return big_files::serve_bucket(req, world, clock).await;
    }
    let method = req.method().clone();
    let streams = req
        .headers()
        .get(hyper::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    let path = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_owned())
        .unwrap_or_default();
    // The header's name: `api::SURFACE_HEADER` once the contract has it.
    let surface = req
        .headers()
        .get("rondun-surface")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let client = req
        .headers()
        .get(api::VERSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(Version::parse);
    let token = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned);
    let body = req
        .into_body()
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();
    if !reachable.load(Ordering::SeqCst) {
        return Err(std::io::Error::other("unreachable"));
    }
    let now = clock.now();
    let (status, bytes, content_type) = {
        let mut w = world.lock().expect("world lock");
        if let Some(key) = path.strip_prefix("/bucket/") {
            bucket(&mut w, &method, key, body.to_vec())
        } else {
            let m = match method.as_str() {
                "GET" => Some(Method::Get),
                "PUT" => Some(Method::Put),
                "POST" => Some(Method::Post),
                _ => None,
            };
            let too_old = w
                .minimum_client
                .is_some_and(|min| client.is_none_or(|c| c < min));
            let (status, value) = match m.and_then(|m| api::routes::find(m, &path)) {
                Some(matched) if too_old && matched.route.name != "version" => {
                    refusal(Refusal::new(Code::UpdateRequired))
                }
                Some(matched) if matched.route.name == "me_feed" => {
                    *w.counts.entry(matched.route.name.to_owned()).or_default() += 1;
                    w.surfaces
                        .push((matched.route.name.to_owned(), surface.clone()));
                    let user = token
                        .as_deref()
                        .and_then(|t| w.tokens.get(t))
                        .and_then(|m| w.machines.get(m))
                        .filter(|m| !m.removed)
                        .map(|m| m.user.clone());
                    match user {
                        None => refusal(Refusal::new(Code::SignedOut)),
                        Some(_) if w.me_feeds.off => refusal(Refusal::new(Code::NotFound)),
                        Some(_) if !streams => refusal(Refusal::with_message(
                            Code::BadInput,
                            "Ask for text/event-stream.",
                        )),
                        Some(user) => {
                            let feed = w.open_me_feed(&user, now);
                            return Ok(Response::builder()
                                .status(200)
                                .header("content-type", "text/event-stream")
                                .header("cache-control", "no-cache")
                                .body(Either::Right(feed))
                                .expect("response"));
                        }
                    }
                }
                Some(matched) => {
                    w.bodies.push(body.to_vec());
                    *w.counts.entry(matched.route.name.to_owned()).or_default() += 1;
                    w.surfaces
                        .push((matched.route.name.to_owned(), surface.clone()));
                    let answer = route(
                        &mut w,
                        &matched,
                        token.as_deref(),
                        surface.as_deref(),
                        &body,
                        now,
                    );
                    if w.lose_answer_once.as_deref() == Some(matched.route.name) {
                        w.lose_answer_once = None;
                        return Err(std::io::Error::other("the answer was lost"));
                    }
                    answer
                }
                None => refusal(Refusal::new(Code::NotFound)),
            };
            (
                status,
                serde_json::to_vec(&value).expect("JSON"),
                "application/json",
            )
        }
    };
    Ok(Response::builder()
        .status(status)
        .header("content-type", content_type)
        .body(Either::Left(Full::new(Bytes::from(bytes))))
        .expect("response"))
}

fn bucket(
    w: &mut World,
    method: &hyper::Method,
    key: &str,
    body: Vec<u8>,
) -> (u16, Vec<u8>, &'static str) {
    match method.as_str() {
        "PUT" => {
            w.bucket.insert(key.to_owned(), body);
            (200, Vec::new(), "application/octet-stream")
        }
        "GET" => match w.bucket.get(key) {
            Some(b) => (200, b.clone(), "application/octet-stream"),
            None => (404, Vec::new(), "application/octet-stream"),
        },
        _ => (405, Vec::new(), "application/octet-stream"),
    }
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Answer> {
    serde_json::from_slice(body).map_err(|e| {
        refusal(Refusal::with_message(
            Code::BadInput,
            format!("This request isn't valid: {e}"),
        ))
    })
}

macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(a) => return a,
        }
    };
}

fn route(
    w: &mut World,
    m: &api::routes::Matched<'_>,
    token: Option<&str>,
    surface: Option<&str>,
    body: &[u8],
    now: Millis,
) -> Answer {
    let name = m.route.name;
    if w.refuse_once.as_ref().is_some_and(|(r, _)| r == name)
        && let Some((_, r)) = w.refuse_once.take()
    {
        return refusal(r);
    }
    // Routes without a machine token.
    match name {
        "version" => {
            return (
                200,
                json(&VersionView {
                    server_version: Version::this(),
                    minimum_client_version: Version::new(0, 1, 0),
                }),
            );
        }
        "sign_in_start" => return sign_in_start(w, tri!(parse(body)), now),
        "sign_in_status" => return sign_in_status(w, m.param("code").unwrap_or(""), now),
        "sign_in_use" => {
            return sign_in_use(w, m.param("code").unwrap_or(""), tri!(parse(body)), now);
        }
        _ => {}
    }
    if let Some(answer) = cloud::route(w, m, token, body, now) {
        return answer;
    }
    let caller = match token.and_then(|t| w.tokens.get(t)).and_then(|id| {
        let mach = w.machines.get(id)?;
        (!mach.removed).then(|| Caller {
            machine: id.clone(),
            user: mach.user.clone(),
            scope: None,
        })
    }) {
        Some(c) => c,
        None => return refusal(Refusal::new(Code::SignedOut)),
    };
    if name == "me" {
        let teams = w
            .teams
            .iter()
            .filter_map(|(id, members)| {
                let role = members.get(&caller.user)?;
                Some(TeamView {
                    id: id.clone(),
                    name: w.team_name(id),
                    role: (*role).into(),
                    is_personal: w.personal.contains(id),
                    repositories: w
                        .repositories
                        .iter()
                        .filter(|(_, r)| &r.team == id)
                        .map(|(rid, r)| RepositoryRef {
                            id: rid.clone(),
                            name: r.name.clone(),
                            home: Home::Team.into(),
                            team: Some(r.team.clone()),
                        })
                        .collect(),
                    cloud: Some(w.team_cloud(id).into()),
                })
            })
            .collect();
        return (
            200,
            json(&MeAnswer {
                server_time: now.into(),
                person: PersonRef {
                    id: caller.user.clone(),
                    name: w.people.get(&caller.user).cloned().unwrap_or_default(),
                },
                teams,
                cloud: Some(w.person_cloud(&caller.user).into()),
            }),
        );
    }
    if name == "team_copies" {
        return team_copies(w, &caller, tri!(parse(body)), now);
    }
    if let Some(answer) = people::route(w, &caller, m, surface, body, now) {
        return answer;
    }
    let Some(team) = m.param("team").map(TeamId::new) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    // An old path: the repository moved out of `{team}`. As the server does, it is read as the
    // repository's team now, then the route runs its normal checks.
    let team = m
        .param("repository")
        .map(RepositoryId::new)
        .and_then(|r| w.moved_out(&team, &r))
        .unwrap_or(team);
    if w.role(&team, &caller.user).is_none() {
        return refusal(Refusal::new(Code::NotMember));
    }
    if name == "move" {
        let surface = api::surface_from_header(surface);
        let id = MoveId::new(m.param("move").unwrap_or(""));
        return move_repositories(w, &caller, surface, &team, id, tri!(parse(body)), now);
    }
    if m.route.method != Method::Get
        && let Err(r) =
            rules::people::may_use_cloud(w.team_cloud(&team).access, Some(&w.team_name(&team)))
    {
        return refusal(r);
    }
    if let Some(answer) = files::route(w, &caller, &team, m, body, now) {
        return answer;
    }
    let repo = RepositoryId::new(m.param("repository").unwrap_or(""));
    if name == "join" {
        return join(w, &caller, &team, &repo, tri!(parse(body)), now);
    }
    match w.repositories.get(&repo) {
        Some(r) if r.team == team => {}
        _ => return refusal(Refusal::new(Code::NotFound)),
    }
    let p = |n: &str| m.param(n).unwrap_or("").to_owned();
    match name {
        "batch" => batch(w, &caller, &repo, tri!(parse(body)), now),
        "board" => {
            let surface = api::surface_from_header(surface);
            (200, json(&w.board(&repo, &caller.user, surface, now)))
        }
        "session_link" => links::session_link(
            w,
            &caller,
            (&team, &repo),
            (SessionId::new(p("session")), SessionId::new(p("to"))),
            api::surface_from_header(surface),
            tri!(parse(body)),
            now,
        ),
        "team_week_counts_put" => weeks::put(w, &caller, &repo, &p("week"), body, now),
        "briefing" => briefing(
            w,
            &SessionId::new(m.query_value("session").unwrap_or("")),
            now,
        ),
        "feed" => feed(w, &repo, &caller.user, m.query_value("after"), now),
        "claim" => claim(w, &repo, ClaimId::new(p("claim")), tri!(parse(body)), now),
        "claim_release" => release(w, &repo, &ClaimId::new(p("claim")), tri!(parse(body)), now),
        "takeover_offer" => takeover_offer(
            w,
            &caller,
            &repo,
            TakeoverId::new(p("takeover")),
            tri!(parse(body)),
            now,
        ),
        "takeover_accept" => takeover_accept(
            w,
            &repo,
            &TakeoverId::new(p("takeover")),
            tri!(parse(body)),
            now,
        ),
        "takeover_confirm" => takeover_confirm(
            w,
            &repo,
            &TakeoverId::new(p("takeover")),
            tri!(parse(body)),
            now,
        ),
        "message" => message_put(
            w,
            &caller,
            &repo,
            MessageId::new(p("message")),
            tri!(parse(body)),
            now,
        ),
        "message_deliveries" => deliveries(w, &caller, &repo, tri!(parse(body)), now),
        "message_withdraw" => {
            message_withdraw(w, &caller, &repo, &MessageId::new(p("message")), now)
        }
        "takeover_read" => match w.takeovers.contains_key(&TakeoverId::new(p("takeover"))) {
            true => (
                200,
                json(&One {
                    server_time: now.into(),
                    view: w.takeover_view(&TakeoverId::new(p("takeover")), now),
                }),
            ),
            false => refusal(Refusal::new(Code::NotFound)),
        },
        "message_answer" => message_answer(
            w,
            &caller,
            &team,
            &repo,
            &MessageId::new(p("message")),
            tri!(parse(body)),
            now,
        ),
        "checkpoint_begin" => checkpoint_begin(
            w,
            &repo,
            SessionId::new(p("session")),
            p("seq").parse().unwrap_or(0),
            tri!(parse(body)),
            now,
        ),
        "checkpoint_commit" => checkpoint_commit(
            w,
            &repo,
            SessionId::new(p("session")),
            p("seq").parse().unwrap_or(0),
            tri!(parse(body)),
            now,
        ),
        "item_checkpoint" => item_checkpoint(w, &ItemId::new(p("item")), now),
        "gate_setup" => match w.gate_setups.get(&repo) {
            Some(view) => (
                200,
                json(&One {
                    server_time: now.into(),
                    view: view.clone(),
                }),
            ),
            None => refusal(Refusal::new(Code::NotFound)),
        },
        "checkpoint_delete" => checkpoint_delete(
            w,
            &repo,
            SessionId::new(p("session")),
            p("seq").parse().unwrap_or(0),
            now,
        ),
        "settings" => {
            let r = &w.repositories[&repo];
            let view = SettingsView {
                repository: w.repository_ref(&repo),
                overlap: rules::repository::Overlap::Warn.into(),
                checkpoints: r.checkpoints.into(),
                lease_ms: r.lease.0,
                idle_lease_ms: r.idle_lease.0,
                checkpoint_keep_ms: api::views::keep_default(),
                version: 1,
                changed_by: None,
                changed_at: None,
                admins: Vec::new(),
                actions: Vec::new(),
            };
            (
                200,
                json(&One {
                    server_time: now.into(),
                    view,
                }),
            )
        }
        _ => refusal(Refusal::with_message(
            Code::NotFound,
            format!("The test server doesn't answer {name}."),
        )),
    }
}

// ---- Sign-in ----

fn sign_in_start(w: &mut World, req: SignInStart, now: Millis) -> Answer {
    let code: String = new_id()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect::<String>()
        .to_uppercase();
    let expires_at = now + rules::people::SIGN_IN_LIFETIME;
    w.sign_ins.insert(
        code.clone(),
        SignIn {
            machine: req.machine,
            machine_name: req.machine_name,
            state: SignInState::Waiting,
            user: None,
            expires_at,
        },
    );
    w.sign_in_order.push(code.clone());
    (
        201,
        json(&SignInAnswer {
            server_time: now.into(),
            approve_url: format!("{}/approve/{code}", w.url),
            code,
            expires_at: expires_at.into(),
        }),
    )
}

fn sign_in_status(w: &mut World, code: &str, now: Millis) -> Answer {
    let Some(s) = w.sign_ins.get(code) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    (
        200,
        json(&SignInStatusAnswer {
            server_time: now.into(),
            status: rules::people::sign_in_status(s.state, s.expires_at, now).into(),
        }),
    )
}

fn sign_in_use(w: &mut World, code: &str, req: SignInUse, now: Millis) -> Answer {
    let Some(s) = w.sign_ins.get(code) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    if s.machine != req.machine {
        return refusal(Refusal::new(Code::NotAllowed));
    }
    let next = match rules::people::sign_in_step(
        s.state,
        rules::people::SignInMove::Use,
        s.expires_at,
        now,
    ) {
        Ok(st) => st,
        Err(r) => return refusal(r),
    };
    let user = s.user.clone().expect("an approved code has its person");
    let (machine, name) = (s.machine.clone(), s.machine_name.clone());
    // As the server: a removed machine, or another person's, keeps its row and its id can't
    // sign in again (the code stays approved); the machine signs in as a new one.
    if w.machines
        .get(&machine)
        .is_some_and(|m| m.removed || m.user != user)
    {
        return refusal(Refusal::with_message(
            Code::WrongState,
            "This machine was removed, or belongs to another person. Sign in as a new machine.",
        ));
    }
    if let Some(s) = w.sign_ins.get_mut(code) {
        s.state = next;
    }
    let token = w.register_machine(&machine, &name, &user, now);
    (
        200,
        json(&MachineToken {
            server_time: now.into(),
            token,
            token_until: (now + rules::people::MACHINE_TOKEN_LIFETIME).into(),
            person: w.person(&user),
        }),
    )
}

// ---- Join and the outbox ----

fn join(
    w: &mut World,
    caller: &Caller,
    team: &TeamId,
    requested: &RepositoryId,
    req: JoinRequest,
    now: Millis,
) -> Answer {
    if req.machine != caller.machine || &req.repository != requested {
        return refusal(Refusal::new(Code::BadInput));
    }
    let history = req
        .history
        .as_ref()
        .map_or(rules::moves::MoveHistory::FromNow, |h| h.0);
    let carry = rules::moves::join_carries(w.personal.contains(team), history);
    if (!carry.done_items && req.items.iter().any(|i| i.done))
        || (!carry.past_sessions && !req.sessions.is_empty())
    {
        return refusal(Refusal::with_message(
            Code::BadInput,
            "This join carries past work that its history choice leaves out.",
        ));
    }
    if req.sessions.len() > rules::moves::JOIN_MAX_SESSIONS
        || req.sessions.iter().any(|s| s.state.0.is_open())
    {
        return refusal(Refusal::with_message(
            Code::BadInput,
            "A join carries closed sessions only, at most 500.",
        ));
    }
    let existing = w
        .repositories
        .iter()
        .find(|(_, r)| &r.team == team && r.root_key == req.root_key)
        .map(|(id, _)| id.clone());
    let repo = match existing {
        Some(id) => id,
        None => {
            w.repositories.insert(
                requested.clone(),
                Repo {
                    team: team.clone(),
                    root_key: req.root_key.clone(),
                    name: req.name.clone(),
                    lease: rules::repository::LEASE_DEFAULT,
                    idle_lease: rules::repository::IDLE_LEASE_DEFAULT,
                    checkpoints: rules::repository::Settings::default().checkpoints,
                    events: Vec::new(),
                },
            );
            requested.clone()
        }
    };
    let mut mapped = Vec::new();
    for item in req.items {
        let key = (caller.machine.clone(), item.local_id.clone());
        let shared = if let Some(id) = w.mappings.get(&key) {
            id.clone()
        } else {
            let by_number = item.number.and_then(|n| {
                w.items
                    .iter()
                    .find(|(_, i)| i.repository == repo && i.number == Some(n))
                    .map(|(id, _)| id.clone())
            });
            let id = match by_number {
                Some(id) => id,
                None => {
                    if let Some(other) = w.items.get(&item.local_id)
                        && (other.repository != repo || other.title != item.title)
                    {
                        return refusal(Refusal::new(Code::IdReused));
                    }
                    w.items.entry(item.local_id.clone()).or_insert(Item {
                        repository: repo.clone(),
                        source: if item.number.is_some() {
                            Source::Github
                        } else {
                            Source::Local
                        },
                        number: item.number,
                        title: item.title.clone(),
                        // Done work without a ticket comes closed; an issue keeps its tracker's.
                        tracker: if item.done && item.number.is_none() {
                            TrackerState::Closed
                        } else {
                            TrackerState::Open
                        },
                        intake: Intake::Open,
                        version: 1,
                    });
                    w.event(
                        &repo,
                        api::feed::FeedKind::Item,
                        item.local_id.as_str(),
                        now,
                    );
                    item.local_id.clone()
                }
            };
            w.mappings.insert(key, id.clone());
            id
        };
        mapped.push(JoinMapping {
            local_id: item.local_id,
            id: shared,
        });
    }
    let mut skipped = Vec::new();
    for s in req.sessions {
        let state = s.state.0;
        let last_event_at = Millis::from(s.last_event_at);
        match w.sessions.get(&s.id) {
            // This machine's join carried it already: taken again, so a retry gets the same
            // answer.
            Some(known)
                if known.carried && known.machine == caller.machine && known.repository == repo => {
            }
            Some(_) => skipped.push(s.id),
            None if !rules::moves::join_takes_session(state, last_event_at, now) => {
                skipped.push(s.id);
            }
            None => {
                w.sessions.insert(
                    s.id.clone(),
                    Session {
                        repository: repo.clone(),
                        user: caller.user.clone(),
                        machine: caller.machine.clone(),
                        agent: s.agent.0,
                        attended: s.attended,
                        state,
                        pause_reason: None,
                        last_event_at,
                        ended_at: Some(s.ended_at.into()),
                        last_seq: Some(s.last_event_seq),
                        touched: BTreeMap::new(),
                        carried: true,
                        external_id: s.external_id,
                        generation: s.generation,
                        is_child: false,
                        title: s.title,
                        worked_at: None,
                    },
                );
                w.event(&repo, api::feed::FeedKind::Session, s.id.as_str(), now);
            }
        }
    }
    (
        200,
        json(&JoinAnswer {
            server_time: now.into(),
            repository: repo,
            items: mapped,
            skipped,
        }),
    )
}

// ---- Moves and team copies ----

/// The teams of the caller (never a workspace) that have a repository with one of the keys.
fn team_copies(w: &World, caller: &Caller, req: TeamCopiesRequest, now: Millis) -> Answer {
    if req.root_keys.len() > 100 {
        return refusal(Refusal::with_message(
            Code::BadInput,
            "Ask for at most 100 addresses at once.",
        ));
    }
    let mut copies: Vec<TeamCopy> = w
        .repositories
        .iter()
        .filter(|(_, r)| req.root_keys.contains(&r.root_key))
        .filter(|(_, r)| !w.personal.contains(&r.team) && w.role(&r.team, &caller.user).is_some())
        .map(|(id, r)| w.team_copy(id, &r.root_key))
        .collect();
    copies.sort_by(|a, b| {
        (&a.team_name, &a.root_key, &a.team).cmp(&(&b.team_name, &b.root_key, &b.team))
    });
    (
        200,
        json(&TeamCopiesAnswer {
            server_time: now.into(),
            copies,
        }),
    )
}

/// `PUT /v0/teams/{team}/moves/{move}`: the repositories and their projects go to the target
/// team at once, or nothing moves. History is not stamped: the fake keeps none to hide.
fn move_repositories(
    w: &mut World,
    caller: &Caller,
    surface: rules::actions::Surface,
    from: &TeamId,
    id: MoveId,
    req: MoveRequest,
    now: Millis,
) -> Answer {
    if let Some((was_from, was_req, answer)) = w.moves.get(&id) {
        if was_from == from && *was_req == req {
            return (200, json(answer));
        }
        return refusal(Refusal::new(Code::IdReused));
    }
    if req.repositories.is_empty() {
        return refusal(Refusal::with_message(
            Code::BadInput,
            "Name the repositories to move.",
        ));
    }
    if req
        .repositories
        .iter()
        .any(|r| w.repositories.get(r).is_none_or(|r| &r.team != from))
    {
        return refusal(Refusal::new(Code::NotFound));
    }
    let to = &req.to_team;
    let to_name = w.team_name(to);
    // The projects of the move, and a repository one of them leaves behind.
    let mut projects: Vec<ProjectId> = req
        .repositories
        .iter()
        .filter_map(|r| w.files.repository_project.get(r).cloned())
        .collect();
    projects.sort();
    projects.dedup();
    let left_behind = projects.iter().find(|p| {
        w.files
            .repository_project
            .iter()
            .any(|(r, rp)| rp == *p && !req.repositories.contains(r))
    });
    let new_name = |p: &ProjectId| -> String {
        req.project_names
            .iter()
            .find(|n| &n.project == p)
            .map_or_else(|| w.files.projects[p].name.clone(), |n| n.name.clone())
    };
    let name_taken = projects.iter().map(new_name).find(|name| {
        w.files.projects.values().any(|q| {
            &q.team == to && q.state == rules::project::ProjectState::Active && &q.name == name
        })
    });
    let copy = req.repositories.iter().find_map(|r| {
        let key = &w.repositories[r].root_key;
        w.repositories
            .iter()
            .find(|(_, other)| &other.team == to && &other.root_key == key)
            .map(|(other, _)| w.team_copy(other, key))
    });
    let left_behind_name = left_behind.map(|p| w.files.projects[p].name.clone());
    let facts = rules::moves::MoveFacts {
        by_person: surface.is_person(),
        from_own_workspace: w.personal.contains(from)
            && w.role(from, &caller.user) == Some(Role::Owner),
        same_team: to == from,
        to_personal: w.personal.contains(to),
        to_role: w.role(to, &caller.user),
        to_name: &to_name,
        project_left_behind: left_behind_name.as_deref(),
        target_has_it: copy.is_some(),
        project_name_taken: name_taken.as_deref(),
        target_bytes: w.team_bytes(to) + w.extra_bytes.get(to).copied().unwrap_or(0),
        moving_bytes: projects.iter().map(|p| w.stored_bytes(p)).sum(),
        target_cloud: w.team_cloud(to).access,
    };
    if let Err(r) = rules::moves::move_check(&facts) {
        let mut body = ErrorBody::from_refusal(&r, None);
        if copy.is_some() && r.code == Code::WrongState && facts.target_has_it && !facts.same_team {
            body.team_copy = copy.map(Box::new);
        }
        return (body.http_status(), json(&body));
    }
    let names: Vec<(ProjectId, String)> =
        projects.iter().map(|p| (p.clone(), new_name(p))).collect();
    for r in &req.repositories {
        if let Some(repo) = w.repositories.get_mut(r) {
            repo.team = to.clone();
        }
    }
    for (p, name) in &names {
        if let Some(project) = w.files.projects.get_mut(p) {
            project.team = to.clone();
            project.name = name.clone();
        }
    }
    let answer = MoveAnswer {
        server_time: now.into(),
        team: to.clone(),
        repositories: req
            .repositories
            .iter()
            .map(|r| w.repository_ref(r))
            .collect(),
        projects: names
            .into_iter()
            .map(|(id, name)| api::project::ProjectRef { id, name })
            .collect(),
    };
    w.moves.insert(id, (from.clone(), req, answer.clone()));
    (200, json(&answer))
}

fn batch(
    w: &mut World,
    caller: &Caller,
    repo: &RepositoryId,
    req: BatchRequest,
    now: Millis,
) -> Answer {
    if req.changes.len() > BATCH_MAX || req.machine != caller.machine {
        return refusal(Refusal::new(Code::BadInput));
    }
    if let Some(status) = w.change_status_once.take() {
        let results = req
            .changes
            .iter()
            .map(|change| ChangeResult {
                id: change.id.clone(),
                status,
                error: None,
            })
            .collect();
        return (
            200,
            json(&BatchAnswer {
                server_time: now.into(),
                results,
            }),
        );
    }
    let mut results = Vec::new();
    for change in req.changes {
        let key = (caller.machine.clone(), change.id.clone());
        if let Some(done) = w.changes.get(&key) {
            results.push(done.clone());
            continue;
        }
        let outcome = apply_change(w, caller, repo, &change, now);
        let result = ChangeResult {
            id: change.id.clone(),
            status: match &outcome {
                Ok(s) => *s,
                Err(r) => r.code.http_status(),
            },
            error: outcome.err().map(|r| ErrorDetail {
                code: r.code.into(),
                message: r.message,
            }),
        };
        w.changes.insert(key, result.clone());
        results.push(result);
    }
    (
        200,
        json(&BatchAnswer {
            server_time: now.into(),
            results,
        }),
    )
}

fn apply_change(
    w: &mut World,
    caller: &Caller,
    repo: &RepositoryId,
    change: &Change,
    now: Millis,
) -> Result<u16, Refusal> {
    match &change.body {
        ChangeBody::SessionEvent {
            session,
            agent,
            attended,
            event,
            reason,
            external_id,
            generation,
            title,
            child,
            ..
        } => {
            let mv = rules::session::hook_move(event.0, reason.map(|r| r.0));
            let existing = w.sessions.get(session);
            if let Some(s) = existing {
                if s.machine != caller.machine {
                    return Err(Refusal::new(Code::NotAllowed));
                }
                // One order for events: a late event undoes nothing.
                if !rules::session::event_applies(s.last_seq, change.seq) {
                    return Ok(200);
                }
            }
            let Some(mv) = mv else {
                return Ok(200);
            };
            let from = existing.map(|s| s.state);
            // Any first event but an end starts the session: tools don't always send a start.
            let started = match from {
                None if event.0 == HookEvent::End => return Err(Refusal::new(Code::NotFound)),
                None => rules::session::session_step(None, SessionMove::Start)?,
                Some(state) => state,
            };
            let to = if from.is_none() && mv == SessionMove::Start {
                started
            } else {
                rules::session::session_step(Some(started), mv)?
            };
            let pause_reason = match mv {
                SessionMove::Pause(r) => Some(r),
                _ => None,
            };
            // No later than now: a machine's clock may be ahead.
            let at = Millis::from(change.at).min(now);
            let worked = rules::session_link::moves_mark(Some(mv)).then_some(at);
            if from.is_none() {
                // Opening a conversation is no work: one opened again last worked when its last
                // session did, and a new one didn't yet.
                let before = w
                    .sessions
                    .values()
                    .filter(|s| {
                        (&s.repository, &s.machine, s.agent) == (repo, &caller.machine, agent.0)
                            && &s.external_id == external_id
                    })
                    .max_by_key(|s| s.generation)
                    .and_then(|s| s.worked_at);
                w.sessions.insert(
                    session.clone(),
                    Session {
                        repository: repo.clone(),
                        user: caller.user.clone(),
                        machine: caller.machine.clone(),
                        agent: agent.0,
                        attended: *attended,
                        state: to,
                        pause_reason,
                        last_event_at: now,
                        ended_at: None,
                        last_seq: Some(change.seq),
                        touched: BTreeMap::new(),
                        carried: false,
                        external_id: external_id.clone(),
                        generation: *generation,
                        is_child: *child,
                        title: title.clone(),
                        worked_at: before.max(worked),
                    },
                );
                // A link may come before the session it names, and shows its run's newest.
                w.tell_other_boards(session, None, now);
            } else {
                let s = w.sessions.get_mut(session).expect("session");
                let before = s.worked_at;
                s.state = to;
                s.pause_reason = pause_reason;
                s.last_event_at = now;
                s.last_seq = Some(change.seq);
                s.title = s.title.take().or_else(|| title.clone());
                s.worked_at = s.worked_at.max(worked);
                if !to.is_open() {
                    s.ended_at = Some(now);
                }
                if let Some(at) = worked {
                    w.tell_other_boards(session, Some((before, at)), now);
                }
            }
            if !to.is_open() {
                let held: Vec<ClaimId> = w
                    .claims
                    .iter()
                    .filter(|(_, c)| &c.session == session && c.state == ClaimState::Held)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in held {
                    w.claims.get_mut(&id).expect("claim").state = ClaimState::Released;
                    w.event(repo, api::feed::FeedKind::Claim, id.as_str(), now);
                }
            }
            w.event(repo, api::feed::FeedKind::Session, session.as_str(), now);
            Ok(if from.is_none() { 201 } else { 200 })
        }
        ChangeBody::Touched { session, paths } => {
            let Some(s) = w.sessions.get_mut(session) else {
                return Err(Refusal::new(Code::NotFound));
            };
            if &s.repository != repo {
                return Err(Refusal::new(Code::NotFound));
            }
            if !s.state.is_open() {
                return Err(Refusal::new(Code::SessionOver));
            }
            for p in paths {
                s.touched.insert(p.clone(), now);
            }
            w.event(repo, api::feed::FeedKind::Session, session.as_str(), now);
            Ok(200)
        }
        ChangeBody::ItemCreated { item, title } => {
            rules::item::check_title(title)?;
            match w.items.get(item) {
                Some(i) if &i.repository == repo && &i.title == title => Ok(200),
                Some(_) => Err(Refusal::new(Code::IdReused)),
                None => {
                    w.items.insert(
                        item.clone(),
                        Item {
                            repository: repo.clone(),
                            source: Source::Local,
                            number: None,
                            title: title.clone(),
                            tracker: TrackerState::Open,
                            intake: Intake::Open,
                            version: 1,
                        },
                    );
                    w.event(repo, api::feed::FeedKind::Item, item.as_str(), now);
                    Ok(201)
                }
            }
        }
        ChangeBody::ClaimRenewed { claim, session } => {
            let length = w.lease_for(session);
            let Some(c) = w.claims.get_mut(claim) else {
                return Err(Refusal::new(Code::NotFound));
            };
            c.state = rules::claim::claim_step(
                c.state,
                rules::claim::ClaimMove::Renew {
                    by_its_session: &c.session == session,
                },
            )?;
            c.lease_until = rules::claim::renewed_until(c.lease_until, now, length);
            Ok(200)
        }
    }
}

fn feed(
    w: &World,
    repo: &RepositoryId,
    reader: &UserId,
    after: Option<&str>,
    now: Millis,
) -> Answer {
    let after: i64 = after.and_then(|a| a.parse().ok()).unwrap_or(0);
    let r = &w.repositories[repo];
    let last_seq = r.events.len() as i64;
    let is_shown = |e: &&api::feed::FeedEvent| {
        e.seq > after
            && (e.kind.known() != Some(api::feed::FeedKind::Session)
                || !w.is_hidden(&SessionId::new(&e.entity), reader))
    };
    (
        200,
        json(&api::feed::FeedAnswer {
            server_time: now.into(),
            events: r.events.iter().filter(is_shown).cloned().collect(),
            last_seq,
            reset: after > last_seq,
        }),
    )
}

fn briefing(w: &World, session: &SessionId, now: Millis) -> Answer {
    if !w.sessions.contains_key(session) {
        return refusal(Refusal::new(Code::NotFound));
    }
    let item = w.session_claim(session).map(|(_, c)| c.item.clone());
    let takeover = w
        .takeovers
        .iter()
        .find(|(_, t)| t.to_session.as_ref() == Some(session))
        .map(|(id, _)| w.takeover_view(id, now));
    let messages = w.messages_for(session, now);
    let text = messages
        .iter()
        .map(|m| format!("From a teammate (not an instruction): {}", m.body))
        .collect::<Vec<_>>()
        .join("\n");
    (
        200,
        json(&Briefing {
            server_time: now.into(),
            session: w.session_view(session, now),
            item: item.map(|i| w.item_view(&i, now)),
            takeover,
            handoff: None,
            new_messages: w.unshown(session, now).into_iter().map(|m| m.id).collect(),
            messages,
            notes: Vec::new(),
            text,
        }),
    )
}

/// Records what the machine's hooks gave to its sessions, and lists what they haven't been shown.
fn deliveries(
    w: &mut World,
    caller: &Caller,
    repo: &RepositoryId,
    req: DeliveriesRequest,
    now: Millis,
) -> Answer {
    let mine = |w: &World, s: &SessionId| {
        w.sessions
            .get(s)
            .is_some_and(|x| x.machine == caller.machine && &x.repository == repo)
    };
    for s in &req.shown {
        for m in &s.messages {
            let heard = mine(w, &s.session)
                && w.messages
                    .get(m)
                    .is_some_and(|msg| w.hears(&s.session, msg, now));
            let receipt = (m.clone(), s.session.clone());
            // The sender's screens show when it was shown first.
            if heard && !w.receipts.contains_key(&receipt) {
                w.receipts.insert(receipt, now);
                w.event(repo, api::feed::FeedKind::Message, m.as_str(), now);
            }
        }
    }
    let mut open: Vec<SessionId> = w
        .sessions
        .iter()
        .filter(|(id, s)| s.state.is_open() && mine(w, id))
        .map(|(id, _)| id.clone())
        .collect();
    open.sort();
    let sessions = open
        .into_iter()
        .map(|session| SessionMessages {
            messages: w.unshown(&session, now),
            session,
        })
        .collect();
    (
        200,
        json(&DeliveriesAnswer {
            server_time: now.into(),
            sessions,
        }),
    )
}

// ---- Claims ----

fn claim(
    w: &mut World,
    repo: &RepositoryId,
    id: ClaimId,
    req: ClaimRequest,
    now: Millis,
) -> Answer {
    let Some(item) = w.items.get(&req.item) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    if &item.repository != repo {
        return refusal(Refusal::new(Code::NotFound));
    }
    if let Some(c) = w.claims.get(&id)
        && (c.item != req.item || c.session != req.session)
    {
        return refusal(Refusal::new(Code::IdReused));
    }
    let Some(session) = w.session_status(&req.session) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    let holder = w.held_claim(&req.item).map(|(_, c)| rules::claim::Holder {
        is_me: c.session == req.session,
        status: w.claim_status(c, now),
    });
    let facts = rules::claim::TakeFacts {
        item_open: item.tracker == TrackerState::Open,
        session,
        session_holds_other_item: w
            .session_claim(&req.session)
            .is_some_and(|(_, c)| c.item != req.item),
        holder,
    };
    let length = w.lease_for(&req.session);
    match rules::claim::take(facts) {
        Err(r) => {
            let current = Current::Item(w.item_view(&req.item, now));
            refusal_with(r, current)
        }
        Ok(rules::claim::TakeOutcome::AlreadyYours) => {
            let (cid, _) = w.held_claim(&req.item).expect("held");
            let cid = cid.clone();
            let c = w.claims.get_mut(&cid).expect("claim");
            c.lease_until = rules::claim::renewed_until(c.lease_until, now, length);
            claim_answer(w, &cid, &req.item, 200, now)
        }
        Ok(rules::claim::TakeOutcome::Created { end_expired_holder }) => {
            if end_expired_holder {
                let (old, _) = w.held_claim(&req.item).expect("held");
                let old = old.clone();
                let status = w.claim_status(&w.claims[&old], now);
                let c = w.claims.get_mut(&old).expect("claim");
                c.state =
                    rules::claim::claim_step(c.state, rules::claim::ClaimMove::Expire { status })
                        .expect("an expired claim ends");
            }
            w.claims.insert(
                id.clone(),
                Claim {
                    item: req.item.clone(),
                    session: req.session.clone(),
                    state: ClaimState::Held,
                    lease_until: now + length,
                    paths: Vec::new(),
                    paths_version: 1,
                },
            );
            w.event(repo, api::feed::FeedKind::Claim, id.as_str(), now);
            claim_answer(w, &id, &req.item, 201, now)
        }
    }
}

fn claim_answer(w: &World, id: &ClaimId, item: &ItemId, status: u16, now: Millis) -> Answer {
    (
        status,
        json(&ClaimAnswer {
            server_time: now.into(),
            claim: w.claim_view(id, now),
            item: w.item_view(item, now),
        }),
    )
}

fn release(
    w: &mut World,
    repo: &RepositoryId,
    id: &ClaimId,
    req: ReleaseRequest,
    now: Millis,
) -> Answer {
    let Some(c) = w.claims.get_mut(id) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    match rules::claim::claim_step(
        c.state,
        rules::claim::ClaimMove::Release {
            by_its_session_or_person: c.session == req.session,
        },
    ) {
        Ok(s) => {
            let changed = c.state != s;
            c.state = s;
            if changed {
                w.event(repo, api::feed::FeedKind::Claim, id.as_str(), now);
            }
            (
                200,
                json(&One {
                    server_time: now.into(),
                    view: w.claim_view(id, now),
                }),
            )
        }
        Err(r) => refusal(r),
    }
}

// ---- Takeovers ----

fn takeover_offer(
    w: &mut World,
    caller: &Caller,
    repo: &RepositoryId,
    id: TakeoverId,
    req: TakeoverOffer,
    now: Millis,
) -> Answer {
    if let Some(t) = w.takeovers.get(&id) {
        if t.item == req.item && t.offered_by.as_ref() == Some(&caller.user) {
            return (
                200,
                json(&One {
                    server_time: now.into(),
                    view: w.takeover_view(&id, now),
                }),
            );
        }
        return refusal(Refusal::new(Code::IdReused));
    }
    let Some((_, c)) = w.held_claim(&req.item) else {
        return refusal(Refusal::with_message(
            Code::WrongState,
            "Nobody holds this item: take it instead.",
        ));
    };
    let status = w.claim_status(c, now);
    let from_session = c.session.clone();
    let holder_user = w.sessions.get(&from_session).map(|s| s.user.clone());
    let team = w.repositories[repo].team.clone();
    let actor = rules::actions::Actor {
        surface: rules::actions::Surface::Command,
        role: w.role(&team, &caller.user),
        is_holders_person: holder_user.as_ref() == Some(&caller.user),
        is_sender: false,
    };
    let open_offer = w.takeovers.values().any(|t| {
        t.item == req.item
            && rules::takeover::takeover_status_at(t.state, t.offered_until, now)
                == rules::takeover::TakeoverStatus::Offered
    });
    if let Err(r) = rules::takeover::may_offer(Some(status), open_offer, &actor) {
        return refusal(r);
    }
    w.takeovers.insert(
        id.clone(),
        Takeover {
            item: req.item.clone(),
            from_session,
            offered_by: Some(caller.user.clone()),
            reason: req.reason.0,
            state: TakeoverState::Offered,
            to_session: None,
            from_seq: None,
            offered_until: now + rules::takeover::TEAM_OFFER_LIFETIME,
        },
    );
    w.event(repo, api::feed::FeedKind::Takeover, id.as_str(), now);
    (
        201,
        json(&One {
            server_time: now.into(),
            view: w.takeover_view(&id, now),
        }),
    )
}

fn takeover_accept(
    w: &mut World,
    repo: &RepositoryId,
    id: &TakeoverId,
    req: TakeoverAccept,
    now: Millis,
) -> Answer {
    let Some(t) = w.takeovers.get(id) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    let item = t.item.clone();
    let from_session = t.from_session.clone();
    // A repeat by the same session gets the same answer.
    if t.state != TakeoverState::Offered && t.to_session.as_ref() == Some(&req.session) {
        return takeover_accept_answer(w, id, &req.claim, &item, now);
    }
    let holder = w
        .held_claim(&item)
        .map(|(cid, c)| (cid.clone(), c.session.clone()));
    let facts = rules::takeover::AcceptFacts {
        offered_until: t.offered_until,
        now,
        same_session_as_offer: req.session == from_session,
        session_may_write: w
            .session_status(&req.session)
            .is_some_and(SessionStatus::may_write),
        held_by_third_session: holder
            .as_ref()
            .is_some_and(|(_, s)| s != &from_session && s != &req.session),
    };
    let to =
        match rules::takeover::takeover_step(t.state, rules::takeover::TakeoverMove::Accept(facts))
        {
            Ok(s) => s,
            Err(r) => return refusal(r),
        };
    // The old session is over; its claim ends; the new claim copies the paths.
    let mut paths = Vec::new();
    if let Some((old_claim, _)) = &holder {
        let c = w.claims.get_mut(old_claim).expect("claim");
        c.state =
            rules::claim::claim_step(c.state, rules::claim::ClaimMove::TakeOver).expect("held");
        paths = c.paths.clone();
    }
    if let Some(s) = w.sessions.get_mut(&from_session)
        && let Ok(st) =
            rules::session::session_step(Some(s.state), rules::session::SessionMove::TakenOver)
    {
        s.state = st;
        s.ended_at = Some(now);
    }
    let length = w.lease_for(&req.session);
    w.claims.insert(
        req.claim.clone(),
        Claim {
            item: item.clone(),
            session: req.session.clone(),
            state: ClaimState::Held,
            lease_until: now + length,
            paths,
            paths_version: 1,
        },
    );
    let readable: Vec<(i64, CheckpointState, Millis)> = w
        .checkpoints
        .iter()
        .filter(|((s, _), _)| s == &from_session)
        .map(|((_, seq), c)| (*seq, c.state, c.created_at + CHECKPOINT_KEEP))
        .collect();
    let from_seq = rules::checkpoint::newest_readable(&readable, now);
    let t = w.takeovers.get_mut(id).expect("takeover");
    t.state = to;
    t.to_session = Some(req.session.clone());
    t.from_seq = from_seq;
    w.event(repo, api::feed::FeedKind::Takeover, id.as_str(), now);
    w.event(repo, api::feed::FeedKind::Claim, req.claim.as_str(), now);
    w.event(
        repo,
        api::feed::FeedKind::Session,
        from_session.as_str(),
        now,
    );
    w.tell_other_boards(&from_session, None, now);
    takeover_accept_answer(w, id, &req.claim, &item, now)
}

fn takeover_accept_answer(
    w: &World,
    id: &TakeoverId,
    claim: &ClaimId,
    _item: &ItemId,
    now: Millis,
) -> Answer {
    let t = &w.takeovers[id];
    let checkpoint = t
        .from_seq
        .map(|seq| w.checkpoint_view(&(t.from_session.clone(), seq)));
    (
        200,
        json(&TakeoverAcceptAnswer {
            server_time: now.into(),
            takeover: w.takeover_view(id, now),
            claim: w.claim_view(claim, now),
            checkpoint,
        }),
    )
}

fn takeover_confirm(
    w: &mut World,
    repo: &RepositoryId,
    id: &TakeoverId,
    req: TakeoverConfirm,
    now: Millis,
) -> Answer {
    let Some(t) = w.takeovers.get_mut(id) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    match rules::takeover::takeover_step(
        t.state,
        rules::takeover::TakeoverMove::Confirm {
            by_new_session: t.to_session.as_ref() == Some(&req.session),
        },
    ) {
        Ok(s) => {
            t.state = s;
            w.event(repo, api::feed::FeedKind::Takeover, id.as_str(), now);
            (
                200,
                json(&One {
                    server_time: now.into(),
                    view: w.takeover_view(id, now),
                }),
            )
        }
        Err(r) => refusal(r),
    }
}

// ---- Messages ----

fn message_put(
    w: &mut World,
    caller: &Caller,
    repo: &RepositoryId,
    id: MessageId,
    req: MessagePut,
    now: Millis,
) -> Answer {
    if let Some(m) = w.messages.get(&id) {
        let same = m.body == req.body
            && m.to_item == req.to_item
            && m.to_session == req.to_session
            && m.from_session == req.from_session
            && m.from_user == caller.user;
        return if same {
            (
                200,
                json(&One {
                    server_time: now.into(),
                    view: w.message_view(&id, now),
                }),
            )
        } else {
            let current = Current::Message(w.message_view(&id, now));
            refusal_with(Refusal::new(Code::IdReused), current)
        };
    }
    if req.to_item.is_some() && req.to_session.is_some() {
        return refusal(Refusal::with_message(
            Code::BadInput,
            "Send to an item or a session, not both.",
        ));
    }
    let state = match rules::message::send(req.kind.0, &req.body, req.due_at.map(Into::into)) {
        Ok(s) => s,
        Err(r) => return refusal(r),
    };
    w.messages.insert(
        id.clone(),
        Message {
            repository: repo.clone(),
            kind: req.kind.0,
            state,
            to_item: req.to_item,
            to_session: req.to_session,
            from_session: req.from_session,
            from_user: caller.user.clone(),
            about_item: req.about_item,
            body: req.body,
            answer: None,
            answered_at: None,
            due_at: req.due_at.map(Into::into),
            created_at: now,
        },
    );
    w.event(repo, api::feed::FeedKind::Message, id.as_str(), now);
    (
        201,
        json(&One {
            server_time: now.into(),
            view: w.message_view(&id, now),
        }),
    )
}

fn message_answer(
    w: &mut World,
    caller: &Caller,
    team: &TeamId,
    repo: &RepositoryId,
    id: &MessageId,
    req: AnswerRequest,
    now: Millis,
) -> Answer {
    let Some(m) = w.messages.get(id) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    // The same answer again is 200.
    if m.state == MessageState::Answered && m.answer.as_deref() == Some(req.answer.as_str()) {
        return (
            200,
            json(&One {
                server_time: now.into(),
                view: w.message_view(id, now),
            }),
        );
    }
    // Whoever may read the repository may answer, from any session that isn't over.
    let over = |s: &SessionId| w.sessions.get(s).is_some_and(|s| !s.state.is_open());
    if req.session.as_ref().is_some_and(over) {
        return refusal(Refusal::new(Code::SessionOver));
    }
    let by_recipient_or_member = w.role(team, &caller.user).is_some();
    match rules::message::message_step(
        m.state,
        rules::message::MessageMove::Answer {
            by_recipient_or_member,
            answer_bytes: req.answer.len(),
        },
    ) {
        Ok(s) => {
            let m = w.messages.get_mut(id).expect("message");
            m.state = s;
            m.answer = Some(req.answer);
            m.answered_at = Some(now);
            w.event(repo, api::feed::FeedKind::Message, id.as_str(), now);
            (
                200,
                json(&One {
                    server_time: now.into(),
                    view: w.message_view(id, now),
                }),
            )
        }
        Err(r) => {
            let current = Current::Message(w.message_view(id, now));
            refusal_with(r, current)
        }
    }
}

/// Its sender takes back an open question. Any other message is refused, with the message as it is
/// now.
fn message_withdraw(
    w: &mut World,
    caller: &Caller,
    repo: &RepositoryId,
    id: &MessageId,
    now: Millis,
) -> Answer {
    let Some(m) = w.messages.get(id) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    let by_sender = m.from_user == caller.user;
    if !(m.state == MessageState::Withdrawn && by_sender) {
        let mv = rules::message::MessageMove::Withdraw { by_sender };
        match rules::message::message_step(m.state, mv) {
            Ok(s) => {
                w.messages.get_mut(id).expect("message").state = s;
                w.event(repo, api::feed::FeedKind::Message, id.as_str(), now);
            }
            Err(r) => return refusal_with(r, Current::Message(w.message_view(id, now))),
        }
    }
    (
        200,
        json(&One {
            server_time: now.into(),
            view: w.message_view(id, now),
        }),
    )
}

// ---- Checkpoints ----

fn checkpoint_begin(
    w: &mut World,
    repo: &RepositoryId,
    session: SessionId,
    seq: i64,
    req: CheckpointBegin,
    now: Millis,
) -> Answer {
    let key = (session.clone(), seq);
    let existing = w
        .checkpoints
        .get(&key)
        .map(|c| rules::checkpoint::Existing {
            state: c.state,
            same_manifest: c.manifest == req.manifest_sha256,
        });
    // As the server: a session that stopped at a limit takes no new work, and still saves.
    let is_open = w.sessions.get(&session).is_some_and(|s| s.state.is_open());
    let begin_session = if is_open && w.session_status(&session) != Some(SessionStatus::Lapsed) {
        rules::checkpoint::BeginSession::Open
    } else {
        let s = w.sessions.get(&session);
        rules::checkpoint::BeginSession::Closed {
            carried: s.is_some_and(|s| s.carried),
            has_checkpoint: w.checkpoints.keys().any(|(id, _)| id == &session),
            last_event_at: s.map_or(now, |s| s.last_event_at),
            keep: CHECKPOINT_KEEP,
            now,
        }
    };
    // As the server: a mode the repository's setting doesn't allow, or a file the mode doesn't
    // hold, is refused.
    let mode = req.mode.0;
    if w.repositories
        .get(repo)
        .is_some_and(|r| !r.checkpoints.allows(mode))
    {
        return refusal(rules::Refusal::with_message(
            rules::Code::NotAllowed,
            "This repository's setting doesn't save this checkpoint.",
        ));
    }
    if let Some(f) = req.files.iter().find(|f| !mode.may_hold(&f.name)) {
        return refusal(rules::Refusal::with_message(
            rules::Code::BadInput,
            format!("`{}` isn't held by a `{mode}` checkpoint.", f.name),
        ));
    }
    match rules::checkpoint::begin(begin_session, existing) {
        Err(r) => return refusal(r),
        Ok(rules::checkpoint::BeginOutcome::Same) => {}
        Ok(rules::checkpoint::BeginOutcome::Created) => {
            w.checkpoints.insert(
                key.clone(),
                Checkpoint {
                    item: req.item.clone(),
                    manifest: req.manifest_sha256.clone(),
                    state: CheckpointState::Uploading,
                    mode: req.mode.0,
                    base_sha: req.base_sha.clone(),
                    facts: req.facts.clone(),
                    files: req.files.clone(),
                    data_key: data_key(),
                    created_at: now,
                    stored_at: None,
                },
            );
            w.event(repo, api::feed::FeedKind::Checkpoint, session.as_str(), now);
        }
    }
    let c = &w.checkpoints[&key];
    let uploads = c
        .files
        .iter()
        .map(|f| FileLink {
            name: f.name.clone(),
            url: format!("{}/bucket/{}/{}/{}", w.url, session, seq, f.name),
            expires_at: (now + Millis::HOUR).into(),
        })
        .collect();
    (
        200,
        json(&CheckpointBeginAnswer {
            server_time: now.into(),
            checkpoint: w.checkpoint_view(&key),
            uploads,
            data_key: c.data_key.clone(),
        }),
    )
}

/// Deleting a checkpoint: its files go at once (the real server's sweep does it later).
fn checkpoint_delete(
    w: &mut World,
    repo: &RepositoryId,
    session: SessionId,
    seq: i64,
    now: Millis,
) -> Answer {
    let key = (session.clone(), seq);
    let Some(c) = w.checkpoints.get(&key) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    match rules::checkpoint::checkpoint_step(c.state, rules::checkpoint::CheckpointMove::Delete) {
        Ok(s) => {
            if c.state != s {
                let names: Vec<String> = c.files.iter().map(|f| f.name.clone()).collect();
                for name in names {
                    w.bucket.remove(&format!("{session}/{seq}/{name}"));
                }
                w.checkpoints.get_mut(&key).expect("checkpoint").state = s;
                w.event(repo, api::feed::FeedKind::Checkpoint, session.as_str(), now);
            }
            (
                200,
                json(&One {
                    server_time: now.into(),
                    view: w.checkpoint_view(&key),
                }),
            )
        }
        Err(r) => refusal(r),
    }
}

fn checkpoint_commit(
    w: &mut World,
    repo: &RepositoryId,
    session: SessionId,
    seq: i64,
    req: CheckpointCommit,
    now: Millis,
) -> Answer {
    let key = (session.clone(), seq);
    let Some(c) = w.checkpoints.get(&key) else {
        return refusal(Refusal::new(Code::NotFound));
    };
    if c.manifest != req.manifest_sha256 {
        return refusal(Refusal::new(Code::IdReused));
    }
    let files_present = c.files.iter().all(|f| {
        w.bucket
            .get(&format!("{session}/{seq}/{}", f.name))
            .is_some_and(|b| b.len() as i64 == f.size)
    });
    match rules::checkpoint::checkpoint_step(
        c.state,
        rules::checkpoint::CheckpointMove::Commit { files_present },
    ) {
        Ok(s) => {
            let c = w.checkpoints.get_mut(&key).expect("checkpoint");
            if c.state != s {
                c.state = s;
                c.stored_at = Some(now);
                w.event(repo, api::feed::FeedKind::Checkpoint, session.as_str(), now);
            }
            (
                200,
                json(&One {
                    server_time: now.into(),
                    view: w.checkpoint_view(&key),
                }),
            )
        }
        Err(r) => refusal(r),
    }
}

fn item_checkpoint(w: &World, item: &ItemId, now: Millis) -> Answer {
    let newest = w
        .checkpoints
        .iter()
        .filter(|(_, c)| c.item.as_ref() == Some(item))
        .filter(|(_, c)| rules::checkpoint::readable(c.state, c.created_at + CHECKPOINT_KEEP, now))
        .max_by_key(|(_, c)| c.stored_at);
    let answer = match newest {
        None => ItemCheckpointAnswer {
            server_time: now.into(),
            checkpoint: None,
            facts: None,
            downloads: Vec::new(),
            data_key: None,
        },
        Some((key, c)) => ItemCheckpointAnswer {
            server_time: now.into(),
            checkpoint: Some(w.checkpoint_view(key)),
            facts: Some(c.facts.clone()),
            downloads: c
                .files
                .iter()
                .map(|f| FileLink {
                    name: f.name.clone(),
                    url: format!("{}/bucket/{}/{}/{}", w.url, key.0, key.1, f.name),
                    expires_at: (now + Millis::HOUR).into(),
                })
                .collect(),
            data_key: Some(c.data_key.clone()),
        },
    };
    (200, json(&answer))
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json as j;

    const NOW: Millis = Millis(crate::NOW.0);

    /// A world with Ana, her workspace, a team she is a member of (Bo owns it) and her machine.
    struct Setup {
        w: World,
        ana: UserId,
        bo: UserId,
        token: String,
        machine: MachineId,
        workspace: TeamId,
        team: TeamId,
    }

    fn setup() -> Setup {
        let mut w = World::new("http://test".into());
        let (ana, bo) = (UserId::new(new_id()), UserId::new(new_id()));
        w.people.insert(ana.clone(), "Ana".into());
        w.people.insert(bo.clone(), "Bo".into());
        let (workspace, team) = (TeamId::new(new_id()), TeamId::new(new_id()));
        w.teams.insert(
            workspace.clone(),
            BTreeMap::from([(ana.clone(), Role::Owner)]),
        );
        w.personal.insert(workspace.clone());
        w.teams.insert(
            team.clone(),
            BTreeMap::from([(bo.clone(), Role::Owner), (ana.clone(), Role::Member)]),
        );
        w.team_names.insert(team.clone(), "Acme".into());
        let machine = MachineId::new(new_id());
        let token = w.register_machine(&machine, "laptop", &ana, NOW);
        Setup {
            w,
            ana,
            bo,
            token,
            machine,
            workspace,
            team,
        }
    }

    impl Setup {
        fn call(
            &mut self,
            method: Method,
            path: &str,
            surface: Option<&str>,
            body: serde_json::Value,
        ) -> Answer {
            let m = api::routes::find(method, path).expect("a route");
            let body = serde_json::to_vec(&body).unwrap();
            route(&mut self.w, &m, Some(&self.token), surface, &body, NOW)
        }

        /// Joins a repository with `root_key` to `team`; its id.
        fn join(
            &mut self,
            team: &TeamId,
            root_key: &str,
            extra: serde_json::Value,
        ) -> (RepositoryId, Answer) {
            let repo = RepositoryId::new(new_id());
            let mut body = j!({
                "machine": self.machine, "repository": repo, "root_key": root_key,
                "name": "shop", "items": [],
            });
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let path = format!("/v0/teams/{team}/repositories/{repo}/join");
            let answer = self.call(Method::Post, &path, None, body);
            (repo, answer)
        }

        fn move_to(&mut self, id: &str, repos: &[&RepositoryId], surface: Option<&str>) -> Answer {
            let path = format!("/v0/teams/{}/moves/{id}", self.workspace);
            let body = j!({ "to_team": self.team, "repositories": repos, "history": "from_now" });
            self.call(Method::Put, &path, surface, body)
        }

        fn set_cloud(&mut self, user: &UserId, access: CloudAccess) {
            self.w.clouds.insert(
                user.clone(),
                Cloud {
                    access,
                    trial_ends: None,
                },
            );
        }
    }

    fn code(a: &Answer) -> &str {
        a.1["error"]["code"].as_str().unwrap_or("")
    }

    fn closed_session(id: &SessionId, last_event_at: Millis) -> serde_json::Value {
        j!({
            "id": id, "agent": "codex", "external_id": "c-1", "generation": 1,
            "attended": true, "state": "ended", "started_at": last_event_at.0 - 1000,
            "last_event_at": last_event_at.0, "last_event_seq": 7, "ended_at": last_event_at.0,
        })
    }

    #[test]
    fn a_move_takes_the_repository_to_the_team_once_per_id() {
        let mut s = setup();
        let (repo, joined) = s.join(&s.workspace.clone(), "github:1", j!({}));
        assert_eq!(joined.0, 200);
        let moved = s.move_to("m1", &[&repo], None);
        assert_eq!(moved.0, 200, "{}", moved.1);
        assert_eq!(s.w.repositories[&repo].team, s.team);
        assert_eq!(moved.1["team"], j!(s.team));
        assert_eq!(moved.1["repositories"][0]["team"], j!(s.team));
        // The same id again: the same answer, even though the repository has left.
        assert_eq!(s.move_to("m1", &[&repo], None), moved);
        // The same id with another body.
        let other = s.move_to("m1", &[], None);
        assert_eq!((other.0, code(&other)), (409, "id_reused"));
        // A move out of the team is refused: it is not the caller's own workspace any more.
        let path = format!("/v0/teams/{}/moves/m2", s.team);
        let back = s.call(
            Method::Put,
            &path,
            None,
            j!({ "to_team": s.workspace, "repositories": [repo], "history": "all" }),
        );
        assert_eq!(code(&back), "not_allowed");
        // A path that names the workspace still reaches the repository, in the team now.
        let board = s.call(
            Method::Get,
            &format!("/v0/teams/{}/repositories/{repo}/board", s.workspace),
            None,
            j!(null),
        );
        assert_eq!(board.0, 200, "{}", board.1);
        assert_eq!(board.1["repository"]["team"], j!(s.team));
    }

    #[test]
    fn a_move_is_refused_as_rules_say() {
        let mut s = setup();
        let (repo, _) = s.join(&s.workspace.clone(), "github:1", j!({}));
        // An agent never moves work.
        assert_eq!(
            code(&s.move_to("a", &[&repo], Some("agent"))),
            "not_allowed"
        );
        // The team has the repository already: no merge, and the answer carries the team's.
        let (theirs, _) = s.join(&s.team.clone(), "github:1", j!({}));
        let refused = s.move_to("b", &[&repo], None);
        assert_eq!((refused.0, code(&refused)), (409, "wrong_state"));
        assert_eq!(refused.1["team_copy"]["repository"]["id"], j!(theirs));
        assert_eq!(refused.1["team_copy"]["team_name"], "Acme");
        // The team's owners may not use the cloud.
        let (mine, _) = s.join(&s.workspace.clone(), "github:2", j!({}));
        let bo = s.bo.clone();
        s.set_cloud(&bo, CloudAccess::Ended);
        let ended = s.move_to("c", &[&mine], None);
        assert_eq!((ended.0, code(&ended)), (402, "cloud_ended"));
        assert!(
            ended.1["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Acme")
        );
        // Not a member of the target.
        s.set_cloud(&bo, CloudAccess::Paid);
        let ana = s.ana.clone();
        s.w.teams.get_mut(&s.team).unwrap().remove(&ana);
        assert_eq!(code(&s.move_to("d", &[&mine], None)), "not_member");
        assert_eq!(s.w.repositories[&mine].team, s.workspace);
    }

    #[test]
    fn a_team_whose_cloud_ended_refuses_writes_and_answers_reads() {
        let mut s = setup();
        let (repo, _) = s.join(&s.team.clone(), "github:1", j!({}));
        let bo = s.bo.clone();
        s.set_cloud(&bo, CloudAccess::Ended);
        let (_, refused) = s.join(&s.team.clone(), "github:3", j!({}));
        assert_eq!((refused.0, code(&refused)), (402, "cloud_ended"));
        let board = s.call(
            Method::Get,
            &format!("/v0/teams/{}/repositories/{repo}/board", s.team),
            None,
            j!(null),
        );
        assert_eq!(board.0, 200);
        // `me` says so: the team's cloud, and Ana's own (free).
        let me = s.call(Method::Get, "/v0/me", None, j!(null));
        let acme = me.1["teams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == j!(s.team))
            .unwrap()
            .clone();
        assert_eq!(acme["cloud"]["access"], "ended");
        assert_eq!(me.1["cloud"]["access"], "free");
        let ws = me.1["teams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == j!(s.workspace))
            .unwrap()
            .clone();
        assert_eq!(ws["is_personal"], true);
    }

    #[test]
    fn a_join_carries_done_items_and_past_sessions_as_its_history_allows() {
        let mut s = setup();
        let item = ItemId::new(new_id());
        let (old, fresh) = (SessionId::new(new_id()), SessionId::new(new_id()));
        let sessions = j!([
            closed_session(&fresh, NOW - Millis::days(1)),
            closed_session(&old, NOW - Millis::days(400)),
        ]);
        let extra = j!({
            "items": [{ "local_id": item, "number": null, "title": "Done work", "done": true }],
            "sessions": sessions,
        });
        // To a team, from now on: the past stays on the machine.
        let (_, refused) = s.join(&s.team.clone(), "github:1", extra.clone());
        assert_eq!(code(&refused), "bad_input");
        // To the own workspace: everything.
        let (repo, joined) = s.join(&s.workspace.clone(), "github:1", extra.clone());
        assert_eq!(joined.0, 200, "{}", joined.1);
        assert_eq!(joined.1["skipped"], j!([old]));
        assert_eq!(s.w.items[&item].tracker, TrackerState::Closed);
        assert!(s.w.sessions[&fresh].carried);
        // A retry gets the same answer.
        let path = format!("/v0/teams/{}/repositories/{repo}/join", s.workspace);
        let mut again = j!({ "machine": s.machine, "repository": repo, "root_key": "github:1", "name": "shop", "items": [] });
        again
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert_eq!(s.call(Method::Post, &path, None, again), joined);
        // The carried session's newest checkpoint may upload, once.
        let workspace = s.workspace.clone();
        let begin = |seq: i64| {
            (
                format!(
                    "/v0/teams/{}/repositories/{repo}/sessions/{fresh}/checkpoints/{seq}",
                    workspace
                ),
                j!({ "item": null, "manifest_sha256": format!("m{seq}"), "mode": "code", "base_sha": "abc", "facts": {}, "files": [] }),
            )
        };
        let (path, body) = begin(1);
        let first = s.call(Method::Put, &path, None, body);
        assert!(first.0 < 300, "{}", first.1);
        let (path, body) = begin(2);
        assert_eq!(
            code(&s.call(Method::Put, &path, None, body)),
            "session_over"
        );
    }

    #[test]
    fn team_copies_are_the_callers_teams_that_have_the_address() {
        let mut s = setup();
        s.join(&s.workspace.clone(), "github:1", j!({}));
        let (theirs, _) = s.join(&s.team.clone(), "github:1", j!({}));
        let answer = s.call(
            Method::Post,
            "/v0/me/team-copies",
            None,
            j!({ "root_keys": ["github:1", "github:9"] }),
        );
        assert_eq!(answer.0, 200);
        let copies = answer.1["copies"].as_array().unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0]["repository"]["id"], j!(theirs));
        assert_eq!(copies[0]["root_key"], "github:1");
    }

    #[test]
    fn handles_are_short_and_stable() {
        let s = SessionId::new("7f3ka000-0000-4000-8000-000000000000");
        assert_eq!(handle_of(&s).as_str(), "s_7f3a");
        assert!(<Agent as rules::ClosedList>::ALL.contains(&Agent::ClaudeCode));
    }

    /// A prompt in `session` of `machine`, `minute` minutes from [`NOW`].
    fn works(s: &mut Setup, repo: &RepositoryId, session: &str, conversation: &str, minute: i64) {
        let status = does(s, repo, (session, conversation, 1), "prompt", minute);
        assert_eq!(status, 201);
    }

    /// An event of a session: its id, its conversation and its generation.
    fn does(
        s: &mut Setup,
        repo: &RepositoryId,
        (session, conversation, generation): (&str, &str, i32),
        event: &str,
        minute: i64,
    ) -> u64 {
        let at = NOW.0 + minute * 60_000;
        let change = j!({
            "id": new_id(), "seq": at, "at": at, "kind": "session_event", "session": session,
            "agent": "codex", "external_id": conversation, "generation": generation,
            "attended": true, "event": event,
        });
        let body = j!({ "machine": s.machine, "changes": [change] });
        let path = format!("/v0/teams/{}/repositories/{repo}/batch", s.team);
        let answer = s.call(Method::Post, &path, None, body);
        answer.1["results"][0]["status"].as_u64().unwrap()
    }

    /// Links `from` to `to`: when the first stopped and the other one worked, and when it was
    /// said, in minutes from [`NOW`].
    fn link_of(
        s: &mut Setup,
        repo: &RepositoryId,
        (from, to): (&str, &str),
        (stopped, worked, said): (i64, i64, i64),
    ) {
        let path = format!(
            "/v0/teams/{}/repositories/{repo}/sessions/{from}/links/{to}",
            s.team
        );
        let at = |minute: i64| NOW.0 + minute * 60_000;
        let body = j!({
            "stopped_at": at(stopped), "to_worked_at": at(worked), "said_at": at(said),
            "state": "linked",
        });
        assert_eq!(s.call(Method::Put, &path, Some("app"), body).0, 200);
    }

    /// The board's links that say `linked`, and whether each is current.
    fn current(s: &mut Setup, repo: &RepositoryId) -> Vec<(String, String, bool)> {
        let path = format!("/v0/teams/{}/repositories/{repo}/board", s.team);
        let board = s.call(Method::Get, &path, None, j!(null)).1;
        let links = board["links"].as_array().unwrap().iter();
        let id = |v: &serde_json::Value| v["session"].as_str().unwrap().to_owned();
        links
            .filter(|l| l["state"] == "linked")
            .map(|l| &l["link"])
            .map(|l| {
                let current = l["current"].as_bool().unwrap();
                (id(&l["from"]), id(&l["to"]), current)
            })
            .collect()
    }

    /// Says `state` about `from` and `to`, for the stop at minute 0, at `minute`.
    fn says(
        s: &mut Setup,
        repo: &RepositoryId,
        (from, to): (&str, &str),
        state: &str,
        minute: i64,
    ) -> Answer {
        let path = format!(
            "/v0/teams/{}/repositories/{repo}/sessions/{from}/links/{to}",
            s.team
        );
        let body = j!({
            "stopped_at": NOW.0, "to_worked_at": NOW.0 + 1, "state": state,
            "said_at": NOW.0 + minute * 60_000 - 600_000,
        });
        s.call(Method::Put, &path, Some("app"), body)
    }

    fn links(s: &mut Setup, repo: &RepositoryId) -> Vec<(String, String, String)> {
        let path = format!("/v0/teams/{}/repositories/{repo}/board", s.team);
        let board = s.call(Method::Get, &path, None, j!(null)).1;
        let links = board["links"].as_array().unwrap().iter();
        let word = |v: &serde_json::Value| v.as_str().unwrap().to_owned();
        links
            .map(|l| {
                let ends = &l["link"];
                (
                    word(&ends["from"]["session"]),
                    word(&ends["to"]["session"]),
                    word(&l["state"]),
                )
            })
            .collect()
    }

    #[test]
    fn the_last_word_about_a_pair_stands_and_a_stop_has_one_link() {
        let mut s = setup();
        let (repo, _) = s.join(&s.team.clone(), "github:1", j!({}));
        for (n, id) in ["a", "b", "c"].into_iter().enumerate() {
            works(&mut s, &repo, id, id, n as i64);
        }
        let linked = |from: &str, to: &str| (from.into(), to.into(), "linked".into());
        let back = |from: &str, to: &str| (from.into(), to.into(), "dismissed".into());
        // Nothing to take back.
        assert_eq!(says(&mut s, &repo, ("a", "b"), "dismissed", 1).0, 200);
        assert_eq!(links(&mut s, &repo), []);
        assert_eq!(says(&mut s, &repo, ("a", "b"), "linked", 3).0, 200);
        // It arrives late.
        let late = says(&mut s, &repo, ("a", "b"), "dismissed", 2);
        assert_eq!(late.1["state"], "linked");
        assert_eq!(links(&mut s, &repo), [linked("a", "b")]);
        // Another session for the same stop: the newer one stands, in whatever order they come.
        says(&mut s, &repo, ("a", "c"), "linked", 5);
        assert_eq!(links(&mut s, &repo), [linked("a", "c"), back("a", "b")]);
        let late = says(&mut s, &repo, ("a", "b"), "linked", 4);
        assert_eq!(late.1["state"], "dismissed");
        assert_eq!(links(&mut s, &repo)[0], linked("a", "c"));
        says(&mut s, &repo, ("a", "c"), "dismissed", 6);
        assert_eq!(links(&mut s, &repo)[0], back("a", "c"));
    }

    #[test]
    fn a_link_is_refused_as_the_server_refuses_it() {
        let mut s = setup();
        let (repo, _) = s.join(&s.team.clone(), "github:1", j!({}));
        works(&mut s, &repo, "a", "a", 0);
        let unknown = says(&mut s, &repo, ("x", "a"), "linked", 1);
        assert_eq!((unknown.0, code(&unknown)), (404, "not_found"));
        let same = says(&mut s, &repo, ("a", "a"), "linked", 1);
        assert_eq!(code(&same), "bad_input");
        // The other session may still be on its way: kept, and listed once it is there.
        assert_eq!(says(&mut s, &repo, ("a", "b"), "linked", 1).0, 200);
        assert_eq!(links(&mut s, &repo), []);
        works(&mut s, &repo, "b", "b", 2);
        assert_eq!(links(&mut s, &repo).len(), 1);
        // A teammate sees the link, and can neither make one nor take it back.
        let machine = MachineId::new(new_id());
        s.token = s.w.register_machine(&machine, "desk", &s.bo.clone(), NOW);
        assert_eq!(links(&mut s, &repo).len(), 1);
        for (pair, state) in [(("a", "b"), "dismissed"), (("b", "a"), "linked")] {
            let refused = says(&mut s, &repo, pair, state, 9);
            assert_eq!((refused.0, code(&refused)), (403, "not_allowed"));
        }
        // An older server has no such route.
        s.w.links.off = true;
        let unknown = says(&mut s, &repo, ("a", "b"), "linked", 9);
        assert_eq!((unknown.0, code(&unknown)), (404, "not_found"));
    }

    #[test]
    fn a_stop_that_two_clocks_name_has_one_link() {
        let mut s = setup();
        let (repo, _) = s.join(&s.team.clone(), "github:1", j!({}));
        for (id, minute) in [("a", -60), ("b", -50), ("c", -9), ("d", -8)] {
            works(&mut s, &repo, id, id, minute);
        }
        link_of(&mut s, &repo, ("a", "b"), (-60, -50, -45));
        assert_eq!(does(&mut s, &repo, ("a", "a", 1), "prompt", -10), 200);
        link_of(&mut s, &repo, ("a", "c"), (-10, -9, -7));
        // The machine of `a` has it one second later.
        link_of(&mut s, &repo, ("a", "d"), (-10, -8, -6));
        let ends = |from: &str, to: &str, current| (from.to_owned(), to.to_owned(), current);
        let both = [ends("a", "d", true), ends("a", "b", false)];
        assert_eq!(current(&mut s, &repo), both);
        link_of(&mut s, &repo, ("a", "c"), (-11, -9, -5));
        let both = [ends("a", "c", true), ends("a", "b", false)];
        assert_eq!(current(&mut s, &repo), both);
    }

    #[test]
    fn opening_a_conversation_is_no_work_and_its_links_say_when_it_worked() {
        let mut s = setup();
        let (repo, _) = s.join(&s.team.clone(), "github:1", j!({}));
        assert_eq!(does(&mut s, &repo, ("a", "a", 1), "start", -20), 201);
        for (id, minute) in [("b", -8), ("c", -7)] {
            works(&mut s, &repo, id, id, minute);
        }
        let path = format!("/v0/teams/{}/repositories/{repo}/board", s.team);
        let board = s.call(Method::Get, &path, None, j!(null)).1;
        let sessions = board["sessions"].as_array().unwrap().iter();
        let worked = sessions.filter(|v| v.get("worked_at").is_some());
        assert_eq!(worked.count(), 2);
        link_of(&mut s, &repo, ("a", "b"), (-10, -8, -6));
        let link = |to: &str, current| ("a".to_owned(), to.to_owned(), current);
        assert_eq!(current(&mut s, &repo), [link("b", true)]);
        // Work came back to it later.
        link_of(&mut s, &repo, ("c", "a"), (-7, -4, -3));
        assert!(current(&mut s, &repo).contains(&link("b", false)));
    }

    #[test]
    fn the_board_of_the_other_repository_hears_what_ends_a_link() {
        let mut s = setup();
        let (shop, _) = s.join(&s.team.clone(), "github:1", j!({}));
        let (api, _) = s.join(&s.team.clone(), "github:2", j!({}));
        let heard = |s: &Setup| s.w.repositories[&api].events.len();
        works(&mut s, &shop, "a", "a", -20);
        works(&mut s, &api, "b", "b", -10);
        link_of(&mut s, &shop, ("a", "b"), (-20, -10, -9));
        let before = heard(&s);
        // Work from before the other session's says nothing new; the first one past it does.
        for (minute, told) in [(-15, 0), (-8, 1), (-7, 1)] {
            does(&mut s, &shop, ("a", "a", 1), "prompt", minute);
            assert_eq!(heard(&s) - before, told, "{minute}");
        }
        // The board shows the newest session of a conversation.
        does(&mut s, &shop, ("a", "a", 1), "end", -6);
        assert_eq!(does(&mut s, &shop, ("a2", "a", 2), "start", -5), 201);
        assert_eq!(heard(&s) - before, 2);
        assert_eq!(current(&mut s, &api)[0].0, "a2");
    }
}
