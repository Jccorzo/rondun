//! Links between sessions that a team sees: two machines of one person, a teammate, a server
//! from before links, and what never leaves the machine. Each machine has a real store and core
//! and asks as the desktop app does; the server is the test server.

use api::local::{LinkChoice, LinkChoices, LocalPlans, LocalSessionsSummary, SessionLinks};
use api::requests::{Board, MoveAnswer, MoveRequest};
use api::views::SessionLink;
use api::{MachineId, RepositoryId, SessionId, TeamId, Word};
use local_core::backoff::Backoff;
use local_core::local::ApiCall;
use local_core::local_routes::LocalRoutes;
use local_core::net::{NetConfig, Reply, Server, http_client};
use local_core::run::Core;
use local_core::stored::StoreLocal;
use local_core::sync::Stop;
use rules::actions::Surface;
use rules::moves::MoveHistory;
use rules::people::{CloudAccess, Role};
use rules::session::{Agent, HookEvent, PauseReason};
use rules::session_link::LinkState;
use rules::{Code, Millis};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use store::{SessionRow, Store};
use testkit::server::{FakeServer, TestPerson};

thread_local! {
    /// The machines' clock. A test and all that it starts run on a thread of its own, so each test
    /// has its own clock, also when several run in one process.
    static CLOCK: Cell<i64> = const { Cell::new(0) };
}

static SEQ: AtomicI64 = AtomicI64::new(0);

fn now() -> Millis {
    Millis(CLOCK.get())
}

