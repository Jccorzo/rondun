//! An in-memory [`Local`], for tests, until the store implements the trait on `local.db`.
//!
//! It keeps one value per thing, as the store's tables do, and makes the same moves through
//! `rules`: the home by `rules::repository::home_step`, outbox rows by `upload_step`. Its state
//! survives the core: a test drops a [`crate::sync::Sync`] (the core stopping half way) and
//! makes a new one on the same `MemoryLocal` (the core starting again).

use crate::local::*;
use api::requests::{Board, Change, ChangeBody, JoinAnswer, JoinItem, JoinRequest};
use api::{ChangeId, ItemId, MachineId, RepositoryId, TeamId, Time};
use rules::Millis;
use rules::repository::{Home, HomeMove, UploadState, home_step, upload_step};
use rules::{Code, Refusal};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

/// How many items one join row carries, so a long list is sent in parts.
pub const JOIN_ROW_ITEMS: usize = 1;

#[derive(Clone, Debug)]
struct MemRepo {
    root_key: String,
    name: String,
    home: Home,
    team: Option<TeamId>,
    team_repository: Option<RepositoryId>,
    feed_position: i64,
    copy: Option<(Board, i64, Millis)>,
}

#[derive(Clone, Debug)]
struct MemItem {
    number: Option<i64>,
    title: String,
}

#[derive(Clone, Debug)]
struct Row {
    repository: RepositoryId,
    send: Outgoing,
    upload: UploadState,
    answer: Option<Settled>,
}

#[derive(Debug, Default)]
struct Mem {
    repos: BTreeMap<RepositoryId, MemRepo>,
    items: BTreeMap<ItemId, MemItem>,
    mappings: HashMap<ItemId, ItemId>,
    outbox: BTreeMap<i64, Row>,
    signed_out: bool,
}

