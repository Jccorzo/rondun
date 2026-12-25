//! A fake local core: it answers the socket's JSON lines (`api::socket`) from the example
//! answers, keeps a small state that tests and the desktop app's demo can move, and pushes
//! feed events to every connection.
//!
//! It knows no transport: [`FakeCore::serve`] takes any reader and writer, so the desktop's
//! tests put it behind a real Unix socket or named pipe, and unit tests behind a pipe in memory.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex};

use api::error::{Current, ErrorBody};
use api::examples::{NOW, item, session};
use api::feed::{FeedEvent, FeedKind};
use api::local::{
    DiffLine, LocalRepository, RepositoriesAnswer, SetupApply, SetupPreviewRequest,
    SetupPreviewView,
};
use api::requests::{Board, One, TakeoverOffer, ToolsAnswer};
use api::routes::{self, Method};
use api::socket::{Hello, HelloAnswer, SocketAnswer, SocketEvent, SocketMessage, SocketRequest};
use api::views::{
    ActionView, Counts, HolderView, ItemView, RepositoryRef, SessionView, TakeoverView, ToolView,
};
use api::{ItemId, OpenWord, RepositoryId, SessionHandle, SessionId, TakeoverId, Time, Version};
use rules::ClosedList;
use rules::item::ItemStatus;
use rules::repository::Home;
use rules::session::{Agent, PauseReason};
use rules::setup::{ConnectionWord, DiffSide, SetupChange};
use rules::takeover::TakeoverStatus;
use rules::words::SessionWord;

mod plans;
pub use plans::OrderFailure;

/// The demo repository's id.
pub const REPO: &str = "0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a60";
/// The demo's stopped session (Claude Code, usage limit), whose work is continued.
pub const STOPPED: &str = "5e55a1c0-0000-4000-8000-0000000000a1";

/// How the next apply of a settings change fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyFailure {
    /// The file changed after the preview: `409 stale` with the new preview.
    Changed,
    /// The file is read-only: `403 not_allowed`.
    ReadOnly,
    /// The file isn't valid JSON: `400 bad_input`.
    NotJson,
}

type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

struct State {
    now: Time,
    tools: Vec<ToolView>,
    /// The settings file's hash per tool word; changes with every write.
    files: BTreeMap<String, u32>,
    repositories: Vec<LocalRepository>,
    boards: BTreeMap<String, Board>,
    takeovers: BTreeMap<String, TakeoverView>,
    fail_next_apply: Option<ApplyFailure>,
    seq: i64,
    requests: Vec<SocketRequest>,
    connections: Vec<Writer>,
    /// The weekly counts `local_ledger` answers, newest first.
    weeks: Vec<api::views::LedgerWeek>,
    /// Loop watches `local_ledger` lists.
    loops: Vec<api::views::LoopView>,
    settings: api::local::MachineSettings,
    plans: Vec<plans::PlanFile>,
    fail_next_order: Option<OrderFailure>,
    /// Answers held back: requests whose answer the test releases later.
    hold: bool,
    held: Vec<(Writer, SocketAnswer)>,
}

/// A fake core, shared by every connection to it.
pub struct FakeCore {
    state: Mutex<State>,
}

fn tool(agent: Agent, found: bool, word: ConnectionWord) -> ToolView {
    let file = match agent {
        Agent::ClaudeCode => "~/.claude/settings.json",
        Agent::Antigravity => "~/.gemini/config/hooks.json",
        Agent::Codex => "~/.codex/hooks.json",
        Agent::OpenCode => "~/.config/opencode/plugins/rondun.js",
        Agent::Cursor => "~/.grok/hooks/rondun.json",
    };
    ToolView {
        tool: agent.into(),
        connection: word.into(),
        found,
        file: file.into(),
    }
}

fn minutes(now: Time, m: i64) -> Time {
    Time(now.0 + m * 60_000)
}