/// A person's machine. `signed_in`: the sign-in its core finds.
struct Machine {
    root: PathBuf,
    folders: platform::Folders,
    local: Arc<StoreLocal>,
    routes: LocalRoutes,
    core: Arc<Core<StoreLocal>>,
    signed_in: Arc<Mutex<Option<Server>>>,
    online: AtomicBool,
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Machine {
    fn new(fake: &FakeServer, person: &TestPerson, name: &str) -> Machine {
        let root = std::env::temp_dir().join(format!("rondun-tl-{}", testkit::server::new_id()));
        let vars = platform::Vars {
            rondun_home: Some(root.clone()),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
        std::fs::create_dir_all(folders.data()).unwrap();
        let mut store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let machine = store.machine_id(now()).unwrap();
        let token = fake.add_machine(person, &MachineId::new(&machine), name);
        let local = Arc::new(StoreLocal::new(store, now));
        local.keep_files_in(folders.clone());
        let http = http_client(&NetConfig::default()).unwrap();
        let server = Server::new(http, &fake.url, Some(token));
        let signed_in = Arc::new(Mutex::new(Some(server)));
        let found = signed_in.clone();
        let find = Box::new(move || Ok(found.lock().unwrap().clone()));
        Machine {
            root,
            folders,
            routes: LocalRoutes {
                setup: Err("no settings files in this test".into()),
                facts: local.clone(),
                now,
            },
            core: Core::new(local.clone(), find, now),
            local,
            signed_in,
            online: AtomicBool::new(true),
        }
    }

    /// One event now of a conversation in `repository`.
    fn does(&self, repository: &str, agent: Agent, id: &str, event: HookEvent) -> SessionRow {
        self.does_with(repository, agent, id, event, |_| {})
    }

    fn does_with(
        &self,
        repository: &str,
        agent: Agent,
        id: &str,
        event: HookEvent,
        edit: impl FnOnce(&mut store::Event),
    ) -> SessionRow {
        let limit = event == HookEvent::TurnFailed;
        let mut e = store::Event {
            root_key: format!("github:{repository}"),
            repository_name: repository.into(),
            agent: Word(agent),
            external_id: id.into(),
            parent_id: None,
            event: Word(event),
            reason: limit.then_some(Word(PauseReason::RateLimit)),
            attended: None,
            at: now().0,
            // As a hook's clock: finer than the time, and never the same twice.
            seq: now().0 * 1_000_000 + SEQ.fetch_add(1, Ordering::SeqCst),
            paths: vec![],
            tool_digests: vec![],
            title: (event == HookEvent::Prompt).then(|| format!("Title of {id}")),
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            tool: None,
            transcript_path: None,
            prompt: None,
            folder: Some(self.root.join(repository).to_string_lossy().into_owned()),
            limit_resets_at: None,
        };
        edit(&mut e);
        let done = self.local.with(|s, now| s.apply_event(&e, now)).unwrap();
        done.session.expect("a session")
    }

    fn works(&self, repository: &str, agent: Agent, id: &str) -> SessionRow {
        self.does(repository, agent, id, HookEvent::Prompt)
    }

    fn stops(&self, repository: &str, agent: Agent, id: &str) -> SessionRow {
        self.does(repository, agent, id, HookEvent::TurnFailed)
    }

    /// The conversation is given the plan [`PLAN`], and edits files.
    fn works_on_the_plan(&self, repository: &str, agent: Agent, id: &str) -> SessionRow {
        self.does_with(repository, agent, id, HookEvent::Prompt, |e| {
            e.prompt = Some(format!("Build {PLAN}"));
            // Before the edit.
            (e.at, e.seq) = (e.at - 1000, e.seq - 1_000_000_000);
        });
        self.does_with(repository, agent, id, HookEvent::AfterTools, |e| {
            e.paths = vec!["src/login.rs".into()];
        })
    }

    /// What the core does by itself: it tidies the store, then sends and reads.
    async fn round(&self) {
        self.local.tidy(&self.root.join("spool"));
        if !self.online.load(Ordering::SeqCst) {
            return;
        }
        let stop = self.core.round(&mut Backoff::default()).await;
        assert!(matches!(stop, None | Some(Stop::SignedOut)), "{stop:?}");
    }

    /// The person shares the repository with the team; it goes to their workspace by itself. The
    /// session that was there ended before.
    async fn shares(&self, repository: &str, team: &TeamId) -> String {
        self.does(repository, Agent::ClaudeCode, "first", HookEvent::Start);
        self.does(repository, Agent::ClaudeCode, "first", HookEvent::End);
        self.round().await;
        let id = self.repository(repository);
        self.local.with(|s, now| {
            let is_there =
                s.repository(&id, now).unwrap().team_id.as_deref() == Some(team.as_str());
            if !is_there {
                s.start_join(&id, team.as_str(), &[], now).unwrap();
            }
        });
        self.round().await;
        id
    }

    fn repository(&self, name: &str) -> String {
        let key = format!("github:{name}");
        let row = self.local.with(|s, now| s.repository_by_key(&key, now));
        row.unwrap().unwrap().id
    }

    fn ask(
        &self,
        surface: Surface,
        name: &str,
        params: &[&str],
        body: Option<Value>,
    ) -> (u16, Value) {
        let r = api::routes::route(name).unwrap();
        let path = api::routes::fill(r.path, params);
        let call = ApiCall {
            method: r.method,
            path: &path,
            body: body.as_ref(),
            surface,
        };
        let a = self.routes.answer(&call).expect("a local route");
        (a.status, a.body)
    }

    fn summary(&self) -> SessionLinks {
        let (status, body) = self.ask(Surface::App, "local_sessions_summary", &[], None);
        assert_eq!(status, 200, "{body}");
        let summary: LocalSessionsSummary = serde_json::from_value(body).unwrap();
        summary.links.expect("this core knows links")
    }

    fn links(&self) -> Vec<SessionLink> {
        self.summary().links
    }

    fn choices(&self, session: &SessionRow) -> LinkChoices {
        let (status, body) = self.ask(Surface::App, "local_session_links", &[&session.id], None);
        assert_eq!(status, 200, "{body}");
        serde_json::from_value(body).unwrap()
    }

    fn says(&self, from: &str, to: &str, stopped_at: Millis, decision: &str) -> (u16, Value) {
        let body = json!({
            "from": from, "to": to, "stopped_at": stopped_at.0, "decision": decision,
        });
        self.ask(Surface::App, "local_link_decide", &[], Some(body))
    }

    /// The person links two sessions.
    fn links_pair(&self, from: &SessionRow, to: &SessionRow) {
        let (status, body) = self.says(&from.id, &to.id, from.worked_at, "linked");
        assert_eq!(status, 200, "{body}");
    }

    /// The person does what a choice of the picker offers.
    fn links_to(&self, from: &SessionRow, choice: &LinkChoice) {
        let to = choice.other.session.as_str();
        let (status, body) = self.says(&from.id, to, Millis(choice.stopped_at.0), "linked");
        assert_eq!(status, 200, "{body}");
    }

    fn takes_back(&self, link: &SessionLink) -> (u16, Value) {
        let (from, to) = (link.from.session.as_str(), link.to.session.as_str());
        self.says(from, to, Millis(link.stopped_at.0), "dismissed")
    }

    /// How many sessions ask for the person, by the machine's own stops and by the board.
    fn asks(&self, repository: &str) -> (usize, u32) {
        let id = self.repository(repository);
        let asks = self.local.try_with(|s, now| {
            let board = s.board(&id, Surface::App, now).unwrap();
            (s.open_stops(now).unwrap().len(), board.counts.needs_you)
        });
        asks.unwrap()
    }

    fn waiting(&self, repository: &str) -> usize {
        let id = self.repository(repository);
        let rows = self.local.with(|s, now| s.pending(&id, 1000, now));
        rows.unwrap().len()
    }
}

const PLAN: &str = "personal/plans/login.md";

struct World {
    fake: FakeServer,
    ana: TestPerson,
    bo: TestPerson,
    team: TeamId,
}

impl World {
    async fn new() -> World {
        let fake = FakeServer::start().await;
        CLOCK.set(fake.clock.now().0);
        let (ana, bo) = (fake.add_person("Ana"), fake.add_person("Bo"));
        let team = fake.add_team(&bo);
        fake.add_member(&team, &ana, Role::Member);
        World {
            fake,
            ana,
            bo,
            team,
        }
    }

    fn minutes(&self, n: i64) {
        self.fake.clock.advance(Millis(n * 60_000));
        CLOCK.set(self.fake.clock.now().0);
    }

    /// Ana moves the repository from her workspace to the team, in the web app.
    async fn moves(&self, machine: &Machine, repository: &str, workspace: &TeamId) {
        let server = machine.signed_in.lock().unwrap().clone().unwrap();
        let request = MoveRequest {
            to_team: self.team.clone(),
            repositories: vec![RepositoryId::new(repository)],
            history: Word(MoveHistory::FromNow),
            project_names: vec![],
        };
        let params = [workspace.as_str(), "move-1"];
        let reply: Reply<MoveAnswer> = server
            .for_surface(Surface::App)
            .route("move", &params, None, Some(&request))
            .await;
        assert!(matches!(reply, Reply::Done { .. }), "{reply:?}");
    }

    /// Ana's laptop and her desk, both with `shop` in the team. Claude Code stopped at its limit
    /// on the laptop, then Codex worked at the desk, and both have the newest board.
    async fn stopped_here_went_on_there(&self) -> (Machine, Machine, SessionRow, SessionRow) {
        let laptop = Machine::new(&self.fake, &self.ana, "laptop");
        let desk = Machine::new(&self.fake, &self.ana, "desk");
        laptop.shares("shop", &self.team).await;
        desk.shares("shop", &self.team).await;
        self.minutes(1);
        laptop.works("shop", Agent::ClaudeCode, "old");
        self.minutes(1);
        let old = laptop.stops("shop", Agent::ClaudeCode, "old");
        self.minutes(8);
        let new = desk.works("shop", Agent::Codex, "new");
        for machine in [&laptop, &desk, &laptop] {
            machine.round().await;
        }
        (laptop, desk, old, new)
    }

    fn linked(&self) -> Vec<(String, String)> {
        let linked = self.fake.linked().into_iter();
        linked
            .map(|(f, t)| (f.to_string(), t.to_string()))
            .collect()
    }
}

fn ends(l: &SessionLink) -> (&str, &str) {
    (l.from.session.as_str(), l.to.session.as_str())
}

/// The choices that are sessions of the person's other machines.
fn elsewhere(choices: Vec<LinkChoice>) -> Vec<LinkChoice> {
    let mut choices = choices;
    choices.retain(|c| c.other.machine.is_some());
    choices
}

fn may_remove(l: &SessionLink) -> bool {
    l.actions.iter().any(|a| a.allowed)
}

#[tokio::test]
async fn work_that_went_on_at_another_machine_is_linked_from_the_picker() {
    let w = World::new().await;
    let (laptop, desk, old, new) = w.stopped_here_went_on_there().await;
    assert_eq!(laptop.asks("shop"), (1, 1));
    // Nothing is asked about a session of another machine: the person chooses it.
    assert!(laptop.summary().suggestions.is_empty());
    let offered = laptop.choices(&old).went_on;
    assert_eq!(offered.len(), 1);
    let choice = &offered[0];
    assert_eq!(choice.other.session.as_str(), new.id);
    assert_eq!(choice.other.title.as_deref(), Some("Title of new"));
    assert_eq!(choice.other.machine.as_ref().unwrap().name, "desk");
    assert_eq!(
        (&choice.other.person, &choice.other.repository),
        (&None, &None)
    );
    assert_eq!(choice.worked_at, new.worked_at.into());
    assert_eq!((&choice.reason, &choice.folder), (&None, &None));
    assert!(choice.in_team);

    laptop.links_to(&old, choice);
    let links = laptop.links();
    assert_eq!(links.len(), 1);
    assert_eq!(ends(&links[0]), (old.id.as_str(), new.id.as_str()));
    assert!(links[0].current && may_remove(&links[0]));
    assert!(links[0].from.machine.is_none());
    assert_eq!(links[0].to.machine.as_ref().unwrap().name, "desk");
    assert_eq!(
        links[0].pause_reason.as_ref().unwrap().as_str(),
        "rate_limit"
    );
    assert!(
        laptop.choices(&old).went_on.is_empty(),
        "its work is somewhere"
    );

    laptop.round().await;
    assert_eq!(w.linked(), [(old.id.clone(), new.id.clone())]);
    assert_eq!(w.fake.surfaces("session_link"), [Some("app".to_owned())]);
    // The server's number has the link in it already, and takes it away once.
    assert_eq!(laptop.asks("shop"), (0, 0));
    assert_eq!(laptop.links(), links, "the same once the board lists it");
    // The desk shows where its work came from.
    desk.round().await;
    let there = desk.links();
    assert_eq!(there.len(), 1);
    assert_eq!(there[0].from.machine.as_ref().unwrap().name, "laptop");
    assert!(there[0].to.machine.is_none());
    assert!(there[0].current && may_remove(&there[0]));
    // From its side, the same session is one its work may have come from.
    assert!(elsewhere(desk.choices(&new).came_from).is_empty());

    // The person goes back to the laptop. It knows before the server does.
    w.minutes(5);
    laptop.works("shop", Agent::ClaudeCode, "old");
    assert!(!laptop.links()[0].current);
    w.minutes(1);
    laptop.stops("shop", Agent::ClaudeCode, "old");
    assert_eq!(laptop.asks("shop").0, 1);
    laptop.round().await;
    assert_eq!(laptop.asks("shop"), (1, 1));
    desk.round().await;
    assert!(!desk.links()[0].current);
}

#[tokio::test]
async fn work_that_came_from_another_machine_is_linked_and_taken_back_on_either() {
    let w = World::new().await;
    let (laptop, desk, old, new) = w.stopped_here_went_on_there().await;
    let offered = elsewhere(desk.choices(&new).came_from);
    assert_eq!(offered.len(), 1);
    let choice = &offered[0];
    assert_eq!(choice.other.session.as_str(), old.id);
    assert_eq!(choice.stopped_at, old.worked_at.into());
    let said = desk.says(&old.id, &new.id, Millis(choice.stopped_at.0), "linked");
    assert_eq!(said.0, 200, "{}", said.1);
    desk.round().await;
    laptop.round().await;
    assert_eq!(laptop.asks("shop"), (0, 0));
    // The laptop takes back what was said at the desk.
    w.minutes(1);
    let link = laptop.links().remove(0);
    assert_eq!(laptop.takes_back(&link).0, 200);
    assert!(laptop.links().is_empty());
    assert_eq!(laptop.asks("shop").0, 1);
    laptop.round().await;
    assert_eq!(w.linked(), []);
    assert_eq!(laptop.asks("shop"), (1, 1));
    desk.round().await;
    assert!(desk.links().is_empty());
    // Linked again, and taken back where it was made.
    w.minutes(1);
    let again = &elsewhere(desk.choices(&new).came_from)[0];
    desk.says(&old.id, &new.id, Millis(again.stopped_at.0), "linked");
    desk.round().await;
    laptop.round().await;
    assert_eq!(laptop.links().len(), 1);
    w.minutes(1);
    desk.takes_back(&desk.links()[0]);
    desk.round().await;
    laptop.round().await;
    assert!(laptop.links().is_empty() && desk.links().is_empty());
}

#[tokio::test]
async fn a_link_of_two_sessions_here_is_the_teams_too_and_taken_back_at_another_machine() {
    let w = World::new().await;
    let (laptop, desk, old, _) = w.stopped_here_went_on_there().await;
    let bos = Machine::new(&w.fake, &w.bo, "tower");
    bos.shares("shop", &w.team).await;
    let here = laptop.works("shop", Agent::Codex, "here");
    laptop.links_pair(&old, &here);
    laptop.round().await;
    // It is on the board now, and shows once.
    laptop.round().await;
    let links = laptop.links();
    assert_eq!(links.len(), 1);
    assert_eq!(
        (&links[0].from.machine, &links[0].to.machine),
        (&None, &None)
    );
    assert_eq!(laptop.asks("shop"), (0, 0));

    // A teammate sees whose it is and where, and can't take it back.
    bos.round().await;
    let theirs = bos.links();
    assert_eq!(theirs.len(), 1);
    assert_eq!(ends(&theirs[0]), ends(&links[0]));
    for end in [&theirs[0].from, &theirs[0].to] {
        assert_eq!(end.person.as_ref().unwrap().name, "Ana");
        assert_eq!(end.machine.as_ref().unwrap().name, "laptop");
    }
    assert!(theirs[0].current && !may_remove(&theirs[0]));
    assert_eq!(bos.asks("shop"), (0, 0));
    let refused = bos.takes_back(&theirs[0]);
    assert_eq!(refused.0, 403, "{}", refused.1);
    assert_eq!(bos.waiting("shop"), 0);

    // The desk knows it is hers, though neither session is there.
    desk.round().await;
    let there = desk.links();
    assert!(may_remove(&there[0]));
    assert!(there[0].from.person.is_none() && there[0].from.machine.is_some());
    // An agent may not.
    let (_, body) = desk.ask(Surface::Agent, "local_sessions_summary", &[], None);
    assert_eq!(body["links"]["links"][0]["actions"][0]["allowed"], false);
    w.minutes(1);
    assert_eq!(desk.takes_back(&there[0]).0, 200);
    desk.round().await;
    laptop.round().await;
    assert!(laptop.links().is_empty());
    assert_eq!(laptop.asks("shop"), (1, 1));
    // Said and settled: nothing is sent again.
    let sent = w.fake.count("session_link");
    laptop.round().await;
    desk.round().await;
    assert_eq!(w.fake.count("session_link"), sent);
}

#[tokio::test]
async fn an_older_server_gets_no_link_until_it_is_new() {
    let w = World::new().await;
    w.fake.set_links(false);
    let (laptop, _desk, old, _) = w.stopped_here_went_on_there().await;
    assert!(
        laptop.choices(&old).went_on.is_empty(),
        "its board has no work times"
    );
    let here = laptop.works("shop", Agent::Codex, "here");
    laptop.links_pair(&old, &here);
    laptop.round().await;
    assert_eq!(w.fake.count("session_link"), 0);
    assert_eq!(laptop.waiting("shop"), 0, "nothing blocks the outbox");
    // The link holds on this machine. The number is the server's, as before.
    assert_eq!(laptop.links().len(), 1);
    assert_eq!(laptop.asks("shop"), (0, 1));

    w.fake.set_links(true);
    w.minutes(1);
    laptop.works("shop", Agent::Codex, "here");
    laptop.round().await;
    laptop.round().await;
    assert_eq!(w.linked(), [(old.id.clone(), here.id.clone())]);
    assert_eq!(laptop.asks("shop"), (0, 0));
}

/// A server from before links refuses a week that names their number, and with it every other number
/// in it. It gets the week without; the number follows once the server knows links.
#[tokio::test]
async fn an_older_server_still_gets_the_weeks_counts_after_a_link() {
    let w = World::new().await;
    w.fake.set_links(false);
    let (laptop, _desk, old, _) = w.stopped_here_went_on_there().await;
    laptop.round().await;
    let repository = laptop.repository("shop");
    let ids = laptop.local.try_with(|s, now| {
        let row = s.repository(&repository, now).unwrap();
        let machine = MachineId::new(s.machine_id(now).unwrap());
        (machine, RepositoryId::new(row.team_repository_id.unwrap()))
    });
    let (machine, repository) = ids.unwrap();
    let week = rules::ledger::week_of(now());
    let sent = || {
        let counts = w.fake.week_counts(&machine, &repository, &week);
        counts.map(|c| (c.stops_by_kind.limit, c.links))
    };
    assert_eq!(sent(), Some((1, 0)));

    let here = laptop.works("shop", Agent::Codex, "here");
    laptop.links_pair(&old, &here);
    w.minutes(1);
    laptop.stops("shop", Agent::Codex, "here");
    laptop.round().await;
    assert_eq!(sent(), Some((2, 0)), "the numbers after the link");

    w.fake.set_links(true);
    w.minutes(1);
    laptop.works("shop", Agent::Codex, "here");
    laptop.round().await;
    w.minutes(1);
    laptop.round().await;
    assert_eq!(sent(), Some((2, 1)));
}

/// The board here is one an older core saved, though the server knows links, and nothing changes
/// in the repository.
#[tokio::test]
async fn a_core_reads_a_board_without_links_again_when_it_starts() {
    let w = World::new().await;
    w.fake.set_links(false);
    let (laptop, _desk, old, _) = w.stopped_here_went_on_there().await;
    let here = laptop.works("shop", Agent::Codex, "here");
    laptop.links_pair(&old, &here);
    laptop.round().await;
    w.fake.set_links(true);
    laptop.round().await;
    laptop.round().await;
    assert!(w.linked().is_empty());

    laptop
        .local
        .with(|s, now| s.read_boards_again_for_links(now))
        .unwrap();
    laptop.round().await;
    laptop.round().await;
    assert_eq!(w.linked(), [(old.id, here.id)]);
}

#[tokio::test]
async fn a_decision_made_offline_arrives_late_and_the_last_word_stands() {
    let w = World::new().await;
    let (laptop, desk, old, new) = w.stopped_here_went_on_there().await;
    laptop.online.store(false, Ordering::SeqCst);
    laptop.links_to(&old, &elsewhere(laptop.choices(&old).went_on)[0]);
    // A minute later, at the desk, another one is what went on.
    w.minutes(1);
    let other = desk.works("shop", Agent::Codex, "other");
    desk.links_pair(&old, &other);
    desk.round().await;
    // Offline, the laptop shows what was said there.
    laptop.round().await;
    assert_eq!(ends(&laptop.links()[0]).1, new.id);
    laptop.online.store(true, Ordering::SeqCst);
    laptop.round().await;
    laptop.round().await;
    assert_eq!(w.linked(), [(old.id.clone(), other.id.clone())]);
    let links = laptop.links();
    assert_eq!(links.len(), 1);
    assert_eq!(ends(&links[0]), (old.id.as_str(), other.id.as_str()));
    assert_eq!(laptop.waiting("shop"), 0);
}

#[tokio::test]
async fn a_refused_link_blocks_nothing_and_the_next_board_shows_the_truth() {
    let w = World::new().await;
    let (laptop, _desk, old, _) = w.stopped_here_went_on_there().await;
    laptop.links_to(&old, &elsewhere(laptop.choices(&old).went_on)[0]);
    let no = rules::Refusal::new(Code::NotAllowed);
    w.fake.refuse_once("session_link", no);
    laptop.round().await;
    assert_eq!(laptop.waiting("shop"), 0);
    assert!(laptop.links().is_empty());
    assert_eq!(laptop.asks("shop"), (1, 1));
}

/// The last change in the repository is one of a session that only its own person sees.
#[tokio::test]
async fn a_refused_link_goes_also_when_the_last_change_is_hidden_from_the_reader() {
    let w = World::new().await;
    let (laptop, _desk, old, _) = w.stopped_here_went_on_there().await;
    let bos = Machine::new(&w.fake, &w.bo, "tower");
    bos.shares("shop", &w.team).await;
    let works = async || {
        let private = bos.works("shop", Agent::Codex, "private");
        w.fake.make_private(&SessionId::new(&private.id));
        bos.round().await;
    };
    works().await;
    laptop.round().await;
    laptop.links_to(&old, &elsewhere(laptop.choices(&old).went_on)[0]);
    let no = rules::Refusal::new(Code::NotAllowed);
    w.fake.refuse_once("session_link", no);
    laptop.round().await;
    assert!(laptop.links().is_empty());
    // A hidden change has the board read once, not at every round after it.
    works().await;
    let before = w.fake.count("board");
    for _ in 0..3 {
        laptop.round().await;
    }
    assert_eq!(w.fake.count("board"), before + 1);
}

#[tokio::test]
async fn work_that_went_on_elsewhere_is_not_asked_about_and_leaves_the_plan() {
    let w = World::new().await;
    let laptop = Machine::new(&w.fake, &w.ana, "laptop");
    let desk = Machine::new(&w.fake, &w.ana, "desk");
    let shop = laptop.shares("shop", &w.team).await;
    desk.shares("shop", &w.team).await;
    let first = laptop.works("shop", Agent::Codex, "helper");
    laptop.local.with(|s, now| {
        let folders = &laptop.folders;
        let project = local_core::files::project_of_repository(s, folders, &shop, now).unwrap();
        let (text, by) = ("# Login\n\n- [ ] Build it\n", Some(first.id.as_str()));
        let tool = rules::project_file::VersionSource::Tool;
        local_core::files::write_text(s, folders, &project.id, PLAN, text, None, tool, by, now)
            .unwrap();
    });
    let on_the_plan = || {
        let (status, body) = laptop.ask(Surface::App, "local_plans", &[], None);
        assert_eq!(status, 200, "{body}");
        let plans: LocalPlans = serde_json::from_value(body).unwrap();
        plans.plans[0].session.clone().unwrap().to_string()
    };
    w.minutes(1);
    laptop.works_on_the_plan("shop", Agent::ClaudeCode, "old");
    w.minutes(1);
    let old = laptop.stops("shop", Agent::ClaudeCode, "old");
    assert_eq!(on_the_plan(), old.id);
    w.minutes(1);
    desk.works("shop", Agent::Codex, "new");
    desk.round().await;
    laptop.round().await;
    laptop.links_to(&old, &elsewhere(laptop.choices(&old).went_on)[0]);
    assert_eq!(on_the_plan(), first.id);
    // Another one takes the plan up here. The work of `old` is at the desk already.
    w.minutes(1);
    laptop.works_on_the_plan("shop", Agent::OpenCode, "other");
    assert!(laptop.summary().suggestions.is_empty());
    let link = laptop.links().remove(0);
    let (_, body) = laptop.takes_back(&link);
    let said: SessionLinks = serde_json::from_value(body).unwrap();
    assert_eq!(said.suggestions.len(), 1);
    assert_eq!(said.suggestions[0].from.as_str(), old.id);
}

#[tokio::test]
async fn a_link_between_two_repositories_of_a_team_names_the_other_one() {
    let w = World::new().await;
    let (laptop, desk, old, _) = w.stopped_here_went_on_there().await;
    let shop = laptop.repository("shop");
    desk.shares("api", &w.team).await;
    // The laptop has no work in `api` that the team knows, and still sees the repository.
    let api = laptop.shares("api", &w.team).await;
    let there = desk.works("api", Agent::Codex, "there");
    desk.round().await;
    laptop.round().await;
    let offered = elsewhere(laptop.choices(&old).went_on);
    // This repository's session first.
    let names: Vec<_> = offered
        .iter()
        .map(|c| c.other.repository.as_ref().map(|r| r.name.as_str()))
        .collect();
    assert_eq!(names, [None, Some("api")]);
    assert_eq!(
        offered[1].other.repository.as_ref().unwrap().id.as_str(),
        api
    );
    laptop.links_to(&old, &offered[1]);
    laptop.round().await;
    laptop.round().await;
    let links = laptop.links();
    assert_eq!(links.len(), 1, "both boards list it");
    assert_eq!(ends(&links[0]), (old.id.as_str(), there.id.as_str()));
    let ids = [&links[0].from, &links[0].to].map(|e| e.repository.clone().unwrap().id.to_string());
    assert_eq!(ids, [shop, api]);
    desk.round().await;
    assert_eq!(desk.links().len(), 1);
}

#[tokio::test]
async fn a_link_is_taken_back_where_the_repository_of_its_source_is_not() {
    let w = World::new().await;
    let (laptop, desk, old, _) = w.stopped_here_went_on_there().await;
    laptop.shares("api", &w.team).await;
    let here = laptop.works("api", Agent::Codex, "here");
    laptop.links_pair(&old, &here);
    laptop.round().await;
    // Ana's third machine has only `api`.
    let tablet = Machine::new(&w.fake, &w.ana, "tablet");
    tablet.shares("api", &w.team).await;
    tablet.round().await;
    let link = tablet.links().remove(0);
    let shop = link.from.repository.as_ref().unwrap();
    assert_eq!(shop.name, "shop");
    w.minutes(1);
    assert_eq!(tablet.takes_back(&link).0, 200);
    tablet.round().await;
    assert_eq!(w.linked(), []);
    laptop.round().await;
    desk.round().await;
    assert!(laptop.links().is_empty() && desk.links().is_empty());
    // She is no longer in the team of the other repository: the server refuses, and `api` stays.
    let other = w.fake.add_team(&w.bo);
    w.fake.add_member(&other, &w.ana, Role::Member);
    laptop.shares("infra", &other).await;
    w.minutes(1);
    laptop.works("infra", Agent::ClaudeCode, "moved");
    let moved = laptop.stops("infra", Agent::ClaudeCode, "moved");
    w.minutes(1);
    let here = laptop.works("api", Agent::Codex, "here");
    laptop.links_pair(&moved, &here);
    laptop.round().await;
    tablet.round().await;
    let link = tablet.links().remove(0);
    // What the other team refuses isn't sent again: the link is back.
    let no = rules::Refusal::new(Code::CloudEnded);
    w.fake.refuse_once("session_link", no);
    assert_eq!(tablet.takes_back(&link).0, 200);
    assert!(tablet.links().is_empty());
    tablet.round().await;
    assert_eq!((tablet.waiting("api"), tablet.links().len()), (0, 1));
    w.fake.remove_member(&other, &w.ana);
    assert_eq!(tablet.takes_back(&link).0, 200);
    tablet.round().await;
    assert_eq!(tablet.waiting("api"), 0);
    let id = tablet.repository("api");
    let kept = tablet.local.with(|s, now| s.repository(&id, now)).unwrap();
    assert_eq!(kept.home, rules::repository::Home::Team);
}

#[tokio::test]
async fn a_link_taken_back_while_the_cloud_ended_goes_later_also_without_its_source() {
    let w = World::new().await;
    let (laptop, _desk, old, _) = w.stopped_here_went_on_there().await;
    laptop.shares("api", &w.team).await;
    let here = laptop.works("api", Agent::Codex, "here");
    laptop.links_pair(&old, &here);
    laptop.round().await;
    let tablet = Machine::new(&w.fake, &w.ana, "tablet");
    tablet.shares("api", &w.team).await;
    tablet.round().await;
    w.fake.set_cloud(&w.bo, CloudAccess::Ended);
    w.minutes(1);
    assert_eq!(tablet.takes_back(&tablet.links()[0]).0, 200);
    tablet.round().await;
    assert_eq!(tablet.waiting("api"), 1);
    assert!(tablet.links().is_empty());
    w.fake.set_cloud(&w.bo, CloudAccess::Paid);
    w.minutes(1);
    tablet.round().await;
    assert_eq!(tablet.waiting("api"), 0);
    assert_eq!(w.linked(), []);
}

/// `shop` and `api` are in Ana's workspace, and her tablet has only `api`. `shop` moves to Bo's
/// team, which the tablet doesn't hear, and the server answers the tablet for that team.
#[tokio::test]
async fn what_the_new_team_of_a_moved_source_answers_says_nothing_of_the_own_one() {
    for has_left in [true, false] {
        let w = World::new().await;
        let own = w.fake.add_workspace(&w.ana);
        let laptop = Machine::new(&w.fake, &w.ana, "laptop");
        let shop = laptop.shares("shop", &own).await;
        laptop.shares("api", &own).await;
        w.minutes(1);
        laptop.works("shop", Agent::ClaudeCode, "old");
        let old = laptop.stops("shop", Agent::ClaudeCode, "old");
        w.minutes(1);
        let here = laptop.works("api", Agent::Codex, "here");
        laptop.links_pair(&old, &here);
        laptop.round().await;
        let tablet = Machine::new(&w.fake, &w.ana, "tablet");
        tablet.shares("api", &own).await;
        tablet.round().await;
        let link = tablet.links().remove(0);

        w.moves(&laptop, &shop, &own).await;
        if has_left {
            w.fake.remove_member(&w.team, &w.ana);
        } else {
            w.fake.set_cloud(&w.bo, CloudAccess::Ended);
        }
        w.minutes(1);
        assert_eq!(tablet.takes_back(&link).0, 200);
        tablet.works("api", Agent::Codex, "after");
        tablet.round().await;
        assert_eq!(tablet.waiting("api"), 0, "has left: {has_left}");
        let id = tablet.repository("api");
        let kept = tablet.local.with(|s, now| s.repository(&id, now)).unwrap();
        assert_eq!(kept.home, rules::repository::Home::Team);
        assert_eq!(kept.team_id.as_deref(), Some(own.as_str()));
    }
}

#[tokio::test]
async fn a_link_reads_the_same_on_the_boards_of_both_repositories() {
    let w = World::new().await;
    let (laptop, desk, old, _) = w.stopped_here_went_on_there().await;
    laptop.shares("api", &w.team).await;
    desk.shares("api", &w.team).await;
    w.minutes(1);
    let here = laptop.works("api", Agent::Codex, "here");
    laptop.links_pair(&old, &here);
    laptop.round().await;
    desk.round().await;
    assert!(desk.links()[0].current);
    // Only `shop` sees an event, and the desk shows the link of either board.
    w.minutes(5);
    laptop.works("shop", Agent::ClaudeCode, "old");
    laptop.round().await;
    desk.round().await;
    let there = desk.links_there(&w.team, &["api"]).await;
    assert!(!there[0].3);
    assert_eq!(listed(&desk.links()), there);
}

#[tokio::test]
async fn a_private_or_left_behind_session_is_never_named_to_the_server() {
    let w = World::new().await;
    let laptop = Machine::new(&w.fake, &w.ana, "laptop");
    // `closed` ended before the repository was shared, and the join left it behind.
    laptop.works("shop", Agent::Codex, "closed");
    let closed = laptop.does("shop", Agent::Codex, "closed", HookEvent::End);
    let secret = laptop.works("secret", Agent::ClaudeCode, "secret");
    laptop.stops("secret", Agent::ClaudeCode, "secret");
    laptop.shares("shop", &w.team).await;
    w.minutes(1);
    laptop.works("shop", Agent::ClaudeCode, "old");
    let old = laptop.stops("shop", Agent::ClaudeCode, "old");
    w.minutes(1);
    let private = laptop.works("secret", Agent::Codex, "private");
    laptop.round().await;
    for (from, to) in [(&closed, &old), (&secret, &old), (&old, &private)] {
        laptop.links_pair(from, to);
    }
    let choices = laptop.choices(&old);
    assert!(choices.went_on.iter().all(|c| !c.in_team));
    laptop.round().await;
    laptop.round().await;
    assert_eq!(w.fake.count("session_link"), 0);
    assert_eq!(laptop.links().len(), 3);
    for id in [&closed.id, &secret.id, &private.id] {
        assert!(!w.fake.any_body_holds(id.as_bytes()), "{id}");
    }
}

#[tokio::test]
async fn signing_out_and_leaving_the_team_forget_what_was_the_teams() {
    let w = World::new().await;
    let (laptop, _desk, old, _) = w.stopped_here_went_on_there().await;
    let here = laptop.works("shop", Agent::OpenCode, "here");
    laptop.links_to(&old, &elsewhere(laptop.choices(&old).went_on)[0]);
    laptop.round().await;
    w.minutes(1);
    let idle = laptop.works("shop", Agent::ClaudeCode, "first");
    let desks = || elsewhere(laptop.choices(&idle).came_from).len();
    assert_eq!(desks(), 1);
    // Signed out, no session of the board is known to be this person's.
    let server = laptop.signed_in.lock().unwrap().take();
    w.minutes(60);
    laptop.round().await;
    assert_eq!(desks(), 0);
    // A link with an end here is still theirs: no one else could have made it.
    assert!(may_remove(&laptop.links()[0]));
    *laptop.signed_in.lock().unwrap() = server;
    w.minutes(60);
    // For a repository it hasn't seen the core asks who is signed in.
    laptop.works("notes", Agent::ClaudeCode, "note");
    laptop.round().await;
    assert_eq!(desks(), 1);
    // The repository leaves the team: its links with other machines go, those here stay.
    laptop.links_pair(&here, &idle);
    let id = laptop.repository("shop");
    laptop.local.with(|s, now| s.leave(&id, now)).unwrap();
    let links = laptop.links();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].from.session, SessionId::new(&here.id));
    assert!(elsewhere(laptop.choices(&old).went_on).is_empty());
    assert_eq!(laptop.waiting("shop"), 0);
}

