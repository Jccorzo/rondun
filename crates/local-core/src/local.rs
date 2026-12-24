//! What the core needs from the local store, as one trait.
//!
//! The store (`crates/store`) owns `local.db`: the repositories with their home, the outbox, the
//! join's id mappings, the feed position and the copy of the team's state. The core only asks it
//! for these and tells it what the server answered; every state move happens inside the store's
//! own transaction, guarded by the old state in its `WHERE`. Until the store implements this
//! trait, [`crate::memory::MemoryLocal`] does, for tests.

use api::requests::{Board, Change, JoinAnswer, JoinRequest};
use api::{ErrorBody, ItemId, MachineId, RepositoryId, SessionId, TeamId};
use rules::Millis;
use rules::repository::Home;

/// A repository as the core sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The id this machine made.
    pub id: RepositoryId,
    pub home: Home,
    /// Set for every home but `machine`.
    pub team: Option<TeamId>,
    /// The server's id for the repository, once the join was answered. It differs from `id`
    /// when a teammate joined the same repository first.
    pub team_repository: Option<RepositoryId>,
}

impl Repo {
    /// The `{team}` and `{repository}` segments of this repository's server paths.
    pub fn server_segments(&self) -> Option<(&str, &str)> {
        let team = self.team.as_ref()?;
        let repo = self.team_repository.as_ref().unwrap_or(&self.id);
        Some((team.as_str(), repo.as_str()))
    }
}

/// One outbox row that waits to be sent, as the store reads it back: its number and what to
/// send. Ids of items in it are already the team's (the store applies the join's mappings).
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    /// The row's number (`outbox.seq`). Rows are sent in this order.
    pub seq: i64,
    pub send: Outgoing,
}

/// What an outbox row sends.
// Rows are read a few hundred at a time; boxing would only add noise.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Outgoing {
    /// Part of the list the person confirmed when joining: `POST /join`.
    Join(JoinRequest),
    /// A change for `POST /batch`; neighbouring changes go in one batch.
    Change(Change),
    /// Any other machine route of `api::ROUTES` (claims, releases, paths, takeovers, messages,
    /// handoffs, notes): its name, the placeholders after `{team}` and `{repository}`, and its
    /// body.
    Request {
        route: &'static str,
        params: Vec<String>,
        body: serde_json::Value,
        /// Who asked for it: the request is sent for them (`rondun-surface`).
        surface: Surface,
        /// The team and the repository it is about, by the server's ids, when that is another
        /// one than the row's: a repository that isn't on this machine has no outbox.
        elsewhere: Option<(TeamId, RepositoryId)>,
    },
}

/// What the server said about a row.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Settled {
    /// 2xx, with the answer's JSON, so the store can update its copy (a claim's lease, a
    /// message's id).
    Accepted(serde_json::Value),
    /// 4xx with its code and current state: the row stays as `refused` with this answer.
    Refused(ErrorBody),
}

/// The store's error: the core logs it and tries again later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalError(pub String);

impl std::fmt::Display for LocalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LocalError {}

pub type LocalResult<T> = Result<T, LocalError>;

/// The local store, as the core uses it.
pub trait Local: Send + Sync {
    /// This machine's id: the one the server knows it by.
    fn machine(&self) -> LocalResult<MachineId>;

    /// Every repository whose home is not `machine`: those the core talks to the server for.
    fn team_repositories(&self) -> LocalResult<Vec<Repo>>;

    /// Up to `limit` rows of a repository that are still `pending`, oldest first.
    fn pending(&self, repo: &RepositoryId, limit: usize) -> LocalResult<Vec<Pending>>;

    /// Settles a row: `pending → accepted | refused` (`rules::repository::upload_step`), in the
    /// write `WHERE seq = ? AND upload = 'pending'`. Settling a settled row again changes
    /// nothing.
    fn settle(&self, seq: i64, outcome: Settled) -> LocalResult<()>;

    /// A join row was answered: records each `local id → shared id`, the server's repository id,
    /// and settles the row, in one transaction. Then, if no join row of the repository is still
    /// pending, moves its home `joining → team` (`WHERE home = 'joining'`).
    fn join_answered(&self, seq: i64, answer: &JoinAnswer) -> LocalResult<()>;

