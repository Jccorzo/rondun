//! Where repositories live, on the real local store against the test server: a new repository
//! signed in, signed out, with the setting "this machine", when a team has it, or when the
//! workspace's cloud ended; moves accepted, refused, refused with the team's copy, retried after
//! a lost answer, and seen from another machine through the board; a team whose cloud ended.

use api::requests::MoveAnswer;
use api::{MachineId, RepositoryId, TeamId, Word};
use local_core::backoff::Backoff;
use local_core::net::{NetConfig, Reply, Server, http_client};
use local_core::run::Core;
use local_core::stored::StoreLocal;
use rules::Millis;
use rules::attention::TeamCopyAnswer;
use rules::moves::MoveHistory;
use rules::people::{CloudAccess, Role};
use rules::repository::{Home, UploadState};
use rules::session::{Agent, HookEvent};
use rules::settings::NewRepositories;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use store::{Event, Store};
use testkit::server::{FakeServer, TestPerson};

static CLOCK: AtomicI64 = AtomicI64::new(0);

fn now() -> Millis {
    Millis(CLOCK.load(Ordering::SeqCst))
}

fn advance(fake: &FakeServer, by: Millis) {
    fake.clock.advance(by);
    CLOCK.store(fake.clock.now().0, Ordering::SeqCst);
}

/// One machine of a person: its store and its core, signed in or not.
struct Machine {
    local: Arc<StoreLocal>,
    server: Server,
    core: Arc<Core<StoreLocal>>,
}

impl Machine {
    fn new(fake: &FakeServer, person: &TestPerson, name: &str, signed_in: bool) -> Machine {
        let mut store = Store::open_in_memory().unwrap();
        let machine = store.machine_id(now()).unwrap();
        let token = fake.add_machine(person, &MachineId::new(&machine), name);
        let local = Arc::new(StoreLocal::new(store, now));
        let server = Server::new(
            http_client(&NetConfig::default()).unwrap(),
            &fake.url,
            Some(token),
        );
        let found = signed_in.then(|| server.clone());
        let core = Core::new(local.clone(), Box::new(move || Ok(found.clone())), now);
        Machine {
            local,
            server,
            core,
        }
    }

    /// A repository seen for the first time, as a hook's first event makes it.
    fn see(&self, root_key: &str) -> String {
        self.event(root_key, "conv-1", HookEvent::Start, 1);
        self.local
            .with(|s, now| s.repository_by_key(root_key, now))
            .unwrap()
            .unwrap()
            .id
    }

    fn event(&self, root_key: &str, conversation: &str, kind: HookEvent, seq: i64) {
        let event = Event {
            root_key: root_key.into(),
            repository_name: "shop".into(),
            agent: Word(Agent::ClaudeCode),
            external_id: conversation.into(),
            parent_id: None,
            event: Word(kind),
            reason: None,
            attended: None,
            at: now().0,
            seq,
            paths: vec![],
            tool_digests: Vec::new(),
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: None,
            limit_resets_at: None,
            tool: None,
        };
        self.local
            .with(|s, now| s.apply_event(&event, now))
            .unwrap();
    }

    async fn round(&self) {
        let stop = self.core.round(&mut Backoff::default()).await;
        assert!(
            stop.is_none() || matches!(stop, Some(local_core::sync::Stop::SignedOut)),
            "{stop:?}"
        );
    }

    fn repo(&self, id: &str) -> store::RepositoryRow {
        self.local.with(|s, now| s.repository(id, now)).unwrap()
    }

    fn pending(&self, id: &str) -> usize {
        self.local
            .with(|s, now| s.pending(id, 1000, now))
            .unwrap()
            .len()
    }

    /// The repository is in the workspace, joined from this machine.
    async fn in_workspace(&self, root_key: &str) -> String {
        let id = self.see(root_key);
        self.round().await;
        assert_eq!(self.repo(&id).home, Home::Team, "joined the workspace");
        id
    }

    fn start_move(&self, id: &str, repo: &str, to: &TeamId) {
        self.local
            .with(|s, now| {
                s.start_move(
                    id,
                    &[repo.to_owned()],
                    to.as_str(),
                    MoveHistory::FromNow,
                    &[],
                    now,
                )
            })
            .unwrap();
    }

    fn move_upload(&self, id: &str) -> UploadState {
        self.local
            .with(|s, now| s.move_row(id, now))
            .unwrap()
            .unwrap()
            .upload
    }
}