/// The person is removed from the team of one repository while a link waits, which another
/// repository's team is to be told of. It isn't sent, and nothing stops the rest. The person's word
/// stays here. It goes once they have the session's repository in a team again.
#[tokio::test]
async fn a_link_that_waits_when_its_person_is_removed_goes_when_they_are_back() {
    let w = World::new().await;
    let laptop = Machine::new(&w.fake, &w.ana, "laptop");
    let other_team = w.fake.add_team(&w.ana);
    laptop.shares("shop", &w.team).await;
    laptop.shares("site", &other_team).await;
    w.minutes(1);
    laptop.works("site", Agent::ClaudeCode, "old");
    let old = laptop.stops("site", Agent::ClaudeCode, "old");
    w.minutes(8);
    let new = laptop.works("shop", Agent::Codex, "new");
    laptop.round().await;
    laptop.links_pair(&old, &new);
    laptop.local.tidy(&laptop.root.join("spool"));
    assert_eq!(laptop.waiting("site"), 1);
    w.fake.remove_member(&w.team, &w.ana);
    // The core hears of it before it sends the link.
    let shop = laptop.repository("shop");
    laptop.local.with(|s, now| s.leave(&shop, now)).unwrap();
    assert_eq!(laptop.waiting("site"), 0);
    let links = laptop.links();
    assert_eq!(ends(&links[0]), (old.id.as_str(), new.id.as_str()));
    assert!(links[0].current && may_remove(&links[0]));
    // What else `site` has still goes.
    w.minutes(1);
    let note = laptop.works("site", Agent::OpenCode, "note");
    laptop.round().await;
    assert!(w.fake.any_body_holds(note.id.as_bytes()));

    w.fake.add_member(&w.team, &w.ana, Role::Member);
    laptop.shares("shop", &w.team).await;
    w.minutes(1);
    laptop.works("shop", Agent::Codex, "new");
    for _ in 0..2 {
        laptop.round().await;
    }
    assert_eq!(w.linked(), [(old.id.clone(), new.id.clone())]);
    assert_eq!(laptop.waiting("site"), 0);
}