fn demo_session(
    now: Time,
    id: &str,
    agent: Agent,
    word: SessionWord,
    item: Option<&str>,
    last: i64,
) -> SessionView {
    let mut s = session(word);
    s.id = SessionId::new(id);
    s.handle = SessionHandle::new(format!("s_{}", &id[id.len() - 4..]));
    s.agent = agent.into();
    s.item = item.map(ItemId::new);
    s.last_event_at = minutes(now, last);
    s.ended_at = s.ended_at.map(|_| minutes(now, last));
    s
}

fn demo_item(
    now: Time,
    id: &str,
    title: &str,
    status: ItemStatus,
    holder: Option<(&str, Agent)>,
) -> ItemView {
    let mut i = item(status);
    i.id = ItemId::new(id);
    i.title = title.into();
    i.number = None;
    i.source = rules::item::Source::Local.into();
    i.share = rules::repository::ShareStatus::OnlyHere.into();
    i.holder = match (i.holder.take(), holder) {
        (Some(h), Some((session, agent))) => Some(HolderView {
            session: SessionId::new(session),
            handle: SessionHandle::new(format!("s_{}", &session[session.len() - 4..])),
            agent: agent.into(),
            lease_until: minutes(now, 11),
            ..h
        }),
        _ => None,
    };
    i.saved_work_at = Some(minutes(now, -3));
    i
}

fn demo_board(now: Time) -> Board {
    let s = |n: u32| format!("5e55a1c0-0000-4000-8000-0000000000a{n}");
    let it = |n: u32| format!("17e40000-0000-4000-8000-0000000000b{n}");
    let sessions = vec![
        {
            let mut v = demo_session(
                now,
                STOPPED,
                Agent::ClaudeCode,
                SessionWord::Stopped,
                Some(&it(1)),
                -4,
            );
            v.pause_reason = Some(PauseReason::RateLimit.into());
            v
        },
        demo_session(
            now,
            &s(2),
            Agent::Antigravity,
            SessionWord::Quiet,
            Some(&it(2)),
            -31,
        ),
        demo_session(
            now,
            &s(3),
            Agent::Antigravity,
            SessionWord::Working,
            Some(&it(3)),
            -1,
        ),
        demo_session(
            now,
            &s(4),
            Agent::ClaudeCode,
            SessionWord::Working,
            Some(&it(4)),
            0,
        ),
        demo_session(
            now,
            &s(5),
            Agent::ClaudeCode,
            SessionWord::Waiting,
            Some(&it(5)),
            -12,
        ),
        demo_session(now, &s(6), Agent::ClaudeCode, SessionWord::Ended, None, -95),
    ];
    let items = vec![
        demo_item(
            now,
            &it(1),
            "Checkout fails when the cart is empty",
            ItemStatus::Paused,
            Some((STOPPED, Agent::ClaudeCode)),
        ),
        demo_item(
            now,
            &it(2),
            "Rename the price helpers",
            ItemStatus::InProgress,
            Some((&s(2), Agent::Antigravity)),
        ),
        demo_item(
            now,
            &it(3),
            "Add a coupon field to the cart",
            ItemStatus::InProgress,
            Some((&s(3), Agent::Antigravity)),
        ),
        demo_item(
            now,
            &it(4),
            "Speed up the product search",
            ItemStatus::InProgress,
            Some((&s(4), Agent::ClaudeCode)),
        ),
        demo_item(
            now,
            &it(5),
            "Fix the flaky cart test",
            ItemStatus::InProgress,
            Some((&s(5), Agent::ClaudeCode)),
        ),
    ];
    Board {
        server_time: now,
        repository: repository(),
        items,
        sessions,
        questions: vec![],
        notices: vec![],
        notes: vec![],
        counts: Counts {
            needs_you: 2,
            ready: 0,
            in_progress: 4,
            open_questions: 0,
        },
        links: None,
        as_of: None,
    }
}

fn repository() -> RepositoryRef {
    RepositoryRef {
        id: RepositoryId::new(REPO),
        name: "shop".into(),
        home: Home::Machine.into(),
        team: None,
    }
}

