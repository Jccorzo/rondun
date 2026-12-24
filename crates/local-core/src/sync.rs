//! Sending the outbox and reading the feed (plan 01, 2 "Joining a team without duplicates", 4.1,
//! 4.4 and 4.5).
//!
//! Each round, for every repository whose home is a team (or is joining one):
//!
//! 1. send its `pending` outbox rows in order: join rows to `POST /join`, neighbouring changes
//!    in one `POST /batch` of at most 200, every other row to its own route. Each answer
//!    settles its row in the store. The first row without an answer stops the round, so rows
//!    never overtake each other; the next round sends it again with the same ids, and the server
//!    gives the same answer;
//! 2. read `GET /feed?after=<n>`; when its number moved (or on the first read), read the board
//!    and save it as the copy, with the feed number;
//! 3. when the copy moved, or a hook gave an agent a message, tell the team which messages were
//!    given and read what this machine's sessions haven't been shown ([`api::delivery`]). The
//!    hooks give them to the agents from the store. Messages never hold up the rest: when this
//!    fails, the round goes on, and the next one asks again.
//!
//! 401 stops every repository until the machine signs in again. 403 `not_member` moves the
//! repository to `leaving`, then back to `machine` with its own records. 426 stops until an
//! update. 402 `cloud_ended` settles nothing: the team's rows wait ([`crate::cloud_wait`]),
//! the other teams' go on, and the feed is still read. A crash at any point loses nothing: the
//! rows are still `pending`.
//!
//! The board names the team the repository is in (`RepositoryRef::team`). When it is another
//! than the one this machine keeps, the repository moved from another of the person's machines
//! or the browser: the store takes `Rehome` with the old team in its `WHERE`. Rows queued before
//! are left as they are: they carry no team, so they go under the new team from the next send,
//! and one sent under the old path meanwhile is sent on by the server.

use crate::cloud_wait::{CloudWaits, is_cloud_ended};
use crate::local::Surface;
use crate::local::{Local, LocalError, Outgoing, Pending, Repo, Settled};
use crate::net::{Reply, Server};
use api::delivery::{DeliveriesAnswer, DeliveriesRequest};
use api::feed::FeedAnswer;
use api::requests::{BATCH_MAX, BatchAnswer, BatchRequest, Board, JoinAnswer};
use api::socket::SocketEvent;
use api::{ErrorBody, RepositoryId};
use rules::Millis;
use rules::repository::Home;
use std::sync::Arc;

/// Why a round stopped before it was done.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    /// 5xx or no answer: try again later.
    NoAnswer(String),
    /// 401: sign in again.
    SignedOut,
    /// 426: update rondun.
    UpdateRequired(Box<ErrorBody>),
    /// The store failed.
    Local(LocalError),
}

impl From<LocalError> for Stop {
    fn from(e: LocalError) -> Stop {
        Stop::Local(e)
    }
}

/// What one round did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Round {
    pub accepted: usize,
    pub refused: usize,
    /// Repositories whose copy was read again.
    pub copies: usize,
    /// Repositories the server said this person is no longer in.
    pub left: Vec<RepositoryId>,
    /// The feed's events, for the socket's listeners.
    pub events: Vec<SocketEvent>,
}

/// The sender and reader of one machine.
pub struct Sync<L: Local> {
    local: Arc<L>,
    server: Server,
    /// For tests that stop a machine half way: at most this many rows are sent per round.
    pub row_limit: Option<usize>,
    /// The teams whose cloud ended, kept by the core across rounds; a round of its own
    /// otherwise.
    waits: Arc<CloudWaits>,
    /// The time of the round, for the waits.
    now: Millis,
}

impl<L: Local> Sync<L> {
    pub fn new(local: Arc<L>, server: Server) -> Sync<L> {
        Sync {
            local,
            server,
            row_limit: None,
            waits: Arc::new(CloudWaits::default()),
            now: Millis::ZERO,
        }
    }

    /// The same, with the core's teams that wait for their cloud, at `now`.
    pub fn waiting(mut self, waits: Arc<CloudWaits>, now: Millis) -> Sync<L> {
        self.waits = waits;
        self.now = now;
        self
    }

    pub fn local(&self) -> &Arc<L> {
        &self.local
    }