/// The same person, whose links wait in the outbox of the repository they were removed from.
#[tokio::test]
async fn a_removed_persons_links_wait_for_nobody() {
    let w = World::new().await;
    let laptop = Machine::new(&w.fake, &w.ana, "laptop");
    laptop.shares("shop", &w.team).await;
    w.minutes(1);
    laptop.works("shop", Agent::ClaudeCode, "old");
    let old = laptop.stops("shop", Agent::ClaudeCode, "old");
    w.minutes(8);
    let new = laptop.works("shop", Agent::Codex, "new");
    laptop.round().await;
    w.fake.remove_member(&w.team, &w.ana);
    laptop.links_pair(&old, &new);
    laptop.round().await;
    let shop = laptop.repository("shop");
    let row = laptop
        .local
        .with(|s, now| s.repository(&shop, now))
        .unwrap();
    assert_ne!(row.team_id.as_deref(), Some(w.team.as_str()));
    assert_eq!(w.linked(), []);
    let links = laptop.links();
    assert_eq!(links.len(), 1);
    assert!(links[0].current && may_remove(&links[0]));
    assert_eq!(laptop.takes_back(&links[0]).0, 200);
    assert!(laptop.links().is_empty());
}

/// A link, as a list shows it: its ends, its stop, and whether it is current.
type Listed = (String, String, i64, bool);