    /// The server said "not a member" (403): `team → leaving` (`WHERE home = 'team'`), then
    /// copies of other people's data are deleted and the home moves `leaving → machine`. Own
    /// records stay. Repeating it changes nothing.
    fn not_a_member(&self, repo: &RepositoryId) -> LocalResult<()>;

    /// The number of the last feed event this machine read for a repository (0: none yet).
    fn feed_position(&self, repo: &RepositoryId) -> LocalResult<i64>;

    /// Saves the team's board as this machine's copy, with the feed number it is current to
    /// and when it was read (the server's time). Compare and set: a copy older than the stored
    /// one (`last_seq` lower) is not saved.
    fn save_copy(
        &self,
        repo: &RepositoryId,
        board: &Board,
        last_seq: i64,
        as_of: Millis,
    ) -> LocalResult<()>;

    /// What to tell and ask the team about a repository's messages: which ones hooks gave to this
    /// machine's agents, and what its sessions haven't been shown. `None` when the messages were
    /// read at the copy's feed number and nothing is to be reported.
    fn deliveries_due(&self, _repo: &RepositoryId) -> LocalResult<Option<store::DeliveriesDue>> {
        Ok(None)
    }

    /// The team answered `due` (`None`: its server has no such route yet).
    fn deliveries_answered(
        &self,
        _repo: &RepositoryId,
        _due: &store::DeliveriesDue,
        _answer: Option<&api::delivery::DeliveriesAnswer>,
    ) -> LocalResult<()> {
        Ok(())
    }

    /// Remembers which sessions took over the work of others: `(old, new)`, from the team's
    /// takeovers.
    fn save_successors(
        &self,
        _repo: &RepositoryId,
        _pairs: &[(SessionId, SessionId)],
    ) -> LocalResult<()> {
        Ok(())
    }

    /// The notices this machine follows of which only the team knows whether they were heard: those
    /// among `changed`, or all of them for `None`.
    fn sent_changed(
        &self,
        _repo: &RepositoryId,
        _changed: Option<&[api::MessageId]>,
    ) -> LocalResult<Vec<api::MessageId>> {
        Ok(Vec::new())
    }

    /// Takes what the team says of the messages of [`Local::sent_changed`].
    fn sent_heard(&self, _repo: &RepositoryId, _read: &store::ReadMessages) -> LocalResult<()> {
        Ok(())
    }

    /// The messages the team is asked about before [`Local::follow_sent`]: notices that may have
    /// been shown, and questions of this machine that are closed.
    fn sent_to_read(&self, _repo: &RepositoryId) -> LocalResult<Vec<api::MessageId>> {
        Ok(Vec::new())
    }

    /// Passes on, or gives up, the messages to sessions that don't hear them. `read`: the messages
    /// the team was asked about, each as it is there, or `None` when it isn't. Whether something
    /// waits to be sent now.
    fn follow_sent(&self, _repo: &RepositoryId, _read: &store::ReadMessages) -> LocalResult<bool> {
        Ok(false)
    }

    /// The machine was signed out (401): the store forgets nothing, but the core stops until a
    /// new sign-in. Called so `doctor` and the app can say it.
    fn signed_out(&self) -> LocalResult<()> {
        Ok(())
    }

    /// The machine was signed out, or signed in with another token: what this machine keeps of
    /// the person (who they are, the list of their teams) is emptied. Their repositories and
    /// records stay.
    fn forget_person(&self) -> LocalResult<()> {
        Ok(())
    }

    /// What the server said about one row, once it is settled.
    fn outcome(&self, seq: i64) -> LocalResult<Option<Settled>>;

    /// The repository of a session on this machine; `None` when this machine doesn't know it.
    /// The checkpoint uploads ask it (`crate::transfer`).
    fn session_repository(&self, session: &SessionId) -> LocalResult<Option<RepositoryId>>;

    /// The team's id of an item of a repository: the join's mapping, or its own id when it was
    /// made after the join (the server got it under that id).
    fn shared_item(&self, repo: &RepositoryId, item: &ItemId) -> LocalResult<ItemId>;

    // ---- Homes: new repositories and moves (`crate::homes`). A store that keeps none says so
    // with these defaults. ----