    /// One round over every team repository: send, then read the feed.
    pub async fn round(&self) -> Result<Round, Stop> {
        let mut round = Round::default();
        for repo in self.local.team_repositories()? {
            let waits = repo
                .team
                .as_ref()
                .is_some_and(|t| !self.waits.may_send(t, self.now));
            let sent = if waits {
                Sent::All
            } else {
                self.send(&repo, &mut round).await?
            };
            match sent {
                Sent::All | Sent::Limit => {}
                Sent::Left => {
                    round.left.push(repo.id.clone());
                    continue;
                }
            }
            // The join may have changed the repository's server id and home.
            let Some(repo) = self
                .local
                .team_repositories()?
                .into_iter()
                .find(|r| r.id == repo.id)
            else {
                continue;
            };
            if repo.home == Home::Team
                && (self.pull(&repo, &mut round).await? == Pulled::Left
                    || self.messages(&repo, &mut round).await? == Pulled::Left)
            {
                round.left.push(repo.id.clone());
            }
        }
        Ok(round)
    }

    async fn send(&self, repo: &Repo, round: &mut Round) -> Result<Sent, Stop> {
        let mut budget = self.row_limit.unwrap_or(usize::MAX);
        let mut repo = repo.clone();
        while budget > 0 {
            let rows = self.local.pending(&repo.id, BATCH_MAX.min(budget))?;
            let Some(first) = rows.first() else {
                return Ok(Sent::All);
            };
            let (step, used) = match &first.send {
                Outgoing::Join(_) => (self.send_join(&repo, first, round).await?, 1),
                Outgoing::Change(_) => {
                    let n = rows
                        .iter()
                        .take_while(|r| matches!(r.send, Outgoing::Change(_)))
                        .count();
                    (self.send_batch(&repo, &rows[..n], round).await?, n)
                }
                Outgoing::Request { .. } => (self.send_request(&repo, first, round).await?, 1),
            };
            match step {
                Step::Left => return Ok(Sent::Left),
                // The team's cloud ended: its rows wait, the feed is still read.
                Step::Wait => return Ok(Sent::All),
                Step::Next => {
                    if let Some(team) = &repo.team {
                        self.waits.ended_wait(team);
                    }
                }
            }
            budget = budget.saturating_sub(used);
            if matches!(first.send, Outgoing::Join(_)) {
                // Later rows need the server's repository id and the home the join gave.
                match self
                    .local
                    .team_repositories()?
                    .into_iter()
                    .find(|r| r.id == repo.id)
                {
                    Some(r) => repo = r,
                    // The team refused the join: the repository is on this machine again, and
                    // what waited behind the join was refused with it (`store::Store::settle`).
                    None => return Ok(Sent::All),
                }
            }
        }
        Ok(Sent::Limit)
    }

    async fn send_join(&self, repo: &Repo, row: &Pending, round: &mut Round) -> Result<Step, Stop> {
        let Outgoing::Join(req) = &row.send else {
            unreachable!("a join row")
        };
        let Some(team) = &repo.team else {
            return Ok(Step::Left);
        };
        // The join is sent under the id this machine made; the answer names the server's.
        let reply: Reply<JoinAnswer> = self
            .server
            .route("join", &[team.as_str(), repo.id.as_str()], None, Some(req))
            .await;
        match reply {
            Reply::Done { answer, .. } => {
                self.local.join_answered(row.seq, &answer)?;
                round.accepted += 1;
                Ok(Step::Next)
            }
            other => self.react(repo, Some(row.seq), other, round),
        }
    }