fn listed(links: &[SessionLink]) -> Vec<Listed> {
    let one = |l: &SessionLink| {
        let (from, to) = ends(l);
        (from.into(), to.into(), l.stopped_at.0, l.current)
    };
    let mut out: Vec<Listed> = links.iter().map(one).collect();
    out.sort();
    out
}

impl Machine {
    /// The links the server lists to this machine's person on the boards of these repositories.
    async fn links_there(&self, team: &TeamId, repositories: &[&str]) -> Vec<Listed> {
        let server = self.signed_in.lock().unwrap().clone().unwrap();
        let mut out = Vec::new();
        for name in repositories {
            let id = self.repository(name);
            let row = self.local.with(|s, now| s.repository(&id, now)).unwrap();
            let id = row.team_repository_id.unwrap_or(row.id);
            let params = [team.as_str(), &id];
            let board: Reply<Board> = server.route::<(), _>("board", &params, None, None).await;
            let Reply::Done { answer, .. } = board else {
                panic!("no board of {name}");
            };
            let links = answer.links.unwrap().into_iter();
            let linked = links.filter(|l| l.state.known() == Some(LinkState::Linked));
            out.extend(listed(&linked.map(|l| l.link).collect::<Vec<_>>()));
        }
        out.sort();
        out.dedup();
        out
    }
}