    /// Repositories rondun saw for the first time, waiting for their first step.
    fn to_place(&self) -> LocalResult<Vec<NewRepository>> {
        Ok(Vec::new())
    }

    /// Takes a new repository's first step (`rules::moves::new_repository_step`) in one write,
    /// guarded by the repository still waiting for it. `workspace`: the person's own workspace,
    /// for `JoinWorkspace`; `copy`: the team's copy, for `AskTeam`.
    fn place(
        &self,
        _repo: &RepositoryId,
        _step: rules::moves::NewRepositoryStep,
        _workspace: Option<&TeamId>,
        _copy: Option<&api::views::TeamCopy>,
    ) -> LocalResult<()> {
        Ok(())
    }

    /// Where new repositories go once signed in (the machine setting).
    fn new_repositories(&self) -> LocalResult<rules::settings::NewRepositories> {
        Ok(rules::settings::NewRepositories::default())
    }

    /// Keeps who the person is and their teams, with their clouds, as `GET /v0/me` said them.
    fn cache_me(&self, _me: &api::requests::MeAnswer) -> LocalResult<()> {
        Ok(())
    }

    /// The moves that wait for the server, oldest first.
    fn pending_moves(&self) -> LocalResult<Vec<PendingMove>> {
        Ok(Vec::new())
    }

    /// The server accepted a move: `Rehome` for its repositories and their projects.
    fn move_answered(
        &self,
        _id: &api::MoveId,
        _answer: &api::requests::MoveAnswer,
    ) -> LocalResult<()> {
        Ok(())
    }

    /// The server refused a move: the answer is kept, with the team's copy when it has one.
    fn move_refused(&self, _id: &api::MoveId, _body: &ErrorBody) -> LocalResult<()> {
        Ok(())
    }

    /// The server says a repository is in another team now (`RepositoryRef::team`): `Rehome`
    /// with the old team in the `WHERE`.
    fn rehome(&self, _repo: &RepositoryId, _from: &TeamId, _to: &TeamId) -> LocalResult<()> {
        Ok(())
    }

    /// Whether a join left this session behind: its checkpoints are never sent.
    fn left_behind(&self, _session: &SessionId) -> LocalResult<bool> {
        Ok(false)
    }
}

/// A repository rondun saw for the first time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRepository {
    pub id: RepositoryId,
    /// The address the teams that have it are found by.
    pub root_key: String,
}

/// A move that waits for the server.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingMove {
    pub id: api::MoveId,
    /// The team the repositories leave: the path's `{team}`.
    pub from: TeamId,
    pub request: api::requests::MoveRequest,
}

// ---- The local API: what the socket and the MCP tools ask the store ----

/// Who a call is made for: `rules`' word, as the actions see it.
pub use rules::actions::Surface;

/// One request to the local API: a path of `api::ROUTES` (filled, with its query string), its
/// JSON body, and who it is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ApiCall<'a> {
    pub method: api::routes::Method,
    pub path: &'a str,
    pub body: Option<&'a serde_json::Value>,
    pub surface: Surface,
}

/// The store's answer: an HTTP status and the same JSON the server would send.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiAnswer {
    pub status: u16,
    pub body: serde_json::Value,
}

/// An answer as far as the store gives it.
pub enum Part {
    Whole(ApiAnswer),
    /// Files say the rest. To be run without the store: a file can keep its reader waiting.
    Files(Box<dyn FnOnce() -> ApiAnswer + Send>),
}

impl Part {
    pub fn whole(self) -> ApiAnswer {
        match self {
            Part::Whole(answer) => answer,
            Part::Files(rest) => rest(),
        }
    }
}

/// A session found by its handle, with what the tools need to address it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandleRef {
    /// The `{team}` segment: [`api::LOCAL_TEAM`] for a repository whose home is this machine.
    pub team: String,
    pub repository: RepositoryId,
    pub session: api::SessionId,
    /// The item it holds, and its claim.
    pub item: Option<api::ItemId>,
    pub claim: Option<api::ClaimId>,
    /// The takeover it accepted and hasn't confirmed yet.
    pub takeover: Option<api::TakeoverId>,
}