    async fn send_batch(
        &self,
        repo: &Repo,
        rows: &[Pending],
        round: &mut Round,
    ) -> Result<Step, Stop> {
        let Some((team, repo_seg)) = repo.server_segments() else {
            return Ok(Step::Left);
        };
        let changes: Vec<_> = rows
            .iter()
            .filter_map(|r| match &r.send {
                Outgoing::Change(c) => Some(c.clone()),
                _ => None,
            })
            .collect();
        let req = BatchRequest {
            machine: self.local.machine()?,
            changes,
        };
        let reply: Reply<BatchAnswer> = self
            .server
            // A batch carries what agents' hooks recorded: sessions, edits and their items.
            .for_surface(Surface::Agent)
            .route("batch", &[team, repo_seg], None, Some(&req))
            .await;
        match reply {
            Reply::Done { answer, .. } => {
                for row in rows {
                    let Outgoing::Change(change) = &row.send else {
                        continue;
                    };
                    let Some(result) = answer.results.iter().find(|r| r.id == change.id) else {
                        // No answer for this change: it and every later row wait.
                        return Err(Stop::NoAnswer(format!(
                            "the batch had no answer for change {}",
                            change.id
                        )));
                    };
                    if (200..300).contains(&result.status) {
                        self.local
                            .settle(row.seq, Settled::Accepted(serde_json::Value::Null))?;
                        round.accepted += 1;
                    } else if result.status == 402
                        || result
                            .error
                            .as_ref()
                            .is_some_and(|e| e.code.known() == Some(rules::Code::CloudEnded))
                    {
                        // The team's cloud ended: this change and every later row wait.
                        if let (Some(team), Some(error)) = (&repo.team, &result.error) {
                            let body = ErrorBody {
                                error: error.clone(),
                                current: None,
                                team_copy: None,
                                retry_after_ms: None,
                            };
                            self.waits.ended(team, body, self.now);
                        }
                        return Ok(Step::Wait);
                    } else if crate::net::try_later(result.status) {
                        // Not a refusal: this change and every later row wait and are sent
                        // again, like after a batch that failed whole.
                        return Err(Stop::NoAnswer(format!(
                            "the server answered {} for change {}",
                            result.status, change.id
                        )));
                    } else {
                        let body = ErrorBody {
                            error: result.error.clone().unwrap_or_else(|| api::ErrorDetail {
                                code: api::OpenWord::Unknown(format!("http_{}", result.status)),
                                message: String::new(),
                            }),
                            current: None,
                            team_copy: None,
                            retry_after_ms: None,
                        };
                        self.local.settle(row.seq, Settled::Refused(body))?;
                        round.refused += 1;
                    }
                }
                Ok(Step::Next)
            }
            other => self.react(repo, Some(rows[0].seq), other, round),
        }
    }

    async fn send_request(
        &self,
        repo: &Repo,
        row: &Pending,
        round: &mut Round,
    ) -> Result<Step, Stop> {
        let Outgoing::Request {
            route,
            params,
            body,
            surface,
            elsewhere,
        } = &row.send
        else {
            unreachable!("a request row")
        };
        let named = elsewhere.as_ref().map(|(t, r)| (t.as_str(), r.as_str()));
        let Some((team, repo_seg)) = named.or(repo.server_segments()) else {
            return Ok(Step::Left);
        };
        let mut all = vec![team, repo_seg];
        all.extend(params.iter().map(String::as_str));
        let reply: Reply<serde_json::Value> = self
            .server
            .for_surface(*surface)
            .route(route, &all, None, Some(body))
            .await;
        let is_of_elsewhere = match &reply {
            Reply::NotMember(_) => named.is_some(),
            Reply::Refused { body, .. } if is_cloud_ended(body) => {
                named.is_some() && !self.own_cloud_ended(repo).await?
            }
            _ => false,
        };
        match reply {
            Reply::Done { answer, .. } => {
                self.local.settle(row.seq, Settled::Accepted(answer))?;
                round.accepted += 1;
                Ok(Step::Next)
            }
            // Its rows don't wait for another team, and its repository doesn't leave for one.
            Reply::Refused { body, .. } | Reply::NotMember(body) if is_of_elsewhere => {
                self.local.settle(row.seq, Settled::Refused(body))?;
                round.refused += 1;
                Ok(Step::Next)
            }
            other => self.react(repo, Some(row.seq), other, round),
        }
    }

    /// Whether the server says that the repository's own team may not use the cloud. An answer to a
    /// row that names a repository of elsewhere doesn't tell: that repository may have moved since
    /// this machine heard of it, and the server answers for the team it is in now.
    async fn own_cloud_ended(&self, repo: &Repo) -> Result<bool, Stop> {
        let me = crate::homes::me(self.local.as_ref(), &self.server).await?;
        let teams = me.map(|me| me.teams).unwrap_or_default();
        let own = teams.iter().find(|t| Some(&t.id) == repo.team.as_ref());
        let cloud = own.and_then(|t| t.cloud.as_ref()?.known());
        Ok(cloud.is_some_and(|c| !c.access.may_send()))
    }