struct World {
    fake: FakeServer,
    ana: TestPerson,
    workspace: TeamId,
    acme: TeamId,
}

async fn world() -> World {
    let fake = FakeServer::start().await;
    CLOCK.store(fake.clock.now().0, Ordering::SeqCst);
    let ana = fake.add_person("Ana");
    let bo = fake.add_person("Bo");
    let workspace = fake.add_workspace(&ana);
    let acme = fake.add_team(&bo);
    fake.name_team(&acme, "Acme");
    fake.add_member(&acme, &ana, Role::Member);
    World {
        fake,
        ana,
        workspace,
        acme,
    }
}

/// Bo's machine joins `root_key` to Acme first, so the team has it.
async fn acme_has(w: &World, root_key: &str) {
    let bo = w.fake.add_person("Bo's machine owner");
    w.fake.add_member(&w.acme, &bo, Role::Member);
    let m = Machine::new(&w.fake, &bo, "bo-mac", true);
    let id = m.see(root_key);
    m.local
        .with(|s, now| s.start_join(&id, w.acme.as_str(), &[], now))
        .unwrap();
    m.round().await;
    assert_eq!(m.repo(&id).home, Home::Team);
}

#[tokio::test]
async fn a_new_repository_goes_to_the_workspace_once_signed_in() {
    let w = world().await;
    let ana = Machine::new(&w.fake, &w.ana, "ana-mac", true);
    let id = ana.see("github:1001");
    assert!(ana.repo(&id).placing);
    ana.round().await;
    let repo = ana.repo(&id);
    assert!(!repo.placing);
    assert_eq!(repo.home, Home::Team);
    assert_eq!(repo.team_id.as_deref(), Some(w.workspace.as_str()));
    assert_eq!(
        w.fake.repository_team(&RepositoryId::new(&id)),
        Some(w.workspace.clone())
    );
    assert_eq!(w.fake.count("team_copies"), 1);
    // Placed once: the next round asks nothing.
    ana.round().await;
    assert_eq!(w.fake.count("team_copies"), 1);
}

#[tokio::test]
async fn signed_out_or_set_to_this_machine_a_new_repository_stays() {
    let w = world().await;
    let out = Machine::new(&w.fake, &w.ana, "ana-mac", false);
    let id = out.see("github:1001");
    out.round().await;
    let repo = out.repo(&id);
    assert_eq!((repo.home, repo.placing), (Home::Machine, false));
    assert_eq!(w.fake.count("team_copies"), 0);

    let here = Machine::new(&w.fake, &w.ana, "ana-pc", true);
    here.local
        .with(|s, now| {
            let seen = s.settings(now)?;
            s.change_settings(
                &api::local::MachineSettingsChange {
                    seen_version: seen.version,
                    continue_with: seen.continue_with.known().unwrap().into(),
                    team_features: seen.team_features.known().unwrap().into(),
                    share_counts: seen.share_counts.known().unwrap().into(),
                    new_repositories: Some(NewRepositories::Machine.into()),
                    link_questions: None,
                },
                now,
            )
        })
        .unwrap()
        .unwrap();
    let id = here.see("github:1002");
    here.round().await;
    let repo = here.repo(&id);
    assert_eq!((repo.home, repo.placing), (Home::Machine, false));
    // The teams were asked all the same: a team that has it would be asked about.
    assert_eq!(w.fake.count("team_copies"), 1);
}

#[tokio::test]
async fn a_repository_a_team_has_waits_for_the_person_and_joins_the_teams_copy() {
    let w = world().await;
    acme_has(&w, "github:1001").await;
    let ana = Machine::new(&w.fake, &w.ana, "ana-mac", true);
    let id = ana.see("github:1001");
    ana.round().await;
    let repo = ana.repo(&id);
    assert_eq!(repo.home, Home::Machine, "never sent to the workspace");
    let copy = repo.team_copy.expect("the card's team");
    assert_eq!(
        (copy.team.clone(), copy.team_name.as_str()),
        (w.acme.clone(), "Acme")
    );
    assert_eq!(repo.team_copy_answer, None);
    ana.local
        .with(|s, now| {
            s.answer_team_copy(&id, TeamCopyAnswer::Team, None, MoveHistory::FromNow, now)
        })
        .unwrap();
    ana.round().await;
    let repo = ana.repo(&id);
    assert_eq!(repo.home, Home::Team);
    assert_eq!(repo.team_id.as_deref(), Some(w.acme.as_str()));
    // The team's own repository, not a second one.
    assert_eq!(
        repo.team_repository_id.as_deref(),
        Some(copy.repository.id.as_str())
    );
}

