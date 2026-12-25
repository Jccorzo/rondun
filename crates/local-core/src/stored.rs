//! The core on the real local store: [`Local`] and [`LocalApi`] over `store::Store`.
//!
//! Every move happens in the store's own write, guarded by the old state; this file only
//! translates. The store takes `now` on every call: the core's clock.

use crate::connections::Connections;
use crate::local::{
    ApiAnswer, ApiCall, HandleRef, Local, LocalError, LocalResult, OUTBOX_ROUTES, Outgoing, Part,
    Pending, Repo, Settled, Surface, waiting,
};
use api::error::Current;
use api::requests::{
    Board, ClaimAnswer, ClaimRequest, JoinAnswer, One, PathsRequest, ReleaseRequest,
};
use api::views::{ClaimView, PathView};
use api::{ErrorBody, MachineId, RepositoryId, TeamId};
use rules::repository::{Home, UploadState};
use rules::{Code, Millis, Refusal};
use std::sync::Arc;
use store::{ClaimRow, OutboxKind, RepositoryRow, Store, StoreError};

/// What a caller of [`StoreLocal::with`] gets when the store can't be opened: a newer rondun
/// wrote the file, or the disk doesn't let it be read for a while.
pub trait WithoutStore {
    fn without_store(e: StoreError) -> Self;
}

impl<T, E: From<StoreError>> WithoutStore for Result<T, E> {
    fn without_store(e: StoreError) -> Self {
        Err(e.into())
    }
}

impl WithoutStore for ApiAnswer {
    fn without_store(e: StoreError) -> Self {
        error_answer(e, None)
    }
}

/// Nothing was done.
impl WithoutStore for () {
    fn without_store(_: StoreError) -> Self {}
}

/// Nothing moved.
impl WithoutStore for bool {
    fn without_store(_: StoreError) -> Self {
        false
    }
}

/// How long a caller waits for its turn on the store before it opens another connection.
const TURN_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The store, shared by the core's tasks.
#[derive(Clone)]
pub struct StoreLocal {
    store: Arc<Connections>,
    now: fn() -> Millis,
    /// This machine's folders, for project files: set once by the program that opened the store
    /// (the core, the MCP server). Without them the file tools answer `unavailable`.
    folders: Arc<std::sync::OnceLock<platform::Folders>>,
    /// The MCP server of a cloud sandbox, with no core beside it: a big file is fetched only
    /// by `rondun files get`, so `sync_file_get` answers with that command.
    sandbox: Arc<std::sync::atomic::AtomicBool>,
}

fn local_err(e: StoreError) -> LocalError {
    LocalError(e.to_string())
}

/// The answer for a store error: a refusal is the server's same status and body. Anything
/// else (the store busy, a broken file) is a 500 with the code `local_store`, which `rules`
/// doesn't list (docs/open-questions.md).
fn error_answer(e: StoreError, current: Option<Current>) -> ApiAnswer {
    match e {
        StoreError::Refused(r) => {
            let body = ErrorBody::from_refusal(&r, current);
            json(body.http_status(), &body)
        }
        other => json(
            500,
            &ErrorBody {
                error: api::ErrorDetail {
                    code: rules::Code::LocalStore.into(),
                    message: other.to_string(),
                },
                current: None,
                team_copy: None,
                retry_after_ms: None,
            },
        ),
    }
}

fn json<T: serde::Serialize>(status: u16, value: &T) -> ApiAnswer {
    ApiAnswer {
        status,
        body: serde_json::to_value(value).unwrap_or_default(),
    }
}

fn repo(row: RepositoryRow) -> Repo {
    Repo {
        id: RepositoryId::new(row.id),
        home: row.home,
        team: row.team_id.map(TeamId::new),
        team_repository: row.team_repository_id.map(RepositoryId::new),
    }
}

fn claim_view(c: &ClaimRow, paths: Vec<PathView>) -> ClaimView {
    ClaimView {
        id: api::ClaimId::new(&c.id),
        item: api::ItemId::new(&c.item_id),
        session: api::SessionId::new(&c.session_id),
        status: c.status.into(),
        lease_until: c.lease_until.into(),
        paths,
        paths_version: c.paths_version,
    }
}