/// The local API, answered by the store: reads of a team repository from its copy, writes
/// recorded and (for a team) put in the outbox.
pub trait LocalApi: Send + Sync {
    /// The answer to a call, or `None` when the store doesn't keep what is asked (a team's
    /// members, a teammate's checkpoint): the core then asks the server.
    fn answer(&self, call: &ApiCall<'_>) -> Option<ApiAnswer>;

    /// [`LocalApi::answer`] for a caller that lets only so many answers read files at a time.
    fn begin(&self, call: &ApiCall<'_>) -> Option<Part> {
        self.answer(call).map(Part::Whole)
    }

    /// The team's id of a repository that a path names by this machine's id, when the two
    /// differ. The server knows only its own id, so the core puts it in the path before it
    /// asks the server. `None`: the path already names it as the server does, or the
    /// repository isn't one of this machine's.
    fn server_repository(&self, _team: &str, _repository: &str) -> Option<RepositoryId> {
        None
    }

    /// The session with this handle, on this machine.
    fn session_by_handle(&self, handle: &api::SessionHandle) -> LocalResult<Option<HandleRef>>;

    /// The session of `repo` a message can be sent to by this handle: also one of another
    /// machine, when its team shows it.
    fn addressee(
        &self,
        repo: &RepositoryId,
        handle: &api::SessionHandle,
    ) -> Result<SessionId, rules::Refusal> {
        match self.session_by_handle(handle) {
            Ok(Some(s)) if &s.repository == repo => Ok(s.session),
            _ => Err(rules::Refusal::with_message(
                rules::Code::NotFound,
                format!("No session {handle} in this repository."),
            )),
        }
    }

    /// An item of a repository by its id or its issue number (`#42` or `42`).
    fn item_by_ref(&self, repo: &RepositoryId, text: &str) -> LocalResult<Option<api::ItemId>>;

    /// One of the project file tools (plan 07, 4.4), for this session. Only an API with
    /// a store and this machine's folders keeps project files.
    fn files_tool(
        &self,
        _session: &HandleRef,
        _call: &FilesCall,
    ) -> Result<serde_json::Value, rules::Refusal> {
        Err(rules::Refusal::with_message(
            rules::Code::Unavailable,
            "Project files are kept by rondun's store on this machine, which this server doesn't open.",
        ))
    }

    /// `sync_file_look`, for this session: the answer's JSON, and a preview's JPEG bytes to send
    /// as an image block.
    fn file_look(
        &self,
        _session: &HandleRef,
        _input: &api::project_media::FileLookInput,
    ) -> Result<(serde_json::Value, Option<Vec<u8>>), rules::Refusal> {
        Err(rules::Refusal::with_message(
            rules::Code::Unavailable,
            "Project files are kept by rondun's store on this machine, which this server doesn't open.",
        ))
    }

    /// `sync_lookup`: search the checkpoint this session continues.
    fn lookup(
        &self,
        _session: &HandleRef,
        _query: &str,
    ) -> Result<api::mcp::LookupAnswer, rules::Refusal> {
        Err(rules::Refusal::with_message(
            rules::Code::NotFound,
            "This session continues no checkpoint.",
        ))
    }
}

/// A call of one of the project file tools, its input read whole: a key the tool doesn't know
/// was refused before this is made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesCall {
    List(api::project::FilesListInput),
    Read(api::project::FileReadInput),
    Write(api::project::FileWriteInput),
    History(api::project::FileHistoryInput),
    Search(api::project::FilesSearchInput),
    Get(api::project_media::FileGetInput),
}

/// The routes whose writes wait in the outbox of a team repository.
pub const OUTBOX_ROUTES: &[&str] = &[
    "claim",
    "claim_release",
    "claim_paths",
    "message",
    "message_answer",
    "message_withdraw",
    "takeover_offer",
    "takeover_accept",
    "takeover_confirm",
    "takeover_cancel",
    "handoff",
    "note",
];

/// The answer to a write that waits in the outbox: the row's number and `waiting`. `message`:
/// what else the writer must know.
pub fn waiting(seq: i64, message: Option<String>) -> ApiAnswer {
    ApiAnswer {
        status: 202,
        body: serde_json::to_value(api::requests::WaitingAnswer {
            share: rules::repository::ShareStatus::Waiting.into(),
            outbox: seq,
            message,
        })
        .expect("a waiting answer is JSON"),
    }
}