impl FakeCore {
    /// A core with work going on: four tools, one repository, six sessions, one of them stopped
    /// by a usage limit, as `now` sees it.
    pub fn demo(now: Time) -> Arc<FakeCore> {
        let mut boards = BTreeMap::new();
        boards.insert(REPO.to_owned(), demo_board(now));
        Arc::new(FakeCore {
            state: Mutex::new(State {
                now,
                tools: vec![
                    tool(Agent::ClaudeCode, true, ConnectionWord::Connected),
                    tool(Agent::Antigravity, true, ConnectionWord::Connected),
                    tool(Agent::Codex, false, ConnectionWord::NotConnected),
                    tool(Agent::Cursor, true, ConnectionWord::NotConnected),
                ],
                files: BTreeMap::new(),
                repositories: vec![LocalRepository {
                    repository: repository(),
                    team_repository: None,
                    folder: "/Users/ana/code/shop".into(),
                    is_git: true,
                    team: None,
                    project: None,
                    checkouts: vec!["/Users/ana/code/shop".into()],
                    remote: None,
                    cloud_agents: Vec::new(),
                    refused: None,
                    moving_to: None,
                    team_copy: None,
                }],
                boards,
                takeovers: BTreeMap::new(),
                fail_next_apply: None,
                seq: 0,
                requests: Vec::new(),
                connections: Vec::new(),
                weeks: Vec::new(),
                loops: Vec::new(),
                settings: api::local::MachineSettings {
                    version: 0,
                    continue_with: rules::settings::ContinueWith::Ask.into(),
                    team_features: rules::settings::TeamFeatures::Off.into(),
                    share_counts: rules::settings::ShareCounts::Off.into(),
                    pilot_phase: rules::settings::PilotPhase::None.into(),
                    new_repositories: Some(rules::settings::NewRepositories::Cloud.into()),
                    link_questions: Some(rules::settings::LinkQuestions::On.into()),
                },
                plans: Vec::new(),
                fail_next_order: None,
                hold: false,
                held: Vec::new(),
            }),
        })
    }

    /// A core on a new computer: tools found, none connected, no repository.
    pub fn first_open(now: Time) -> Arc<FakeCore> {
        let core = FakeCore::demo(now);
        {
            let mut s = core.state();
            for t in &mut s.tools {
                t.connection = ConnectionWord::NotConnected.into();
            }
            s.repositories.clear();
            s.boards.clear();
        }
        core
    }