impl StoreLocal {
    pub fn new(store: Store, now: fn() -> Millis) -> StoreLocal {
        StoreLocal {
            store: Arc::new(Connections::new(store, TURN_WAIT)),
            now,
            folders: Arc::new(std::sync::OnceLock::new()),
            sandbox: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Answers as the MCP server of a cloud sandbox, which has no core beside it.
    pub fn in_sandbox(&self, on: bool) {
        self.sandbox.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Keeps project files in `folders` (plan 07, 5.1). Set once; a second call changes nothing.
    pub fn keep_files_in(&self, folders: platform::Folders) {
        let _ = self.folders.set(folders);
    }

    /// The folders project files are kept in, once set.
    pub fn files_folders(&self) -> Option<&platform::Folders> {
        self.folders.get()
    }

    /// Reads back what hooks spooled while the store was busy, ends claims whose lease ran
    /// out, sweeps stops, stops old agent processes after a takeover, and queues the weeks'
    /// counts that changed and the links between sessions that waited. Whether anything moved.
    /// Sessions' own files are read apart from it (`crate::loops::pass`).
    pub fn tidy(&self, spool: &std::path::Path) -> bool {
        let store_moved = self.with(|s, now| {
            let drained = s.drain_spool(spool, now).map(|d| d.done).unwrap_or(0);
            let swept = s.sweep_claims(now).unwrap_or(0);
            let _ = s.sweep_stops(now);
            let queued = s.queue_links(now).unwrap_or(false);
            drained + swept > 0 || queued
        });
        let stopped = crate::continue_work::sweep_old_processes(self);
        let counted = crate::ledger::queue_counts(self);
        store_moved || stopped || counted
    }

    /// The core's clock.
    pub fn clock(&self) -> Millis {
        (self.now)()
    }

    /// [`StoreLocal::with`] for an answer that has no word of its own for a store that can't be
    /// opened.
    pub fn try_with<T>(&self, f: impl FnOnce(&mut Store, Millis) -> T) -> Result<T, StoreError> {
        self.with(|s, now| Ok(f(s, now)))
    }

    /// Runs `f` on the store with the core's clock. Callers take turns; one that takes longer
    /// than [`TURN_WAIT`] doesn't hold up the next. When the store can't be opened, `f` doesn't
    /// run and the answer says so ([`WithoutStore`]).
    pub fn with<T: WithoutStore>(&self, f: impl FnOnce(&mut Store, Millis) -> T) -> T {
        match self.store.take() {
            Ok(mut store) => f(&mut store, (self.now)()),
            Err(e) => T::without_store(e),
        }
    }

    /// The repository a path's `{team}` and `{repository}` name: `local` and this machine's id
    /// for a repository at home here, or its team and either id for a team's.
    fn repo_for_path(&self, team: &str, repository: &str) -> Option<RepositoryRow> {
        let rows = self.with(|s, now| s.repositories(now)).ok()?;
        rows.into_iter().find(|r| {
            let named = r.id == repository || r.team_repository_id.as_deref() == Some(repository);
            let team_ok = match r.home {
                Home::Machine => team == api::LOCAL_TEAM,
                _ => r.team_id.as_deref() == Some(team),
            };
            named && team_ok
        })
    }

    /// Files are read only for sessions whose title is in their plan.
    fn board(&self, repository: &str, call: &ApiCall<'_>) -> Part {
        let folders = self.files_folders();
        let read = self.with(|s, now| {
            let board = s.board(repository, call.surface, now)?;
            let titles = folders
                .map(|folders| crate::files::views::board_titles(s, folders, &board, now))
                .unwrap_or_default();
            Ok((board, titles))
        });
        let (mut board, titles) = match read {
            Ok(read) => read,
            Err(e) => return Part::Whole(error_answer(e, None)),
        };
        titles.put(&mut board);
        match folders {
            Some(folders) if titles.need_files() => {
                let folders = folders.clone();
                Part::Files(Box::new(move || {
                    titles.read(&folders, &mut board);
                    json(200, &board)
                }))
            }
            _ => Part::Whole(json(200, &board)),
        }
    }

    fn item_view(&self, repository: &str, item: &str, call: &ApiCall<'_>) -> Option<Current> {
        // Without the titles of its sessions, which are read from files.
        let board = self
            .with(|s, now| s.board(repository, call.surface, now))
            .ok()?;
        // A joined repository uses the team's item ids on its cached board.
        let shared = self
            .with(|s, now| s.shared_id(repository, item, now))
            .ok()
            .flatten();
        board
            .items
            .into_iter()
            .find(|i| i.id.as_str() == item || shared.as_deref() == Some(i.id.as_str()))
            .map(Current::Item)
    }

    fn claim(&self, repo: &RepositoryRow, claim: &str, call: &ApiCall<'_>) -> ApiAnswer {
        let Some(Ok(req)) = call
            .body
            .map(|b| serde_json::from_value::<ClaimRequest>(b.clone()))
        else {
            return bad_input("The body is a ClaimRequest.");
        };
        let taken = self.with(|s, now| {
            s.claim(
                req.item.as_str(),
                req.session.as_str(),
                Some(claim),
                call.surface,
                now,
            )
        });
        match taken {
            Ok(t) => {
                let status = match t {
                    store::Taken::Created(_) => 201,
                    store::Taken::AlreadyYours(_) => 200,
                };
                let Some(Current::Item(item)) = self.item_view(&repo.id, req.item.as_str(), call)
                else {
                    return bad_input("No such item.");
                };
                json(
                    status,
                    &ClaimAnswer {
                        server_time: (self.now)().into(),
                        claim: claim_view(t.claim(), Vec::new()),
                        item,
                    },
                )
            }
            Err(e) => {
                let current = self.item_view(&repo.id, req.item.as_str(), call);
                error_answer(e, current)
            }
        }
    }

    fn release(&self, call: &ApiCall<'_>) -> ApiAnswer {
        let Some(Ok(req)) = call
            .body
            .map(|b| serde_json::from_value::<ReleaseRequest>(b.clone()))
        else {
            return bad_input("The body is a ReleaseRequest.");
        };
        match self.with(|s, now| s.release(req.session.as_str(), call.surface, now)) {
            Ok(Some(c)) => json(
                200,
                &One {
                    server_time: (self.now)().into(),
                    view: claim_view(&c, Vec::new()),
                },
            ),
            Ok(None) => error_answer(
                StoreError::Refused(Refusal::with_message(
                    Code::NotFound,
                    "This session holds nothing.",
                )),
                None,
            ),
            Err(e) => error_answer(e, None),
        }
    }

    fn paths(&self, call: &ApiCall<'_>) -> ApiAnswer {
        let Some(Ok(req)) = call
            .body
            .map(|b| serde_json::from_value::<PathsRequest>(b.clone()))
        else {
            return bad_input("The body is a PathsRequest.");
        };
        let paths: Vec<_> = req
            .paths
            .iter()
            .map(|p| (p.path.clone(), p.mode.0))
            .collect();
        // In a team repository the store queues `claim_paths` in the same write.
        let set = self.with(|s, now| {
            s.set_paths(
                req.session.as_str(),
                &paths,
                req.seen_version,
                call.surface,
                now,
            )
        });
        match set {
            Ok(c) => json(
                200,
                &One {
                    server_time: (self.now)().into(),
                    view: claim_view(
                        &c,
                        paths
                            .into_iter()
                            .map(|(path, mode)| PathView {
                                path,
                                mode: mode.into(),
                            })
                            .collect(),
                    ),
                },
            ),
            Err(e) => error_answer(e, None),
        }
    }
}

fn takeover_view(t: &store::TakeoverRow, now: Millis) -> api::views::TakeoverView {
    api::views::TakeoverView {
        id: api::TakeoverId::new(&t.id),
        item: api::ItemId::new(&t.item_id),
        from_session: api::SessionId::new(&t.from_session),
        to_session: t.to_session.as_deref().map(api::SessionId::new),
        reason: t.reason.into(),
        status: rules::takeover::takeover_status_at(t.state, t.offered_until, now).into(),
        offered_until: api::Time(t.offered_until.0),
        from_seq: t.from_seq,
    }
}

impl StoreLocal {
    /// `sync_confirm`: the session that accepted the takeover restates the work. The same
    /// write as the edit hook's (`Store::confirm_takeover`): the takeover is confirmed here,
    /// and for a team's it is queued for the server, whose refusal comes back as the session's
    /// warning. A team's answer is `waiting` until the server has it.
    fn confirm_takeover(&self, repo: &RepositoryRow, id: &str, call: &ApiCall<'_>) -> ApiAnswer {
        let Some(Ok(body)) = call
            .body
            .cloned()
            .map(serde_json::from_value::<api::requests::TakeoverConfirm>)
        else {
            return bad_input("The body is a TakeoverConfirm.");
        };
        let restated = store::Restated {
            goal: body.goal,
            done: body.done,
            failed: body.failed,
            next: body.next,
            test_result: body.test_result,
            plan: body.plan,
        };
        let done = self.with(|s, now| {
            let t = s.takeover(id, now)?;
            if t.to_session.as_deref() != Some(body.session.as_str()) {
                return Err(StoreError::Refused(Refusal::with_message(
                    Code::NotAllowed,
                    "Only the session that took the work over confirms it.",
                )));
            }
            let t = s.confirm_takeover(id, &restated, now)?;
            let queued = if t.on_server {
                s.pending(&repo.id, 1000, now)?
                    .into_iter()
                    .rev()
                    .find(|r| r.body["route"] == "takeover_confirm" && r.body["params"][0] == id)
                    .map(|r| r.seq)
            } else {
                None
            };
            Ok((t, queued, now))
        });
        match done {
            Ok((_, Some(seq), _)) => waiting(seq, None),
            Ok((t, None, now)) => json(
                200,
                &One {
                    server_time: api::Time(now.0),
                    view: takeover_view(&t, now),
                },
            ),
            Err(e) => error_answer(e, None),
        }
    }
}

fn bad_input(message: &str) -> ApiAnswer {
    error_answer(
        StoreError::Refused(Refusal::with_message(Code::BadInput, message)),
        None,
    )
}

impl Local for StoreLocal {
    fn machine(&self) -> LocalResult<MachineId> {
        self.with(|s, now| s.machine_id(now))
            .map(MachineId::new)
            .map_err(local_err)
    }

    fn team_repositories(&self) -> LocalResult<Vec<Repo>> {
        self.with(|s, now| s.team_repositories(now))
            .map(|rows| rows.into_iter().map(repo).collect())
            .map_err(local_err)
    }

    fn pending(&self, repository: &RepositoryId, limit: usize) -> LocalResult<Vec<Pending>> {
        let rows = self
            .with(|s, now| s.pending(repository.as_str(), limit, now))
            .map_err(local_err)?;
        let mut out = Vec::new();
        for row in rows {
            let send = match row.kind {
                OutboxKind::Join => serde_json::from_value(row.body).map(Outgoing::Join),
                OutboxKind::Change => serde_json::from_value(row.body).map(Outgoing::Change),
                OutboxKind::Request => {
                    let name = row.body["route"].as_str().unwrap_or_default();
                    let Some(route) = api::ROUTES.iter().find(|r| r.name == name) else {
                        // A row this version can't send: it would block every row after it.
                        let body = ErrorBody::from_refusal(
                            &Refusal::with_message(
                                Code::BadInput,
                                format!("No route `{name}` in this version."),
                            ),
                            None,
                        );
                        self.settle(row.seq, Settled::Refused(body))?;
                        continue;
                    };
                    let params = row.body["params"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|p| p.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    // Rows queued before the surface was kept: an agent's, the narrowest.
                    let surface = row.body["surface"]
                        .as_str()
                        .and_then(|w| w.parse().ok())
                        .unwrap_or(Surface::Agent);
                    let elsewhere: Option<api::views::RepositoryRef> =
                        serde_json::from_value(row.body["repository"].clone()).unwrap_or(None);
                    Ok(Outgoing::Request {
                        route: route.name,
                        params,
                        body: row.body["body"].clone(),
                        surface,
                        elsewhere: elsewhere.and_then(|r| Some((r.team?, r.id))),
                    })
                }
            };
            let send = send.map_err(|e| LocalError(format!("outbox row {}: {e}", row.seq)))?;
            out.push(Pending { seq: row.seq, send });
        }
        Ok(out)
    }

    fn settle(&self, seq: i64, outcome: Settled) -> LocalResult<()> {
        let (state, answer) = match outcome {
            Settled::Accepted(_) => (UploadState::Accepted, None),
            Settled::Refused(body) => (
                UploadState::Refused,
                Some(serde_json::to_string(&body).map_err(|e| LocalError(e.to_string()))?),
            ),
        };
        self.with(|s, now| s.settle(seq, state, answer.as_deref(), now))
            .map_err(local_err)
    }

    fn join_answered(&self, seq: i64, answer: &JoinAnswer) -> LocalResult<()> {
        self.with(|s, now| s.join_answered(seq, answer, now))
            .map(|_| ())
            .map_err(local_err)
    }

    fn not_a_member(&self, repository: &RepositoryId) -> LocalResult<()> {
        self.with(|s, now| s.not_a_member(repository.as_str(), now))
            .map(|_| ())
            .map_err(local_err)
    }

    fn feed_position(&self, repository: &RepositoryId) -> LocalResult<i64> {
        self.with(|s, now| s.feed_position(repository.as_str(), now))
            .map_err(local_err)
    }

    fn deliveries_due(&self, repo: &RepositoryId) -> LocalResult<Option<store::DeliveriesDue>> {
        self.with(|s, now| s.deliveries_due(repo.as_str(), now))
            .map_err(local_err)
    }

    fn deliveries_answered(
        &self,
        repo: &RepositoryId,
        due: &store::DeliveriesDue,
        answer: Option<&api::delivery::DeliveriesAnswer>,
    ) -> LocalResult<()> {
        let listed = answer.map(|a| (a.sessions.as_slice(), Millis::from(a.server_time)));
        self.with(|s, now| s.deliveries_answered(repo.as_str(), due, listed, now))
            .map_err(local_err)
    }

    fn save_successors(
        &self,
        repo: &RepositoryId,
        pairs: &[(api::SessionId, api::SessionId)],
    ) -> LocalResult<()> {
        self.with(|s, now| s.save_successors(repo.as_str(), pairs, now))
            .map_err(local_err)
    }

    fn sent_changed(
        &self,
        repo: &RepositoryId,
        changed: Option<&[api::MessageId]>,
    ) -> LocalResult<Vec<api::MessageId>> {
        self.with(|s, now| s.sent_changed(repo.as_str(), changed, now))
            .map_err(local_err)
    }

    fn sent_heard(&self, repo: &RepositoryId, read: &store::ReadMessages) -> LocalResult<()> {
        self.with(|s, now| s.sent_heard(repo.as_str(), read, now))
            .map_err(local_err)
    }

    fn sent_to_read(&self, repo: &RepositoryId) -> LocalResult<Vec<api::MessageId>> {
        self.with(|s, now| s.sent_to_read(repo.as_str(), now))
            .map_err(local_err)
    }

    fn follow_sent(&self, repo: &RepositoryId, read: &store::ReadMessages) -> LocalResult<bool> {
        self.with(|s, now| s.follow_sent(repo.as_str(), read, now))
            .map_err(local_err)
    }

    fn save_copy(
        &self,
        repository: &RepositoryId,
        board: &Board,
        last_seq: i64,
        as_of: Millis,
    ) -> LocalResult<()> {
        // `false`: a newer copy is there already, which is what the compare and set is for.
        self.with(|s, now| s.save_copy(repository.as_str(), board, last_seq, as_of, now))
            .map(|_| ())
            .map_err(local_err)
    }

    fn forget_person(&self) -> LocalResult<()> {
        self.with(|s, now| {
            s.save_teams(&[], now)?;
            s.set_person(None, now)
        })
        .map_err(local_err)
    }

    fn outcome(&self, seq: i64) -> LocalResult<Option<Settled>> {
        let row = self
            .with(|s, now| s.outbox_row(seq, now))
            .map_err(local_err)?;
        Ok(match row.upload {
            UploadState::Pending => None,
            UploadState::Accepted => Some(Settled::Accepted(serde_json::Value::Null)),
            UploadState::Refused => {
                let body = row
                    .answer
                    .as_deref()
                    .and_then(|a| serde_json::from_str(a).ok())
                    .unwrap_or_else(|| ErrorBody::from_refusal(&Refusal::new(Code::Stale), None));
                Some(Settled::Refused(body))
            }
        })
    }

    fn session_repository(&self, session: &api::SessionId) -> LocalResult<Option<RepositoryId>> {
        match self.with(|s, now| s.session(session.as_str(), now)) {
            Ok(row) => Ok(Some(RepositoryId::new(row.repository_id))),
            Err(e) if e.code() == Some(Code::NotFound) => Ok(None),
            Err(e) => Err(local_err(e)),
        }
    }

    fn shared_item(&self, repo: &RepositoryId, item: &api::ItemId) -> LocalResult<api::ItemId> {
        let shared = self
            .with(|s, now| s.shared_id(repo.as_str(), item.as_str(), now))
            .map_err(local_err)?;
        Ok(shared.map(api::ItemId::new).unwrap_or_else(|| item.clone()))
    }
    fn to_place(&self) -> LocalResult<Vec<crate::local::NewRepository>> {
        let rows = self
            .with(|s, now| s.repositories_to_place(now))
            .map_err(local_err)?;
        Ok(rows
            .into_iter()
            .map(|r| crate::local::NewRepository {
                id: RepositoryId::new(r.id),
                root_key: r.root_key,
            })
            .collect())
    }

    fn place(
        &self,
        repo: &RepositoryId,
        step: rules::moves::NewRepositoryStep,
        workspace: Option<&TeamId>,
        copy: Option<&api::views::TeamCopy>,
    ) -> LocalResult<()> {
        self.with(|s, now| {
            s.place_repository(
                repo.as_str(),
                step,
                workspace.map(TeamId::as_str),
                copy,
                now,
            )
        })
        .map(|_| ())
        .map_err(local_err)
    }

    fn new_repositories(&self) -> LocalResult<rules::settings::NewRepositories> {
        self.with(|s, now| s.new_repositories(now))
            .map_err(local_err)
    }

    fn cache_me(&self, me: &api::requests::MeAnswer) -> LocalResult<()> {
        self.with(|s, now| {
            let rows: Vec<store::TeamCacheRow> = me
                .teams
                .iter()
                .map(|t| store::TeamCacheRow::of_view(t, now))
                .collect();
            s.save_teams(&rows, now)?;
            s.set_person(Some(me.person.id.as_str()), now)
        })
        .map_err(local_err)
    }

    fn pending_moves(&self) -> LocalResult<Vec<crate::local::PendingMove>> {
        let rows = self
            .with(|s, now| s.pending_moves(now))
            .map_err(local_err)?;
        Ok(rows
            .into_iter()
            .map(|m| crate::local::PendingMove {
                id: api::MoveId::new(&m.id),
                from: TeamId::new(&m.from_team),
                request: m.request(),
            })
            .collect())
    }

    fn move_answered(
        &self,
        id: &api::MoveId,
        answer: &api::requests::MoveAnswer,
    ) -> LocalResult<()> {
        self.with(|s, now| s.move_answered(id.as_str(), answer, now))
            .map(|_| ())
            .map_err(local_err)
    }

    fn move_refused(&self, id: &api::MoveId, body: &ErrorBody) -> LocalResult<()> {
        self.with(|s, now| s.move_refused(id.as_str(), body, now))
            .map(|_| ())
            .map_err(local_err)
    }

    fn rehome(&self, repo: &RepositoryId, from: &TeamId, to: &TeamId) -> LocalResult<()> {
        self.with(|s, now| s.rehome(repo.as_str(), from.as_str(), to.as_str(), now))
            .map(|_| ())
            .map_err(local_err)
    }

    fn left_behind(&self, session: &api::SessionId) -> LocalResult<bool> {
        self.with(|s, now| s.left_behind(session.as_str(), now))
            .map_err(local_err)
    }
}

/// The session that makes a queued write, as its body names it: the server refuses the write
/// with `session_over` once that session is over, so the store refuses it before queueing.
fn writing_session(route: &str, body: &serde_json::Value) -> Option<String> {
    use api::requests::{AnswerRequest, HandoffPut, NotePut, TakeoverAccept, TakeoverConfirm};
    fn parse<T: serde::de::DeserializeOwned>(body: &serde_json::Value) -> Option<T> {
        serde_json::from_value(body.clone()).ok()
    }
    let session = match route {
        "message_answer" => parse::<AnswerRequest>(body)?.session?,
        "note" => parse::<NotePut>(body)?.session,
        "handoff" => parse::<HandoffPut>(body)?.session,
        "takeover_accept" => parse::<TakeoverAccept>(body)?.session,
        "takeover_confirm" => parse::<TakeoverConfirm>(body)?.session,
        _ => return None,
    };
    Some(session.as_str().to_owned())
}

impl StoreLocal {
    /// `PUT /messages/{message}` in a team repository: the store decides who gets it.
    fn send_message(
        &self,
        repository: &str,
        id: &str,
        body: serde_json::Value,
        surface: Surface,
    ) -> ApiAnswer {
        let put: api::requests::MessagePut = match serde_json::from_value(body) {
            Ok(put) => put,
            Err(_) => return error_answer(StoreError::Refused(not_a_message()), None),
        };
        match self.with(|s, now| s.send_message(repository, id, put, surface, now)) {
            Ok(sent) => waiting(sent.seq, sent.instead),
            Err(e) => error_answer(e, None),
        }
    }
}

fn not_a_message() -> Refusal {
    Refusal::with_message(Code::BadInput, "The body is a MessagePut.")
}

/// The team's own checks of a queued write's body, from `rules`, the ones the server makes
/// before anything else: a refusal here is the one the server would give.
fn refused_before_queueing(route: &str, body: Option<&serde_json::Value>) -> Option<Refusal> {
    match route {
        "message" => {
            let put: api::requests::MessagePut = match body.cloned().map(serde_json::from_value) {
                Some(Ok(p)) => p,
                _ => return Some(not_a_message()),
            };
            rules::message::send(put.kind.0, &put.body, put.due_at.map(|t| Millis(t.0))).err()
        }
        _ => None,
    }
}

impl crate::local::LocalApi for StoreLocal {
    fn begin(&self, call: &ApiCall<'_>) -> Option<Part> {
        let matched = api::routes::find(call.method, call.path)?;
        if matched.route.name != "board" {
            return self.answer(call).map(Part::Whole);
        }
        let repo = self.repo_for_path(matched.param("team")?, matched.param("repository")?)?;
        Some(self.board(&repo.id, call))
    }

    fn answer(&self, call: &ApiCall<'_>) -> Option<ApiAnswer> {
        let matched = api::routes::find(call.method, call.path)?;
        let repo = self.repo_for_path(matched.param("team")?, matched.param("repository")?)?;
        let name = matched.route.name;
        match name {
            "board" => Some(self.board(&repo.id, call).whole()),
            "claim" => Some(self.claim(&repo, matched.param("claim")?, call)),
            "claim_release" => Some(self.release(call)),
            "claim_paths" => Some(self.paths(call)),
            "takeover_confirm" => {
                Some(self.confirm_takeover(&repo, matched.param("takeover")?, call))
            }
            _ if repo.home != Home::Machine && OUTBOX_ROUTES.contains(&name) => {
                // What the team would refuse is refused now, with its words, not after a
                // "waiting" the asker takes for a success.
                if let Some(refused) = refused_before_queueing(name, call.body) {
                    return Some(error_answer(StoreError::Refused(refused), None));
                }
                let params: Vec<&str> = matched.params[2..].to_vec();
                let entity = params.first().copied().unwrap_or(repo.id.as_str());
                let body = call.body.cloned().unwrap_or(serde_json::Value::Null);
                if name == "message" {
                    return Some(self.send_message(&repo.id, entity, body, call.surface));
                }
                let by = writing_session(name, &body);
                Some(
                    match self.with(|s, now| match &by {
                        Some(session) => s.enqueue_session_request(
                            session,
                            &repo.id,
                            name,
                            &params,
                            &body,
                            entity,
                            call.surface,
                            now,
                        ),
                        None => s.enqueue_request(
                            &repo.id,
                            name,
                            &params,
                            &body,
                            entity,
                            call.surface,
                            now,
                        ),
                    }) {
                        Ok(seq) => waiting(seq, None),
                        Err(e) => error_answer(e, None),
                    },
                )
            }
            // Messages, takeovers and notes of a repository at home here aren't in the store
            // yet; a team's reads beyond the board go to the server.
            _ => None,
        }
    }

    fn files_tool(
        &self,
        session: &HandleRef,
        call: &crate::local::FilesCall,
    ) -> Result<serde_json::Value, Refusal> {
        use crate::files::tools;
        use crate::local::FilesCall;
        let Some(folders) = self.folders.get() else {
            return Err(Refusal::with_message(
                Code::Unavailable,
                "Project files aren't kept by this server.",
            ));
        };
        let repository = session.repository.as_str();
        let json = |v: Result<serde_json::Value, serde_json::Error>| {
            v.map_err(|e| Refusal::with_message(Code::Internal, e.to_string()))
        };
        self.try_with(|s, now| match call {
            FilesCall::List(i) => {
                tools::files_list(s, folders, repository, session.session.as_str(), i, now)
                    .map_err(|e| e.refusal())
                    .and_then(|v| json(serde_json::to_value(v)))
            }
            FilesCall::Read(i) => {
                tools::file_read(s, folders, repository, session.session.as_str(), i, now)
                    .map_err(|e| e.refusal())
                    .and_then(|v| json(serde_json::to_value(v)))
            }
            FilesCall::Search(i) => crate::files::find::search(s, folders, repository, i, now)
                .map_err(|e| e.refusal())
                .and_then(|v| json(serde_json::to_value(v))),
            FilesCall::History(i) => tools::file_history(s, folders, repository, i, now)
                .map_err(|e| e.refusal())
                .and_then(|v| json(serde_json::to_value(v))),
            FilesCall::Get(i) => {
                let sandbox = self.sandbox.load(std::sync::atomic::Ordering::Relaxed);
                tools::file_get(s, folders, repository, i, sandbox, now)
                    .map_err(|e| e.refusal())
                    .and_then(|v| json(serde_json::to_value(v)))
            }
            FilesCall::Write(i) => {
                let (written, said) =
                    tools::file_write(s, folders, repository, session.session.as_str(), i, now)
                        .map_err(|e| e.refusal())?;
                let mut v = json(serde_json::to_value(written))?;
                if let (Some(said), Some(o)) = (said, v.as_object_mut()) {
                    o.insert("message".into(), said.into());
                }
                Ok(v)
            }
        })
        .map_err(|e| Refusal::with_message(Code::LocalStore, e.to_string()))?
    }

    fn file_look(
        &self,
        session: &HandleRef,
        input: &api::project_media::FileLookInput,
    ) -> Result<(serde_json::Value, Option<Vec<u8>>), Refusal> {
        let Some(folders) = self.folders.get() else {
            return Err(Refusal::with_message(
                Code::Unavailable,
                "Project files aren't kept by this server.",
            ));
        };
        let repository = session.repository.as_str();
        // The store is let go before a preview is read or made: decoding takes seconds.
        let looked = self
            .with(|s, now| {
                crate::files::tools::file_look(
                    s,
                    folders,
                    repository,
                    session.session.as_str(),
                    input,
                    now,
                )
            })
            .map_err(|e| e.refusal())?
            .finish(folders);
        let mut v = serde_json::to_value(&looked.look)
            .map_err(|e| Refusal::with_message(Code::Internal, e.to_string()))?;
        if let (Some(said), Some(o)) = (looked.message, v.as_object_mut()) {
            o.insert("message".into(), said.into());
        }
        Ok((v, looked.jpeg))
    }

    fn server_repository(&self, team: &str, repository: &str) -> Option<RepositoryId> {
        let repo = self.repo_for_path(team, repository)?;
        repo.team_repository_id
            .filter(|id| id != repository)
            .map(RepositoryId::new)
    }

    fn session_by_handle(&self, handle: &api::SessionHandle) -> LocalResult<Option<HandleRef>> {
        let found = self.with(|s, now| {
            let session = match s.session(handle.as_str(), now) {
                Ok(session) => session,
                Err(e) if e.code() == Some(Code::NotFound) => return Ok(None),
                Err(e) => return Err(e),
            };
            let repo = s.repository(&session.repository_id, now)?;
            let claim = s.held_claim(&session.id, now)?;
            // The takeover it accepted and hasn't confirmed: the rule the edit hook asks too.
            let takeover = s
                .takeover_of_session(&session.id, now)?
                .filter(|t| rules::takeover::edits_wait_for_confirm(Some(t.state)))
                .map(|t| api::TakeoverId::new(t.id));
            Ok(Some((session, repo, claim, takeover)))
        });
        let Some((session, repo, claim, takeover)) = found.map_err(local_err)? else {
            return Ok(None);
        };
        Ok(Some(HandleRef {
            team: match repo.home {
                Home::Machine => api::LOCAL_TEAM.to_owned(),
                _ => repo.team_id.clone().unwrap_or_default(),
            },
            repository: RepositoryId::new(&repo.id),
            session: api::SessionId::new(&session.id),
            item: claim.as_ref().map(|c| api::ItemId::new(&c.item_id)),
            claim: claim.as_ref().map(|c| api::ClaimId::new(&c.id)),
            takeover,
        }))
    }

    fn addressee(
        &self,
        repo: &RepositoryId,
        handle: &api::SessionHandle,
    ) -> Result<api::SessionId, Refusal> {
        self.with(|s, now| s.addressee(repo.as_str(), handle.as_str(), now))
            .map_err(|e| match e {
                StoreError::Refused(r) => r,
                other => Refusal::with_message(Code::LocalStore, other.to_string()),
            })
    }

    fn item_by_ref(
        &self,
        repository: &RepositoryId,
        text: &str,
    ) -> LocalResult<Option<api::ItemId>> {
        match self.with(|s, now| s.team_item(repository.as_str(), text, now)) {
            Ok(item) => Ok(Some(api::ItemId::new(item.id))),
            Err(e) if e.code() == Some(Code::NotFound) => Ok(None),
            Err(e) => Err(local_err(e)),
        }
    }
}