    /// Every answer but success, the same way for every kind of row.
    /// `seq`: the outbox row the request sent, if it sent one.
    fn react<T>(
        &self,
        repo: &Repo,
        seq: Option<i64>,
        reply: Reply<T>,
        round: &mut Round,
    ) -> Result<Step, Stop> {
        match reply {
            Reply::Done { .. } => Ok(Step::Next),
            // Not a refusal of the row: it waits until the team's cloud is on again.
            Reply::Refused { body, .. } if is_cloud_ended(&body) => {
                if let Some(team) = &repo.team {
                    self.waits.ended(team, body, self.now);
                }
                Ok(Step::Wait)
            }
            Reply::Refused { body, .. } => match seq {
                Some(seq) => {
                    self.local.settle(seq, Settled::Refused(body))?;
                    round.refused += 1;
                    Ok(Step::Next)
                }
                // A refused read: nothing to settle; read again next round.
                None => Err(Stop::NoAnswer(body.error.message)),
            },
            Reply::SignedOut => {
                self.local.signed_out()?;
                Err(Stop::SignedOut)
            }
            Reply::NotMember(_) => {
                self.local.not_a_member(&repo.id)?;
                Ok(Step::Left)
            }
            Reply::UpdateRequired(body) => Err(Stop::UpdateRequired(Box::new(body))),
            Reply::NoAnswer(why) => Err(Stop::NoAnswer(why)),
        }
    }

    /// Reports the messages the hooks gave to this machine's agents, and reads what waits for
    /// them.
    async fn messages(&self, repo: &Repo, round: &mut Round) -> Result<Pulled, Stop> {
        let Some((team, repo_seg)) = repo.server_segments() else {
            return Ok(Pulled::Same);
        };
        if repo
            .team
            .as_ref()
            .is_some_and(|t| !self.waits.may_send(t, self.now))
        {
            return Ok(Pulled::Same);
        }
        let Some(due) = self.local.deliveries_due(&repo.id)? else {
            return Ok(Pulled::Same);
        };
        let req = DeliveriesRequest {
            shown: due.shown.clone(),
        };
        let reply: Reply<DeliveriesAnswer> = self
            .server
            .for_surface(Surface::Agent)
            .route("message_deliveries", &[team, repo_seg], None, Some(&req))
            .await;
        match reply {
            Reply::Done { answer, .. } => {
                self.local
                    .deliveries_answered(&repo.id, &due, Some(&answer))?;
                Ok(Pulled::Changed)
            }
            // No answer now: the same again next round.
            Reply::NoAnswer(_) => Ok(Pulled::Same),
            // A server from before this route.
            Reply::Refused { body, .. } if !is_cloud_ended(&body) => {
                self.local.deliveries_answered(&repo.id, &due, None)?;
                Ok(Pulled::Same)
            }
            other => match self.react(repo, None, other, round)? {
                Step::Left => Ok(Pulled::Left),
                Step::Next | Step::Wait => Ok(Pulled::Same),
            },
        }
    }

    async fn pull(&self, repo: &Repo, round: &mut Round) -> Result<Pulled, Stop> {
        let Some((team, repo_seg)) = repo.server_segments() else {
            return Ok(Pulled::Same);
        };
        let after = self.local.feed_position(&repo.id)?;
        let query = format!("after={after}");
        let feed: Reply<FeedAnswer> = self
            .server
            .route::<(), _>("feed", &[team, repo_seg], Some(&query), None)
            .await;
        let feed = match feed {
            Reply::Done { answer, .. } => answer,
            other => {
                return match self.react(repo, None, other, round)? {
                    Step::Left => Ok(Pulled::Left),
                    Step::Next | Step::Wait => Ok(Pulled::Same),
                };
            }
        };
        // The number moves also for what this person may not see. The board is read then too: the
        // number may have been put back to have it read again (`store::team_links::answered`).
        let is_same = feed.events.is_empty() && feed.last_seq == after;
        if is_same && !feed.reset && after != 0 {
            return Ok(Pulled::Same);
        }
        let board: Reply<Board> = self
            .server
            .route::<(), _>("board", &[team, repo_seg], None, None)
            .await;
        match board {
            Reply::Done { answer, .. } => {
                if let (Some(now_in), Some(kept)) = (&answer.repository.team, &repo.team)
                    && now_in != kept
                {
                    self.local.rehome(&repo.id, kept, now_in)?;
                }
                self.local.save_copy(
                    &repo.id,
                    &answer,
                    feed.last_seq,
                    answer.server_time.into(),
                )?;
                round
                    .events
                    .extend(feed.events.into_iter().map(|event| SocketEvent {
                        repository: repo.id.clone(),
                        event,
                    }));
                round.copies += 1;
                Ok(Pulled::Changed)
            }
            other => match self.react(repo, None, other, round)? {
                Step::Left => Ok(Pulled::Left),
                Step::Next | Step::Wait => Ok(Pulled::Same),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Next,
    Left,
    /// The team's cloud ended: stop sending its rows this round.
    Wait,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sent {
    All,
    Limit,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pulled {
    Same,
    Changed,
    Left,
}