    /// The demo at the examples' fixed time.
    pub fn new() -> Arc<FakeCore> {
        FakeCore::demo(NOW)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<SocketRequest> {
        self.state().requests.clone()
    }

    /// The board of the demo repository as it is now.
    pub fn board(&self) -> Board {
        self.state()
            .boards
            .get(REPO)
            .cloned()
            .expect("the demo board")
    }

    /// Sets how the core sees one tool: found on this computer or not, and its connection.
    pub fn set_tool(&self, agent: Agent, found: bool, word: ConnectionWord) {
        let mut s = self.state();
        if let Some(t) = s.tools.iter_mut().find(|t| t.tool.known() == Some(agent)) {
            *t = tool(agent, found, word);
        }
    }

    /// Makes the next apply fail this way.
    pub fn fail_next_apply(&self, how: ApplyFailure) {
        self.state().fail_next_apply = Some(how);
    }

    /// Changes a tool's settings file, as a person editing it would.
    pub fn touch_file(&self, tool: Agent) {
        *self
            .state()
            .files
            .entry(tool.as_str().to_owned())
            .or_default() += 1;
    }

    /// Holds every answer back until [`FakeCore::release`].
    pub fn hold_answers(&self) {
        self.state().hold = true;
    }

    /// Sends the held answers, newest first, then answers at once again.
    pub fn release(&self) {
        let held = {
            let mut s = self.state();
            s.hold = false;
            std::mem::take(&mut s.held)
        };
        for (w, a) in held.into_iter().rev() {
            let _ = send(&w, &SocketMessage::Answer(a));
        }
    }

    /// Moves a session to `word`, as its tool's hooks would, and tells every connection.
    pub fn set_word(&self, session: &str, word: SessionWord, reason: Option<PauseReason>) {
        let mut s = self.state();
        let now = s.now;
        let board = s.boards.get_mut(REPO).expect("the demo board");
        if let Some(v) = board.sessions.iter_mut().find(|v| v.id.as_str() == session) {
            v.word = word.into();
            v.pause_reason = reason.map(Into::into);
            v.last_event_at = now;
        }
        let words: Vec<_> = board
            .sessions
            .iter()
            .filter_map(|v| v.word.known())
            .collect();
        board.counts.needs_you = words
            .iter()
            .filter(|w| matches!(w, SessionWord::Stopped | SessionWord::Quiet))
            .count() as u32;
        drop(s);
        self.event(FeedKind::Session, session);
    }

    /// The weeks `local_ledger` answers, newest first.
    pub fn set_weeks(&self, weeks: Vec<api::views::LedgerWeek>) {
        self.state().weeks = weeks;
    }

    /// A session's loop watch, as the core's pass would leave it.
    pub fn set_loop(
        &self,
        session: &str,
        state: rules::ledger::LoopState,
        signal: Option<rules::ledger::LoopSignal>,
    ) {
        let mut s = self.state();
        s.loops.retain(|l| l.session.as_str() != session);
        s.loops.push(api::views::LoopView {
            session: SessionId::new(session),
            state: state.into(),
            signal: signal.map(Into::into),
        });
        drop(s);
        self.event(FeedKind::Session, session);
    }

    /// The machine's pilot phase, as the server would set it.
    pub fn set_pilot_phase(&self, phase: rules::settings::PilotPhase) {
        let mut s = self.state();
        s.settings.pilot_phase = phase.into();
        s.settings.version += 1;
    }

    /// The takeovers offered and not yet accepted or cancelled.
    pub fn offered(&self) -> Vec<String> {
        self.state()
            .takeovers
            .iter()
            .filter(|(_, t)| t.status.known() == Some(TakeoverStatus::Offered))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The new tool started: the takeover is accepted, the old session is taken over and a new
    /// session of `agent` holds the item.
    pub fn accept_takeover(&self, takeover: &str, agent: Agent) {
        let mut s = self.state();
        let now = s.now;
        let Some(t) = s.takeovers.get_mut(takeover) else {
            return;
        };
        let new_id = "5e55a1c0-0000-4000-8000-0000000000c1";
        t.status = TakeoverStatus::Accepted.into();
        t.to_session = Some(SessionId::new(new_id));
        t.from_seq = Some(7);
        let t = t.clone();
        let board = s.boards.get_mut(REPO).expect("the demo board");
        if let Some(old) = board.sessions.iter_mut().find(|v| v.id == t.from_session) {
            old.word = SessionWord::TakenOver.into();
            old.pause_reason = None;
            old.ended_at = Some(now);
            old.item = None;
        }
        let mut fresh = demo_session(
            now,
            new_id,
            agent,
            SessionWord::Working,
            Some(t.item.as_str()),
            0,
        );
        fresh.last_event_at = now;
        board.sessions.push(fresh);
        if let Some(i) = board.items.iter_mut().find(|i| i.id == t.item) {
            i.status = ItemStatus::InProgress.into();
            if let Some(h) = i.holder.as_mut() {
                h.session = SessionId::new(new_id);
                h.agent = agent.into();
                h.claim = rules::claim::ClaimStatus::Live.into();
            }
        }
        board.counts.needs_you = board.counts.needs_you.saturating_sub(1);
        drop(s);
        self.event(FeedKind::Takeover, takeover);
        self.event(FeedKind::Session, new_id);
    }

    /// Pushes a feed event to every connection.
    pub fn event(&self, kind: FeedKind, entity: &str) {
        let (msg, conns) = {
            let mut s = self.state();
            s.seq += 1;
            let msg = SocketMessage::Event(SocketEvent {
                repository: RepositoryId::new(REPO),
                event: FeedEvent {
                    seq: s.seq,
                    kind: kind.into(),
                    entity: entity.into(),
                    at: s.now,
                },
            });
            (msg, s.connections.clone())
        };
        for w in conns {
            let _ = send(&w, &msg);
        }
    }

    /// Serves one connection until the reader ends: the hello, then one answer per request.
    pub fn serve(
        self: &Arc<Self>,
        reader: impl BufRead,
        writer: impl Write + Send + 'static,
    ) -> io::Result<()> {
        let writer: Writer = Arc::new(Mutex::new(Box::new(writer)));
        let mut lines = reader.lines();
        let Some(hello) = lines.next() else {
            return Ok(());
        };
        let hello: Hello = serde_json::from_str(&hello?).map_err(io::Error::other)?;
        let now = self.state().now;
        let answer = HelloAnswer::new(
            Version::this(),
            api::compat(
                hello.client_version,
                // The oldest app this fake core accepts.
                Version::new(0, 1, 0),
                Version::this(),
                api::version::MINIMUM_SERVER,
            ),
            now,
        );
        {
            let mut w = writer.lock().unwrap_or_else(|e| e.into_inner());
            serde_json::to_writer(&mut *w, &answer).map_err(io::Error::other)?;
            w.write_all(b"\n")?;
            w.flush()?;
        }
        self.state().connections.push(writer.clone());
        for line in lines {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let req: SocketRequest = serde_json::from_str(&line).map_err(io::Error::other)?;
            let (status, body) = self.answer(&req);
            let a = SocketAnswer {
                id: req.id,
                status,
                body,
            };
            let mut s = self.state();
            if s.hold {
                s.held.push((writer.clone(), a));
                continue;
            }
            drop(s);
            send(&writer, &SocketMessage::Answer(a))?;
        }
        self.state()
            .connections
            .retain(|w| !Arc::ptr_eq(w, &writer));
        Ok(())
    }

    /// Answers one request as [`FakeCore::serve`] does, without a socket: the status and the
    /// body. Screens tests use it to bring a model to a scene.
    pub fn answer(&self, req: &SocketRequest) -> (u16, serde_json::Value) {
        let mut s = self.state();
        s.requests.push(req.clone());
        let now = s.now;
        let path = req.path.split('?').next().unwrap_or_default().to_owned();
        let Some((route, values)) = match_route(req.method, &path) else {
            return refuse(
                rules::Code::NotFound,
                "No such route on this fake core.",
                None,
            );
        };
        let body = req.body.clone().unwrap_or(serde_json::Value::Null);
        match route {
            "local_tools" => ok(&ToolsAnswer {
                server_time: now,
                tools: s.tools.clone(),
            }),
            "local_repositories" => ok(&RepositoriesAnswer {
                server_time: now,
                repositories: s.repositories.clone(),
            }),
            "board" => match s.boards.get(&values[1]) {
                Some(b) => {
                    let mut b = b.clone();
                    b.server_time = now;
                    ok(&b)
                }
                None => refuse(rules::Code::NotFound, "No such repository.", None),
            },
            "local_plans" => plans::list(&s),
            "local_project_file_order" => plans::change(&mut s, &values[0], &values[1], body),
            "local_project_file_restore" => plans::restore(&mut s, &values[0], &values[1], body),
            "local_tool_preview" => {
                let Ok(r) = serde_json::from_value::<SetupPreviewRequest>(body) else {
                    return refuse(rules::Code::BadInput, "Not a preview request.", None);
                };
                let Some(agent) = Agent::parse(&values[0]) else {
                    return refuse(rules::Code::NotFound, "No such tool.", None);
                };
                ok(&One {
                    server_time: now,
                    view: preview(&s, agent, r.change.0, r.folder),
                })
            }
            "local_tool_apply" => {
                let Ok(r) = serde_json::from_value::<SetupApply>(body) else {
                    return refuse(rules::Code::BadInput, "Not an apply request.", None);
                };
                let Some(agent) = Agent::parse(&values[0]) else {
                    return refuse(rules::Code::NotFound, "No such tool.", None);
                };
                let current = preview(&s, agent, r.change.0, r.folder.clone());
                match s.fail_next_apply.take() {
                    Some(ApplyFailure::Changed) => {
                        *s.files.entry(agent.as_str().into()).or_default() += 1;
                        let new = preview(&s, agent, r.change.0, r.folder);
                        return refuse(
                            rules::Code::Stale,
                            rules::Code::Stale.label(),
                            Some(Current::Preview(new)),
                        );
                    }
                    Some(ApplyFailure::ReadOnly) => {
                        return refuse(
                            rules::Code::NotAllowed,
                            &format!("{} is read-only.", current.file),
                            None,
                        );
                    }
                    Some(ApplyFailure::NotJson) => {
                        return refuse(
                            rules::Code::BadInput,
                            &format!("{} is not valid JSON.", current.file),
                            None,
                        );
                    }
                    None => {}
                }
                if r.seen_sha256 != current.file_sha256 {
                    return refuse(
                        rules::Code::Stale,
                        rules::Code::Stale.label(),
                        Some(Current::Preview(current)),
                    );
                }
                *s.files.entry(agent.as_str().into()).or_default() += 1;
                let word = match r.change.0 {
                    SetupChange::Connect => ConnectionWord::WaitingFirstEvent,
                    SetupChange::Disconnect => ConnectionWord::NotConnected,
                };
                let Some(t) = s.tools.iter_mut().find(|t| t.tool.known() == Some(agent)) else {
                    return refuse(rules::Code::NotFound, "No such tool.", None);
                };
                t.connection = word.into();
                let view = t.clone();
                ok(&One {
                    server_time: now,
                    view,
                })
            }
            "local_tool_approve" => {
                let Some(agent) = Agent::parse(&values[0]) else {
                    return refuse(rules::Code::NotFound, "No such tool.", None);
                };
                let Some(t) = s.tools.iter_mut().find(|t| t.tool.known() == Some(agent)) else {
                    return refuse(rules::Code::NotFound, "No such tool.", None);
                };
                if t.connection.known() == Some(ConnectionWord::NeedsApproval) {
                    t.connection = ConnectionWord::WaitingFirstEvent.into();
                }
                let view = t.clone();
                ok(&One {
                    server_time: now,
                    view,
                })
            }
            "takeover_offer" => {
                let Ok(offer) = serde_json::from_value::<TakeoverOffer>(body) else {
                    return refuse(rules::Code::BadInput, "Not a takeover offer.", None);
                };
                let id = values[2].clone();
                if let Some(t) = s.takeovers.get(&id) {
                    return ok(&One {
                        server_time: now,
                        view: t.clone(),
                    });
                }
                if let Some(open) = s.takeovers.values().find(|t| {
                    t.item == offer.item && t.status.known() == Some(TakeoverStatus::Offered)
                }) {
                    return refuse(
                        rules::Code::TakeoverOpen,
                        rules::Code::TakeoverOpen.label(),
                        Some(Current::Takeover(open.clone())),
                    );
                }
                let Some(holder) = s
                    .boards
                    .get(&values[1])
                    .and_then(|b| b.items.iter().find(|i| i.id == offer.item))
                    .and_then(|i| i.holder.clone())
                else {
                    return refuse(rules::Code::WrongState, "Nobody holds this item.", None);
                };
                let t = TakeoverView {
                    id: TakeoverId::new(id.clone()),
                    item: offer.item,
                    from_session: holder.session,
                    to_session: None,
                    reason: offer.reason.0.into(),
                    status: TakeoverStatus::Offered.into(),
                    offered_until: Time(now.0 + rules::takeover::LOCAL_OFFER_LIFETIME.0),
                    from_seq: None,
                };
                s.takeovers.insert(id, t.clone());
                ok(&One {
                    server_time: now,
                    view: t,
                })
            }
            "takeover_read" => match s.takeovers.get(&values[2]) {
                Some(t) => ok(&One {
                    server_time: now,
                    view: t.clone(),
                }),
                None => refuse(rules::Code::NotFound, "No such takeover.", None),
            },
            "takeover_cancel" => match s.takeovers.get_mut(&values[2]) {
                Some(t) if t.status.known() == Some(TakeoverStatus::Offered) => {
                    t.status = TakeoverStatus::Cancelled.into();
                    ok(&One {
                        server_time: now,
                        view: t.clone(),
                    })
                }
                Some(t) => {
                    let t = t.clone();
                    refuse(
                        rules::Code::TakeoverGone,
                        rules::Code::TakeoverGone.label(),
                        Some(Current::Takeover(t)),
                    )
                }
                None => refuse(rules::Code::NotFound, "No such takeover.", None),
            },
            "local_ledger" => ok(&api::local::LocalLedger {
                server_time: now,
                weeks: s.weeks.clone(),
                loops: s.loops.clone(),
                ungraded: vec![],
            }),
            "local_settings" => ok(&s.settings),
            "local_loop_dismiss" | "local_session_pause_and_save" => {
                use rules::ledger::{LoopMove, LoopState, loop_step};
                let session = values.last().cloned().unwrap_or_default();
                let mv = if route == "local_loop_dismiss" {
                    LoopMove::Dismiss
                } else {
                    LoopMove::Pause
                };
                let Some(l) = s.loops.iter_mut().find(|l| l.session.as_str() == session) else {
                    return refuse(rules::Code::NotFound, "No loop watch.", None);
                };
                let from = l.state.known().unwrap_or(LoopState::Clear);
                match loop_step(from, mv) {
                    Ok(LoopState::Pausing) => {
                        l.state = LoopState::Paused.into();
                        let view = l.clone();
                        if let Some(b) = s.boards.get_mut(REPO)
                            && let Some(v) =
                                b.sessions.iter_mut().find(|v| v.id.as_str() == session)
                        {
                            v.word = SessionWord::Stopped.into();
                            v.pause_reason = Some(PauseReason::Person.into());
                            v.last_event_at = now;
                        }
                        ok(&One {
                            server_time: now,
                            view,
                        })
                    }
                    Ok(to) => {
                        l.state = to.into();
                        let view = l.clone();
                        ok(&One {
                            server_time: now,
                            view,
                        })
                    }
                    Err(r) => refuse(r.code, &r.message, None),
                }
            }
            _ => refuse(
                rules::Code::NotFound,
                "The fake core doesn't answer this route.",
                None,
            ),
        }
    }
}

fn preview(
    s: &State,
    agent: Agent,
    change: SetupChange,
    folder: Option<String>,
) -> SetupPreviewView {
    let file = match &folder {
        None => s
            .tools
            .iter()
            .find(|t| t.tool.known() == Some(agent))
            .map_or_else(String::new, |t| t.file.clone()),
        Some(f) => format!("{f}/.claude/settings.json"),
    };
    let version = s.files.get(agent.as_str()).copied().unwrap_or(0);
    let ours = match change {
        SetupChange::Connect => DiffSide::Added,
        SetupChange::Disconnect => DiffSide::Removed,
    };
    let line = |side: DiffSide, text: &str| DiffLine {
        side: side.into(),
        text: text.into(),
    };
    let command = format!("~/.rondun/bin/rondun hook {}", agent.as_str());
    let mut lines = vec![line(DiffSide::Same, "{")];
    if version > 0 && change == SetupChange::Connect {
        lines.push(line(DiffSide::Same, "  \"model\": \"opus\","));
    }
    lines.extend([
        line(ours, "  \"hooks\": {"),
        line(ours, "    \"Stop\": ["),
        line(ours, &format!("      {{\"hooks\": [{{\"type\": \"command\", \"command\": \"{command} stop\"}}]}}")),
        line(ours, "    ],"),
        line(ours, "    \"StopFailure\": ["),
        line(ours, &format!("      {{\"hooks\": [{{\"type\": \"command\", \"command\": \"{command} stop-failure\"}}]}}")),
        line(ours, "    ]"),
        line(ours, "  },"),
        line(DiffSide::Same, "  \"theme\": \"dark\""),
        line(DiffSide::Same, "}"),
    ]);
    SetupPreviewView {
        tool: agent.into(),
        change: change.into(),
        folder: folder.clone(),
        file,
        file_sha256: (folder.is_none())
            .then(|| format!("{:064x}", 0x5f0c_u64 + u64::from(version))),
        lines,
        backup: folder.is_none().then(|| {
            format!(
                "~/Library/Application Support/rondun/backups/{}-settings.json",
                agent.as_str()
            )
        }),
    }
}

fn send(w: &Writer, msg: &SocketMessage) -> io::Result<()> {
    let mut w = w.lock().unwrap_or_else(|e| e.into_inner());
    serde_json::to_writer(&mut *w, msg).map_err(io::Error::other)?;
    w.write_all(b"\n")?;
    w.flush()
}

fn ok<T: serde::Serialize>(v: &T) -> (u16, serde_json::Value) {
    (200, serde_json::to_value(v).expect("JSON"))
}

fn refuse(code: rules::Code, message: &str, current: Option<Current>) -> (u16, serde_json::Value) {
    let body = ErrorBody {
        error: api::ErrorDetail {
            code: code.into(),
            message: message.into(),
        },
        current,
        team_copy: None,
        retry_after_ms: None,
    };
    (
        body.http_status(),
        serde_json::to_value(&body).expect("JSON"),
    )
}

/// The route whose path matches, and the values of its placeholders.
fn match_route(method: Method, path: &str) -> Option<(&'static str, Vec<String>)> {
    let parts: Vec<&str> = path.split('/').collect();
    routes::ROUTES
        .iter()
        .filter(|r| r.method == method)
        .find_map(|r| {
            let pattern: Vec<&str> = r.path.split('/').collect();
            if pattern.len() != parts.len() {
                return None;
            }
            let mut values = Vec::new();
            for (p, v) in pattern.iter().zip(&parts) {
                if p.starts_with('{') {
                    values.push((*v).to_owned());
                } else if p != v {
                    return None;
                }
            }
            Some((r.name, values))
        })
}

/// The actions of a held item as a person in the app sees them, for tests that check buttons.
pub fn actions_of(item: &ItemView) -> Vec<(String, bool)> {
    item.actions
        .iter()
        .map(|a: &ActionView| (a.action.as_str().to_owned(), a.allowed))
        .collect()
}

/// A word the core may send that this version doesn't know.
pub fn unknown<T>(word: &str) -> OpenWord<T> {
    OpenWord::Unknown(word.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    fn lines(input: &[serde_json::Value]) -> Vec<serde_json::Value> {
        let text: String = input.iter().map(|v| format!("{v}\n")).collect();
        let out = SharedBuf::default();
        FakeCore::new()
            .serve(BufReader::new(Cursor::new(text)), out.clone())
            .unwrap();
        let bytes = out.0.lock().unwrap().clone();
        String::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn it_answers_the_hello_and_each_request_by_id() {
        let hello = serde_json::json!({"client_version": api::THIS_VERSION, "client": "app"});
        let req = |id: u64, path: &str| serde_json::json!({"id": id, "method": "GET", "path": path, "body": null});
        let out = lines(&[
            hello,
            req(1, "/v0/local/tools"),
            req(2, &format!("/v0/teams/local/repositories/{REPO}/board")),
            req(3, "/v0/nothing"),
        ]);
        assert_eq!(out[0]["compatible"], true);
        assert_eq!(out[1]["id"], 1);
        assert_eq!(out[1]["body"]["tools"].as_array().unwrap().len(), 4);
        assert_eq!(out[2]["body"]["counts"]["needs_you"], 2);
        assert_eq!(out[3]["status"], 404);
    }

    #[test]
    fn apply_checks_the_hash_the_person_saw() {
        let core = FakeCore::new();
        let p = preview(&core.state(), Agent::ClaudeCode, SetupChange::Connect, None);
        core.touch_file(Agent::ClaudeCode);
        let (status, body) = core.answer(&SocketRequest {
            id: 1,
            method: Method::Post,
            path: "/v0/local/tools/claude-code/apply".into(),
            body: Some(serde_json::json!({"change": "connect", "folder": null, "seen_sha256": p.file_sha256})),
        });
        assert_eq!(status, 409);
        assert_eq!(body["current"]["about"], "preview");
    }
}