#[tokio::test]
async fn a_workspace_whose_cloud_ended_keeps_a_new_repository_here() {
    let w = world().await;
    w.fake.set_cloud(&w.ana, CloudAccess::Ended);
    let ana = Machine::new(&w.fake, &w.ana, "ana-mac", true);
    let id = ana.see("github:1001");
    ana.round().await;
    let repo = ana.repo(&id);
    assert_eq!((repo.home, repo.placing), (Home::Machine, false));
}

#[tokio::test]
async fn a_move_is_sent_once_and_its_repository_follows() {
    let w = world().await;
    let ana = Machine::new(&w.fake, &w.ana, "ana-mac", true);
    let id = ana.in_workspace("github:1001").await;
    ana.start_move("move-1", &id, &w.acme);
    ana.round().await;
    assert_eq!(ana.move_upload("move-1"), UploadState::Accepted);
    let repo = ana.repo(&id);
    assert_eq!(repo.team_id.as_deref(), Some(w.acme.as_str()));
    assert_eq!(
        w.fake.repository_team(&RepositoryId::new(&id)),
        Some(w.acme.clone())
    );
    // Work goes on in the team.
    ana.event("github:1001", "conv-2", HookEvent::Start, 1);
    ana.round().await;
    assert_eq!(ana.pending(&id), 0);
}

#[tokio::test]
async fn a_move_answered_but_lost_is_sent_again_with_the_same_id() {
    let w = world().await;
    let ana = Machine::new(&w.fake, &w.ana, "ana-mac", true);
    let id = ana.in_workspace("github:1001").await;
    ana.start_move("move-1", &id, &w.acme);
    // The server moved it, and the answer never reached this machine.
    let request = ana
        .local
        .with(|s, now| s.move_row("move-1", now))
        .unwrap()
        .unwrap()
        .request();
    let reply: Reply<MoveAnswer> = ana
        .server
        .route(
            "move",
            &[w.workspace.as_str(), "move-1"],
            None,
            Some(&request),
        )
        .await;
    assert!(matches!(reply, Reply::Done { .. }));
    assert_eq!(ana.move_upload("move-1"), UploadState::Pending);
    ana.round().await;
    assert_eq!(ana.move_upload("move-1"), UploadState::Accepted);
    assert_eq!(ana.repo(&id).team_id.as_deref(), Some(w.acme.as_str()));
}

#[tokio::test]
async fn a_refused_move_keeps_its_words_and_the_teams_copy() {
    let w = world().await;
    let ana = Machine::new(&w.fake, &w.ana, "ana-mac", true);
    let id = ana.in_workspace("github:1001").await;
    // Not a member of the target: refused, not a reason to leave the workspace.
    let other = w.fake.add_team(&w.fake.add_person("Cy"));
    ana.start_move("move-1", &id, &other);
    ana.round().await;
    assert_eq!(ana.move_upload("move-1"), UploadState::Refused);
    assert_eq!(ana.repo(&id).home, Home::Team);
    assert_eq!(ana.repo(&id).team_id.as_deref(), Some(w.workspace.as_str()));

    // Acme has it already: no merge; the answer's team copy is kept for the card.
    acme_has(&w, "github:1001").await;
    ana.start_move("move-2", &id, &w.acme);
    ana.round().await;
    let m = ana
        .local
        .with(|s, now| s.move_row("move-2", now))
        .unwrap()
        .unwrap();
    assert_eq!(m.upload, UploadState::Refused);
    assert!(
        m.answer
            .unwrap()
            .error
            .message
            .contains("Acme has this repository already"),
    );
    let repo = ana.repo(&id);
    assert_eq!(repo.team_id.as_deref(), Some(w.workspace.as_str()));
    assert_eq!(repo.team_copy.unwrap().team, w.acme);
}

