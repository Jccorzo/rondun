//! What the core needs from the local store, as one trait.
//!
//! The store (`crates/store`) owns `local.db`: the repositories with their home, the outbox, the
//! join's id mappings, the feed position and the copy of the team's state. The core only asks it
//! for these and tells it what the server answered; every state move happens inside the store's
//! own transaction, guarded by the old state in its `WHERE`. Until the store implements this
//! trait, [`crate::memory::MemoryLocal`] does, for tests.

use api::feed::FeedEvent;
use api::requests::{Board, Change, JoinAnswer, JoinRequest};
use api::{ErrorBody, MachineId, RepositoryId, TeamId};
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

    /// The machine was signed out (401): the store forgets nothing, but the core stops until a
    /// new sign-in. Called so `doctor` and the app can say it.
    fn signed_out(&self) -> LocalResult<()> {
        Ok(())
    }

    /// Events that came from the feed, for whoever listens (the socket). The store needn't keep
    /// them.
    fn heard(&self, _repo: &RepositoryId, _events: &[FeedEvent]) {}
}