/// Numbers in a fixed order for each seed (xorshift).
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn one<'a, T>(&mut self, of: &'a [T]) -> Option<&'a T> {
        (!of.is_empty()).then(|| &of[self.below(of.len())])
    }
}

/// A conversation of the test, and its session here when it is open.
struct Conversation {
    machine: usize,
    repository: &'static str,
    agent: Agent,
    id: &'static str,
    session: Option<SessionRow>,
}

/// Ana links, takes back, links again, closes, opens and works, on two machines that are
/// offline now and then. Whatever the order, once both have sent and read everything they list
/// what the server lists.
#[tokio::test]
async fn after_any_order_of_events_every_machine_lists_what_the_server_does() {
    // The last one found a take-back that a board of a moment before undid.
    for seed in (1..=20).chain([629]) {
        any_order(seed).await;
    }
}

async fn any_order(seed: u64) {
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let w = World::new().await;
    let machines = [
        Machine::new(&w.fake, &w.ana, "laptop"),
        Machine::new(&w.fake, &w.ana, "desk"),
    ];
    let repositories = ["shop", "api"];
    for m in &machines {
        for r in repositories {
            m.shares(r, &w.team).await;
        }
    }
    let conversation = |machine, repository, agent, id| Conversation {
        machine,
        repository,
        agent,
        id,
        session: None,
    };
    let mut conversations = [
        conversation(0, "shop", Agent::ClaudeCode, "a"),
        conversation(0, "shop", Agent::Codex, "b"),
        conversation(0, "api", Agent::Cursor, "c"),
        conversation(1, "shop", Agent::Codex, "x"),
        conversation(1, "api", Agent::ClaudeCode, "y"),
    ];
    let mut done = Vec::new();
    // Each session as `a1`: its conversation and its generation.
    let mut names = HashMap::new();
    for _ in 0..80 {
        w.minutes(1 + dice.below(3) as i64);
        let n = dice.below(conversations.len());
        let c = &mut conversations[n];
        let m = &machines[c.machine];
        let mut does = |event| {
            let s = m.does(c.repository, c.agent, c.id, event);
            names.insert(s.id.clone(), format!("{}{}", c.id, s.generation));
            s
        };
        let here = dice.below(2);
        match dice.below(14) {
            0 | 1 => {
                c.session = Some(does(HookEvent::Prompt));
                done.push(format!("{} works", c.id));
            }
            2 if c.session.is_some() => {
                c.session = Some(does(HookEvent::TurnFailed));
                done.push(format!("{} stops", c.id));
            }
            3 | 4 if c.session.is_some() => {
                does(HookEvent::End);
                c.session = None;
                done.push(format!("{} closes", c.id));
            }
            3 | 4 => {
                c.session = Some(does(HookEvent::Start));
                done.push(format!("{} opens", c.id));
            }
            5 | 6 => {
                let Some(s) = &c.session else { continue };
                let choices = m.choices(s);
                let is_source = dice.below(2) == 0;
                let mut list = if is_source {
                    choices.went_on
                } else {
                    choices.came_from
                };
                // The team never hears of the one from before the join.
                list.retain(|c| names.contains_key(c.other.session.as_str()));
                let Some(choice) = dice.one(&list) else {
                    continue;
                };
                let (this, other) = (choices.session.as_str(), choice.other.session.as_str());
                let (from, to) = if is_source {
                    (this, other)
                } else {
                    (other, this)
                };
                let body = json!({
                    "from": from, "to": to, "stopped_at": choice.stopped_at,
                    "back_at": choice.back_at, "decision": "linked",
                });
                let (status, body) =
                    m.ask(Surface::App, "local_link_decide", &[], Some(body.clone()));
                done.push(format!("{} -> {} at {}", names[from], names[to], c.machine));
                assert_eq!(status, 200, "{seed}: {body}\n{}", done.join("\n"));
                let is_it =
                    |l: &SessionLink| (ends(l), l.stopped_at) == ((from, to), choice.stopped_at);
                let linked = m.links().into_iter().filter(is_it);
                assert_eq!(linked.count(), 1, "{seed}: linked\n{}", done.join("\n"));
            }
            7 => {
                let links = machines[here].links();
                let Some(link) = dice.one(&links) else {
                    continue;
                };
                assert_eq!(machines[here].takes_back(link).0, 200);
                let (from, to) = ends(link);
                done.push(format!(
                    "{} -> {} taken back at {here}",
                    names[from], names[to]
                ));
                let left = machines[here].links();
                let is_it =
                    |l: &SessionLink| (ends(l), l.stopped_at) == (ends(link), link.stopped_at);
                assert!(!left.iter().any(is_it), "{seed}: {}", done.join("\n"));
            }
            8 => {
                let online = &machines[here].online;
                online.fetch_xor(true, Ordering::SeqCst);
                done.push(format!("{here} goes on or off line"));
            }
            9 => {
                let clouds = [CloudAccess::Ended, CloudAccess::Paid];
                let cloud = clouds[dice.below(2)];
                w.fake.set_cloud(&w.bo, cloud);
                done.push(format!("the team's cloud is {cloud}"));
            }
            _ => {
                machines[here].round().await;
                done.push(format!("{here} sends and reads"));
            }
        }
    }
    for m in &machines {
        m.online.store(true, Ordering::SeqCst);
    }
    w.fake.set_cloud(&w.bo, CloudAccess::Paid);
    // One round to say it all, one to hear what the other said, and one for an answer to that.
    for _ in 0..3 {
        w.minutes(10);
        for m in &machines {
            m.round().await;
        }
    }
    for (n, m) in machines.iter().enumerate() {
        let named = |links: Vec<Listed>| -> Vec<Listed> {
            let one = |(from, to, at, current): Listed| {
                (names[&from].clone(), names[&to].clone(), at, current)
            };
            links.into_iter().map(one).collect()
        };
        assert_eq!(
            named(listed(&m.links())),
            named(m.links_there(&w.team, &repositories).await),
            "seed {seed}, machine {n}, after\n{}",
            done.join("\n")
        );
    }
}