/// After a move refused because Acme has the repository, the answer "team" (the app's "Work on
/// it in Acme", and `rondun join Acme`) leaves the workspace here and joins Acme's own
/// repository; a person's Leave meanwhile waits for a pending move.
#[tokio::test]
async fn a_refused_move_is_followed_by_joining_the_teams_copy() {
    let w = world().await;
    let ana = Machine::new(&w.fake, &w.ana, "ana-mac", true);
    let id = ana.in_workspace("github:1001").await;
    acme_has(&w, "github:1001").await;
    ana.start_move("move-1", &id, &w.acme);
    let wait = ana.local.with(|s, now| s.leave(&id, now)).unwrap_err();
    assert_eq!(wait.to_string(), "Wait for the move to finish.");
    ana.round().await;
    assert_eq!(ana.move_upload("move-1"), UploadState::Refused);
    let copy = ana.repo(&id).team_copy.expect("the team's copy is kept");
    ana.local
        .with(|s, now| {
            s.answer_team_copy(
                &id,
                TeamCopyAnswer::Team,
                Some(w.acme.as_str()),
                MoveHistory::FromNow,
                now,
            )
        })
        .unwrap();
    ana.round().await;
    let repo = ana.repo(&id);
    assert_eq!(
        (repo.home, repo.team_id.as_deref()),
        (Home::Team, Some(w.acme.as_str()))
    );
    assert_eq!(
        repo.team_repository_id.as_deref(),
        Some(copy.repository.id.as_str())
    );
    // The workspace keeps its repository on the server; nothing there was deleted.
    assert_eq!(
        w.fake.repository_team(&RepositoryId::new(&id)),
        Some(w.workspace.clone())
    );
}

#[tokio::test]
async fn a_move_from_another_machine_is_followed_and_queued_rows_still_go() {
    let w = world().await;
    let ana = Machine::new(&w.fake, &w.ana, "ana-mac", true);
    let id = ana.in_workspace("github:1001").await;
    let laptop = Machine::new(&w.fake, &w.ana, "ana-laptop", true);
    let there = laptop.in_workspace("github:1001").await;
    assert_eq!(
        laptop.repo(&there).team_repository_id.as_deref(),
        Some(id.as_str())
    );
    // The laptop's hooks queue rows for the workspace; meanwhile the desktop moves it.
    laptop.event("github:1001", "conv-9", HookEvent::Start, 1);
    laptop.event("github:1001", "conv-9", HookEvent::Prompt, 2);
    assert!(laptop.pending(&there) > 0);
    ana.start_move("move-1", &id, &w.acme);
    ana.round().await;
    assert_eq!(ana.move_upload("move-1"), UploadState::Accepted);

    advance(&w.fake, Millis::SECOND);
    laptop.round().await;
    assert_eq!(
        laptop.pending(&there),
        0,
        "the rows queued for the old team went"
    );
    let repo = laptop.repo(&there);
    assert_eq!(repo.team_id.as_deref(), Some(w.acme.as_str()));
    assert_eq!(repo.home, Home::Team);
}

#[tokio::test]
async fn rows_of_a_team_whose_cloud_ended_wait_and_go_when_it_is_on_again() {
    let w = world().await;
    let ana = Machine::new(&w.fake, &w.ana, "ana-mac", true);
    let id = ana.in_workspace("github:1001").await;
    w.fake.set_cloud(&w.ana, CloudAccess::Ended);
    ana.event("github:1001", "conv-2", HookEvent::Start, 1);
    let waiting = ana.pending(&id);
    assert!(waiting > 0);
    let batches = w.fake.count("batch");
    for _ in 0..3 {
        ana.round().await;
        advance(&w.fake, Millis(100));
    }
    assert_eq!(ana.pending(&id), waiting, "nothing settled");
    let why = ana
        .core
        .cloud_waits
        .why(&w.workspace)
        .expect("the team waits");
    assert_eq!(why.why.error.code.known(), Some(rules::Code::CloudEnded));
    // Not tried again before its wait is over: one batch for the three rounds.
    assert_eq!(w.fake.count("batch") - batches, 1);
    // Reads keep working.
    let board = ana
        .server
        .route::<(), api::requests::Board>(
            "board",
            &[w.workspace.as_str(), id.as_str()],
            None,
            None,
        )
        .await;
    assert!(matches!(board, Reply::Done { .. }));

    w.fake.set_cloud(&w.ana, CloudAccess::Paid);
    ana.round().await;
    assert_eq!(ana.pending(&id), 0);
    assert!(ana.core.cloud_waits.is_empty());
}