/// A machine's local state, in memory.
#[derive(Debug)]
pub struct MemoryLocal {
    machine: MachineId,
    mem: Mutex<Mem>,
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl MemoryLocal {
    pub fn new(machine: MachineId) -> MemoryLocal {
        MemoryLocal {
            machine,
            mem: Mutex::new(Mem::default()),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Mem) -> T) -> T {
        f(&mut self.mem.lock().expect("memory lock"))
    }

    /// A repository whose home is this machine.
    pub fn add_repository(&self, root_key: &str, name: &str) -> RepositoryId {
        let id = RepositoryId::new(new_id());
        self.with(|m| {
            m.repos.insert(
                id.clone(),
                MemRepo {
                    root_key: root_key.to_owned(),
                    name: name.to_owned(),
                    home: Home::Machine,
                    team: None,
                    team_repository: None,
                    feed_position: 0,
                    copy: None,
                },
            )
        });
        id
    }

    /// An item, with the id this machine makes for it.
    pub fn add_item(&self, _repo: &RepositoryId, number: Option<i64>, title: &str) -> ItemId {
        let id = ItemId::new(new_id());
        self.with(|m| {
            m.items.insert(
                id.clone(),
                MemItem {
                    number,
                    title: title.to_owned(),
                },
            )
        });
        id
    }

    /// The person confirmed the list: `machine → joining`, and the join rows, in one write.
    pub fn start_join(
        &self,
        repo: &RepositoryId,
        team: &TeamId,
        chosen: &[ItemId],
    ) -> Result<(), Refusal> {
        let machine = self.machine.clone();
        self.with(|m| {
            let r = m.repos.get(repo).ok_or(Refusal::new(Code::NotFound))?;
            let to = home_step(r.home, HomeMove::ConfirmJoin)?;
            let (root_key, name) = (r.root_key.clone(), r.name.clone());
            let items: Vec<JoinItem> = chosen
                .iter()
                .map(|id| {
                    let i = &m.items[id];
                    JoinItem {
                        local_id: id.clone(),
                        number: i.number,
                        title: i.title.clone(),
                    }
                })
                .collect();
            let chunks: Vec<Vec<JoinItem>> = if items.is_empty() {
                vec![Vec::new()]
            } else {
                items.chunks(JOIN_ROW_ITEMS).map(<[_]>::to_vec).collect()
            };
            for chunk in chunks {
                let seq = m.outbox.keys().next_back().map_or(1, |s| s + 1);
                m.outbox.insert(
                    seq,
                    Row {
                        repository: repo.clone(),
                        send: Outgoing::Join(JoinRequest {
                            machine: machine.clone(),
                            repository: repo.clone(),
                            root_key: root_key.clone(),
                            name: name.clone(),
                            items: chunk,
                        }),
                        upload: UploadState::Pending,
                        answer: None,
                    },
                );
            }
            let r = m.repos.get_mut(repo).expect("repository");
            r.home = to;
            r.team = Some(team.clone());
            Ok(())
        })
    }

    /// What a hook writes: a change, numbered by the outbox. Returns the row's number.
    pub fn record(&self, repo: &RepositoryId, body: ChangeBody, at: Millis) -> i64 {
        self.with(|m| {
            let seq = m.outbox.keys().next_back().map_or(1, |s| s + 1);
            m.outbox.insert(
                seq,
                Row {
                    repository: repo.clone(),
                    send: Outgoing::Change(Change {
                        id: ChangeId::new(new_id()),
                        seq,
                        at: Time::from(at),
                        body,
                    }),
                    upload: UploadState::Pending,
                    answer: None,
                },
            );
            seq
        })
    }

    /// A request for a route, as the store writes one for a claim or a message. Returns the
    /// row's number.
    pub fn request(
        &self,
        repo: &RepositoryId,
        route: &'static str,
        params: Vec<String>,
        body: serde_json::Value,
    ) -> i64 {
        self.with(|m| {
            let seq = m.outbox.keys().next_back().map_or(1, |s| s + 1);
            m.outbox.insert(
                seq,
                Row {
                    repository: repo.clone(),
                    send: Outgoing::Request {
                        route,
                        params,
                        body,
                    },
                    upload: UploadState::Pending,
                    answer: None,
                },
            );
            seq
        })
    }

    pub fn home(&self, repo: &RepositoryId) -> Home {
        self.with(|m| m.repos[repo].home)
    }

    /// The team's id for a local item, once joined.
    pub fn shared_id(&self, item: &ItemId) -> Option<ItemId> {
        self.with(|m| m.mappings.get(item).cloned())
    }

    /// The server's id of the repository.
    pub fn team_repository(&self, repo: &RepositoryId) -> Option<RepositoryId> {
        self.with(|m| m.repos[repo].team_repository.clone())
    }

    /// A row's upload state and the server's answer.
    pub fn row(&self, seq: i64) -> (UploadState, Option<Settled>) {
        self.with(|m| {
            let r = &m.outbox[&seq];
            (r.upload, r.answer.clone())
        })
    }

    /// The saved copy of the team's board, with its feed number and time.
    pub fn copy(&self, repo: &RepositoryId) -> Option<(Board, i64, Millis)> {
        self.with(|m| m.repos[repo].copy.clone())
    }

    pub fn is_signed_out(&self) -> bool {
        self.with(|m| m.signed_out)
    }

    /// How many rows still wait.
    pub fn pending_count(&self) -> usize {
        self.with(|m| {
            m.outbox
                .values()
                .filter(|r| r.upload == UploadState::Pending)
                .count()
        })
    }
}

/// Replaces every JSON string equal to a mapped local id with its shared id.
fn map_ids(v: &mut serde_json::Value, mappings: &HashMap<ItemId, ItemId>) {
    match v {
        serde_json::Value::String(s) => {
            if let Some(shared) = mappings.get(&ItemId::new(s.clone())) {
                *s = shared.as_str().to_owned();
            }
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(|x| map_ids(x, mappings)),
        serde_json::Value::Object(o) => o.values_mut().for_each(|x| map_ids(x, mappings)),
        _ => {}
    }
}

impl Local for MemoryLocal {
    fn machine(&self) -> LocalResult<MachineId> {
        Ok(self.machine.clone())
    }

    fn team_repositories(&self) -> LocalResult<Vec<Repo>> {
        Ok(self.with(|m| {
            m.repos
                .iter()
                .filter(|(_, r)| r.home != Home::Machine)
                .map(|(id, r)| Repo {
                    id: id.clone(),
                    home: r.home,
                    team: r.team.clone(),
                    team_repository: r.team_repository.clone(),
                })
                .collect()
        }))
    }

    fn pending(&self, repo: &RepositoryId, limit: usize) -> LocalResult<Vec<Pending>> {
        Ok(self.with(|m| {
            m.outbox
                .iter()
                .filter(|(_, r)| &r.repository == repo && r.upload == UploadState::Pending)
                .take(limit)
                .map(|(seq, r)| {
                    let send = match &r.send {
                        Outgoing::Join(j) => Outgoing::Join(j.clone()),
                        Outgoing::Change(c) => {
                            let mut v = serde_json::to_value(c).expect("change");
                            map_ids(&mut v, &m.mappings);
                            Outgoing::Change(serde_json::from_value(v).expect("change"))
                        }
                        Outgoing::Request {
                            route,
                            params,
                            body,
                        } => {
                            let mut body = body.clone();
                            map_ids(&mut body, &m.mappings);
                            let params = params
                                .iter()
                                .map(|p| {
                                    m.mappings
                                        .get(&ItemId::new(p.clone()))
                                        .map_or(p.clone(), |s| s.as_str().to_owned())
                                })
                                .collect();
                            Outgoing::Request {
                                route,
                                params,
                                body,
                            }
                        }
                    };
                    Pending { seq: *seq, send }
                })
                .collect()
        }))
    }

    fn settle(&self, seq: i64, outcome: Settled) -> LocalResult<()> {
        self.with(|m| {
            let row = m
                .outbox
                .get_mut(&seq)
                .ok_or_else(|| LocalError(format!("no outbox row {seq}")))?;
            let answer = match &outcome {
                Settled::Accepted(_) => UploadState::Accepted,
                Settled::Refused(_) => UploadState::Refused,
            };
            // `WHERE upload = 'pending'`: a settled row stays as it was.
            if row.upload != UploadState::Pending {
                return Ok(());
            }
            row.upload = upload_step(row.upload, answer).map_err(|r| LocalError(r.message))?;
            row.answer = Some(outcome);
            Ok(())
        })
    }

    fn join_answered(&self, seq: i64, answer: &JoinAnswer) -> LocalResult<()> {
        self.with(|m| {
            let row = m
                .outbox
                .get(&seq)
                .ok_or_else(|| LocalError(format!("no outbox row {seq}")))?;
            let repo = row.repository.clone();
            if row.upload == UploadState::Pending {
                for map in &answer.items {
                    m.mappings.insert(map.local_id.clone(), map.id.clone());
                }
                let row = m.outbox.get_mut(&seq).expect("row");
                row.upload = UploadState::Accepted;
                row.answer = Some(Settled::Accepted(
                    serde_json::to_value(answer).expect("answer"),
                ));
                let r = m.repos.get_mut(&repo).expect("repository");
                r.team_repository = Some(answer.repository.clone());
            }
            let pending_from_join = m
                .outbox
                .values()
                .filter(|r| {
                    r.repository == repo
                        && r.upload == UploadState::Pending
                        && matches!(r.send, Outgoing::Join(_))
                })
                .count() as u32;
            let r = m.repos.get_mut(&repo).expect("repository");
            if r.home == Home::Joining
                && let Ok(to) = home_step(r.home, HomeMove::JoinAnswered { pending_from_join })
            {
                r.home = to;
            }
            Ok(())
        })
    }

    fn not_a_member(&self, repo: &RepositoryId) -> LocalResult<()> {
        self.with(|m| {
            let Some(r) = m.repos.get_mut(repo) else {
                return Ok(());
            };
            if let Ok(to) = home_step(r.home, HomeMove::Leave) {
                r.home = to;
            }
            if r.home == Home::Leaving {
                r.copy = None;
                r.feed_position = 0;
                r.team = None;
                r.team_repository = None;
                r.home = home_step(r.home, HomeMove::LeftCleared).expect("leaving → machine");
                for row in m.outbox.values_mut() {
                    if &row.repository == repo && row.upload == UploadState::Pending {
                        row.upload = UploadState::Refused;
                        row.answer = Some(Settled::Refused(api::ErrorBody::from_refusal(
                            &Refusal::new(Code::NotMember),
                            None,
                        )));
                    }
                }
            }
            Ok(())
        })
    }

    fn feed_position(&self, repo: &RepositoryId) -> LocalResult<i64> {
        Ok(self.with(|m| m.repos.get(repo).map_or(0, |r| r.feed_position)))
    }

    fn save_copy(
        &self,
        repo: &RepositoryId,
        board: &Board,
        last_seq: i64,
        as_of: Millis,
    ) -> LocalResult<()> {
        self.with(|m| {
            let Some(r) = m.repos.get_mut(repo) else {
                return Ok(());
            };
            if r.home != Home::Team || last_seq < r.feed_position {
                return Ok(());
            }
            r.feed_position = last_seq;
            r.copy = Some((board.clone(), last_seq, as_of));
            Ok(())
        })
    }

    fn signed_out(&self) -> LocalResult<()> {
        self.with(|m| m.signed_out = true);
        Ok(())
    }
}
