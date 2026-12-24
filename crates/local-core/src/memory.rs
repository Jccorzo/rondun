//! An in-memory [`Local`], for tests, until the store implements the trait on `local.db`.
//!
//! It keeps one value per thing, as the store's tables do, and makes the same moves through
//! `rules`: the home by `rules::repository::home_step`, outbox rows by `upload_step`. Its state
//! survives the core: a test drops a [`crate::sync::Sync`] (the core stopping half way) and
//! makes a new one on the same `MemoryLocal` (the core starting again).

use crate::local::*;
use api::requests::{Board, Change, ChangeBody, JoinAnswer, JoinItem, JoinRequest};
use api::{
    ChangeId, ClaimId, ItemId, MachineId, RepositoryId, SessionHandle, SessionId, TeamId, Time,
};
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
    repository: RepositoryId,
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
    /// Sessions this machine runs: their repository and handle.
    sessions: BTreeMap<SessionId, (RepositoryId, SessionHandle)>,
    /// The claim each session made here, and its item.
    claims: HashMap<SessionId, (ClaimId, ItemId)>,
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
    pub fn add_item(&self, repo: &RepositoryId, number: Option<i64>, title: &str) -> ItemId {
        let id = ItemId::new(new_id());
        self.with(|m| {
            m.items.insert(
                id.clone(),
                MemItem {
                    repository: repo.clone(),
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
                        done: false,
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
                            history: None,
                            sessions: Vec::new(),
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

    /// A request for a route, as the store writes one for a claim or a message, asked by an
    /// agent. Returns the row's number.
    pub fn request(
        &self,
        repo: &RepositoryId,
        route: &'static str,
        params: Vec<String>,
        body: serde_json::Value,
    ) -> i64 {
        self.request_for(repo, route, params, body, Surface::Agent)
    }

    /// [`MemoryLocal::request`], asked by `surface`.
    pub fn request_for(
        &self,
        repo: &RepositoryId,
        route: &'static str,
        params: Vec<String>,
        body: serde_json::Value,
        surface: Surface,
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
                        surface,
                        elsewhere: None,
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

    fn session_repository(&self, session: &SessionId) -> LocalResult<Option<RepositoryId>> {
        Ok(self.with(|m| m.sessions.get(session).map(|(r, _)| r.clone())))
    }

    fn shared_item(&self, _repo: &RepositoryId, item: &ItemId) -> LocalResult<ItemId> {
        Ok(self.shared_id(item).unwrap_or_else(|| item.clone()))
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
                            surface,
                            elsewhere,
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
                                surface: *surface,
                                elsewhere: elsewhere.clone(),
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

    fn outcome(&self, seq: i64) -> LocalResult<Option<Settled>> {
        Ok(self.with(|m| m.outbox.get(&seq).and_then(|r| r.answer.clone())))
    }
}

// ---- The local API, for team repositories ----

impl MemoryLocal {
    /// A session starts, as its start hook records it. Returns its id and handle.
    pub fn start_session(&self, repo: &RepositoryId, at: Millis) -> (SessionId, SessionHandle) {
        let session = SessionId::new(new_id());
        let handle = SessionHandle::new(rules::session::handle(session.as_str()));
        self.with(|m| {
            m.sessions
                .insert(session.clone(), (repo.clone(), handle.clone()))
        });
        self.record(
            repo,
            ChangeBody::SessionEvent {
                session: session.clone(),
                agent: api::Word(rules::session::Agent::ClaudeCode),
                external_id: format!("conv-{session}"),
                generation: 1,
                attended: true,
                event: api::Word(rules::session::HookEvent::Start),
                reason: None,
                title: None,
                limit_resets_at: None,
                child: false,
            },
            at,
        );
        (session, handle)
    }

    fn repo_for_path(m: &Mem, team: &str, repo: &str) -> Option<RepositoryId> {
        m.repos
            .iter()
            .find(|(id, r)| {
                r.home != Home::Machine
                    && r.team.as_ref().is_some_and(|t| t.as_str() == team)
                    && (id.as_str() == repo
                        || r.team_repository
                            .as_ref()
                            .is_some_and(|t| t.as_str() == repo))
            })
            .map(|(id, _)| id.clone())
    }
}

impl LocalApi for MemoryLocal {
    fn server_repository(&self, team: &str, repository: &str) -> Option<RepositoryId> {
        let repo = self.with(|m| MemoryLocal::repo_for_path(m, team, repository))?;
        self.team_repository(&repo)
            .filter(|id| id.as_str() != repository)
    }

    fn answer(&self, call: &ApiCall<'_>) -> Option<ApiAnswer> {
        let matched = api::routes::find(call.method, call.path)?;
        let (team, repo) = (matched.param("team")?, matched.param("repository")?);
        let repo = self.with(|m| MemoryLocal::repo_for_path(m, team, repo))?;
        let name = matched.route.name;
        if name == "board" {
            let (mut board, _, as_of) = self.copy(&repo)?;
            board.as_of = Some(as_of.into());
            // As the store does: this machine's id for the repository.
            board.repository.id = repo.clone();
            return Some(ApiAnswer {
                status: 200,
                body: serde_json::to_value(board).ok()?,
            });
        }
        if !OUTBOX_ROUTES.contains(&name) {
            return None;
        }
        let params: Vec<String> = matched.params[2..]
            .iter()
            .map(|p| (*p).to_owned())
            .collect();
        let body = call.body.cloned().unwrap_or(serde_json::Value::Null);
        let route = matched.route.name;
        if name == "claim"
            && let (Some(claim), Ok(req)) = (
                params.first(),
                serde_json::from_value::<api::requests::ClaimRequest>(body.clone()),
            )
        {
            self.with(|m| {
                m.claims
                    .insert(req.session, (ClaimId::new(claim.clone()), req.item))
            });
        }
        let seq = self.request(&repo, route, params, body);
        Some(waiting(seq, None))
    }

    fn session_by_handle(&self, handle: &SessionHandle) -> LocalResult<Option<HandleRef>> {
        Ok(self.with(|m| {
            let ids = m.sessions.keys().map(SessionId::as_str);
            let rules::session::HandleMatch::One(id) =
                rules::session::resolve_handle(handle.as_str(), ids)
            else {
                return None;
            };
            let (session, (repo, _)) = m.sessions.iter().find(|(s, _)| s.as_str() == id)?;
            let r = &m.repos[repo];
            let claim = m.claims.get(session);
            Some(HandleRef {
                team: r.team.as_ref()?.as_str().to_owned(),
                repository: repo.clone(),
                session: session.clone(),
                item: claim.map(|c| c.1.clone()),
                claim: claim.map(|c| c.0.clone()),
                takeover: None,
            })
        }))
    }

    fn item_by_ref(&self, repo: &RepositoryId, text: &str) -> LocalResult<Option<ItemId>> {
        let number = text.trim_start_matches('#').parse::<i64>().ok();
        Ok(self.with(|m| {
            m.items
                .iter()
                .filter(|(_, i)| &i.repository == repo)
                .find(|(id, i)| id.as_str() == text || (number.is_some() && i.number == number))
                .map(|(id, _)| id.clone())
        }))
    }
}
