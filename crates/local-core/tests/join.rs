//! Two machines join one repository and work offline, against the test server.
//!
//! - Both machines know #42; both are stopped half way through their join and started again:
//!   the team has one #42, and each machine's #42 maps to it.
//! - One machine works 2 hours offline: its late events undo nothing.
//! - Agents that never pause don't keep a machine from reading the team's feed.

use api::requests::{Board, ChangeBody, ClaimRequest, JoinAnswer};
use api::{ClaimId, ItemId, MachineId, RepositoryId, SessionId, TeamId, Word};
use local_core::local::{Local, LocalResult, Pending, Repo, Settled};
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::sync::{Stop, Sync};
use rules::Millis;
use rules::claim::ClaimStatus;
use rules::repository::{Home, UploadState};
use rules::session::{Agent, HookEvent, SessionState};
use std::sync::Arc;
use testkit::server::{FakeServer, TestPerson, new_id};

struct Machine {
    local: Arc<MemoryLocal>,
    server: Server,
}

impl Machine {
    fn new(fake: &FakeServer, person: &TestPerson, name: &str) -> Machine {
        let id = MachineId::new(new_id());
        let token = fake.add_machine(person, &id, name);
        let http = http_client(&NetConfig::default()).expect("client");
        Machine {
            local: Arc::new(MemoryLocal::new(id)),
            server: Server::new(http, &fake.url, Some(token)),
        }
    }

    /// A core starting: a new sender on the same local state.
    fn core(&self) -> Sync<MemoryLocal> {
        Sync::new(self.local.clone(), self.server.clone())
    }
}

fn session_event(session: &SessionId, event: HookEvent) -> ChangeBody {
    ChangeBody::SessionEvent {
        session: session.clone(),
        agent: Word(Agent::ClaudeCode),
        external_id: format!("conv-{session}"),
        generation: 1,
        attended: true,
        event: Word(event),
        reason: None,
        title: None,
        limit_resets_at: None,
        child: false,
    }
}

struct Team {
    fake: FakeServer,
    team: TeamId,
    ana: Machine,
    bob: Machine,
    bob_person: TestPerson,
}

async fn team() -> Team {
    let fake = FakeServer::start().await;
    let ana_person = fake.add_person("Ana");
    let bob_person = fake.add_person("Bob");
    let team = fake.add_team(&ana_person);
    fake.add_member(&team, &bob_person, rules::people::Role::Member);
    let ana = Machine::new(&fake, &ana_person, "ana-mac");
    let bob = Machine::new(&fake, &bob_person, "bob-mac");
    Team {
        fake,
        team,
        ana,
        bob,
        bob_person,
    }
}

#[tokio::test]
async fn two_machines_that_both_know_42_and_stop_half_way_share_one_42() {
    let t = team().await;
    let mut joined = Vec::new();
    for m in [&t.ana, &t.bob] {
        let repo = m.local.add_repository("github:1001", "shop");
        let issue = m.local.add_item(&repo, Some(42), "Fix the login page");
        let own = m.local.add_item(&repo, None, "Try a faster test runner");
        m.local
            .start_join(&repo, &t.team, &[issue.clone(), own.clone()])
            .unwrap();
        assert_eq!(m.local.home(&repo), Home::Joining);
        joined.push((repo, issue, own));
    }

    // Each core sends one row, then stops (a crash half way).
    for m in [&t.ana, &t.bob] {
        let mut core = m.core();
        core.row_limit = Some(1);
        core.round().await.unwrap();
    }
    for (m, (repo, _, _)) in [&t.ana, &t.bob].into_iter().zip(&joined) {
        assert_eq!(m.local.home(repo), Home::Joining, "half way: still joining");
    }

    // Bob's second row reaches the server, but its answer is lost: the core dies before it
    // writes it down. Replay that by sending it without settling.
    let bob_rows = local_core::local::Local::pending(&*t.bob.local, &joined[1].0, 10).unwrap();
    let local_core::local::Outgoing::Join(req) = &bob_rows[0].send else {
        panic!("a join row")
    };
    let _: local_core::net::Reply<api::requests::JoinAnswer> = t
        .bob
        .server
        .route(
            "join",
            &[t.team.as_str(), joined[1].0.as_str()],
            None,
            Some(req),
        )
        .await;

    // Both start again and finish.
    for m in [&t.ana, &t.bob] {
        m.core().round().await.unwrap();
    }

    let repos = t.fake.repositories();
    assert_eq!(repos.len(), 1, "one repository for the team");
    let items = t.fake.items(&repos[0].0);
    let issues: Vec<_> = items.iter().filter(|i| i.1 == Some(42)).collect();
    assert_eq!(issues.len(), 1, "one #42: {items:?}");
    assert_eq!(items.len(), 3, "one #42 and two separate ticketless items");

    for (m, (repo, issue, own)) in [&t.ana, &t.bob].into_iter().zip(&joined) {
        assert_eq!(m.local.home(repo), Home::Team);
        assert_eq!(m.local.pending_count(), 0);
        assert_eq!(m.local.shared_id(issue).as_ref(), Some(&issues[0].0));
        assert_eq!(
            m.local.shared_id(own).as_ref(),
            Some(own),
            "ticketless keeps its id"
        );
        assert_eq!(m.local.team_repository(repo).as_ref(), Some(&repos[0].0));
        let (board, _, _) = m.local.copy(repo).expect("a copy of the team's board");
        assert_eq!(board.items.len(), 3);
    }
}

#[tokio::test]
async fn two_hours_offline_undo_nothing() {
    let t = team().await;
    let clock = t.fake.clock.clone();
    let now = || clock.now();

    // Both machines join; Ana takes #42.
    let mut repos = Vec::new();
    for m in [&t.ana, &t.bob] {
        let repo = m.local.add_repository("github:1001", "shop");
        let issue = m.local.add_item(&repo, Some(42), "Fix the login page");
        m.local
            .start_join(&repo, &t.team, std::slice::from_ref(&issue))
            .unwrap();
        m.core().round().await.unwrap();
        repos.push((repo, issue));
    }
    let (ana_repo, ana_issue) = &repos[0];
    let (bob_repo, bob_issue) = &repos[1];
    let shared: ItemId = t.ana.local.shared_id(ana_issue).unwrap();

    let ana_session = SessionId::new(new_id());
    let ana_claim = ClaimId::new(new_id());
    t.ana.local.record(
        ana_repo,
        session_event(&ana_session, HookEvent::Start),
        now(),
    );
    t.ana.local.request(
        ana_repo,
        "claim",
        vec![ana_claim.as_str().to_owned()],
        serde_json::to_value(ClaimRequest {
            item: ana_issue.clone(),
            session: ana_session.clone(),
        })
        .unwrap(),
    );
    t.ana.core().round().await.unwrap();
    assert_eq!(
        t.fake.holder(&shared).map(|h| h.0),
        Some(ana_session.clone())
    );

    // Ana's network goes. Her agent keeps working for 2 hours: prompts, renewals, and at the
    // end the session ends. The hooks write it all to her outbox.
    t.fake.set_reachable(false);
    let mut offline_rows = Vec::new();
    for _ in 0..8 {
        clock.advance(Millis::minutes(15));
        offline_rows.push(t.ana.local.record(
            ana_repo,
            session_event(&ana_session, HookEvent::Prompt),
            now(),
        ));
        offline_rows.push(t.ana.local.record(
            ana_repo,
            ChangeBody::ClaimRenewed {
                claim: ana_claim.clone(),
                session: ana_session.clone(),
            },
            now(),
        ));
        let stop = t.ana.core().round().await.unwrap_err();
        assert!(matches!(stop, Stop::NoAnswer(_)), "{stop:?}");
    }

    // Meanwhile Ana's lease ran out on the server's clock, and Bob took #42.
    let bob_session = SessionId::new(new_id());
    t.bob.local.record(
        bob_repo,
        session_event(&bob_session, HookEvent::Start),
        now(),
    );
    t.bob.local.request(
        bob_repo,
        "claim",
        vec![new_id()],
        serde_json::to_value(ClaimRequest {
            item: bob_issue.clone(),
            session: bob_session.clone(),
        })
        .unwrap(),
    );
    t.fake.set_reachable(true);
    t.bob.core().round().await.unwrap();
    t.fake.set_reachable(false);
    assert_eq!(
        t.fake.holder(&shared),
        Some((bob_session.clone(), ClaimStatus::Live))
    );

    // Ana's agent ends its session, still offline. Then the network returns.
    let end = t
        .ana
        .local
        .record(ana_repo, session_event(&ana_session, HookEvent::End), now());
    t.fake.set_reachable(true);
    t.ana.core().round().await.unwrap();

    // Bob still holds #42: Ana's late renewals were refused, not applied.
    assert_eq!(
        t.fake.holder(&shared),
        Some((bob_session.clone(), ClaimStatus::Live))
    );
    for seq in offline_rows.iter().skip(1).step_by(2) {
        let (upload, answer) = t.ana.local.row(*seq);
        assert_eq!(upload, UploadState::Refused, "renewal {seq}");
        let Some(Settled::Refused(body)) = answer else {
            panic!("a refusal")
        };
        assert_eq!(body.error.code.known(), Some(rules::Code::ItemTaken));
    }
    // Her session events arrived in order and the last one counts.
    assert_eq!(t.ana.local.row(end).0, UploadState::Accepted);
    assert_eq!(
        t.fake.session_state(&ana_session),
        Some(SessionState::Ended)
    );
    assert_eq!(t.fake.session_last_seq(&ana_session), Some(end));

    // Both copies show Bob holding it.
    t.bob.core().round().await.unwrap();
    for (m, repo) in [(&t.ana, ana_repo), (&t.bob, bob_repo)] {
        let (board, _, _) = m.local.copy(repo).unwrap();
        let item = board.items.iter().find(|i| i.id == shared).unwrap();
        assert_eq!(item.holder.as_ref().map(|h| &h.session), Some(&bob_session));
    }
}

#[tokio::test]
async fn a_late_event_resent_after_a_newer_one_changes_nothing() {
    let t = team().await;
    let clock = t.fake.clock.clone();
    let repo = t.ana.local.add_repository("github:7", "tools");
    t.ana.local.start_join(&repo, &t.team, &[]).unwrap();
    t.ana.core().round().await.unwrap();
    let session = SessionId::new(new_id());
    t.ana.local.record(
        &repo,
        session_event(&session, HookEvent::Start),
        clock.now(),
    );
    let done = t.ana.local.record(
        &repo,
        session_event(&session, HookEvent::TurnDone),
        clock.now(),
    );
    t.ana.core().round().await.unwrap();
    assert_eq!(t.fake.session_state(&session), Some(SessionState::Idle));

    // The same machine number arrives again with another id (a bug or a restore): the server
    // applies only numbers higher than the last one, so the session stays as it is.
    let replay = api::requests::BatchRequest {
        machine: local_core::local::Local::machine(&*t.ana.local).unwrap(),
        changes: vec![api::requests::Change {
            id: api::ChangeId::new(new_id()),
            seq: done - 1,
            at: clock.now().into(),
            body: session_event(&session, HookEvent::Prompt),
        }],
    };
    let team_repo = t.ana.local.team_repository(&repo).unwrap();
    let reply: local_core::net::Reply<api::requests::BatchAnswer> = t
        .ana
        .server
        .route(
            "batch",
            &[t.team.as_str(), team_repo.as_str()],
            None,
            Some(&replay),
        )
        .await;
    assert!(matches!(reply, local_core::net::Reply::Done { .. }));
    assert_eq!(t.fake.session_state(&session), Some(SessionState::Idle));
}

#[tokio::test]
async fn a_removed_member_leaves_and_keeps_their_own_records() {
    let t = team().await;
    let repo = t.bob.local.add_repository("github:1001", "shop");
    let issue = t.bob.local.add_item(&repo, Some(42), "Fix the login page");
    t.bob
        .local
        .start_join(&repo, &t.team, std::slice::from_ref(&issue))
        .unwrap();
    t.bob.core().round().await.unwrap();
    assert_eq!(t.bob.local.home(&repo), Home::Team);

    t.fake.remove_member(&t.team, &t.bob_person);
    let round = t.bob.core().round().await.unwrap();
    assert_eq!(round.left, vec![repo.clone()]);
    assert_eq!(t.bob.local.home(&repo), Home::Machine);
    assert!(t.bob.local.copy(&repo).is_none());
}

#[tokio::test]
async fn a_removed_machine_is_signed_out_and_keeps_its_rows() {
    let t = team().await;
    let repo = t.ana.local.add_repository("github:5", "api");
    t.ana.local.start_join(&repo, &t.team, &[]).unwrap();
    let machine = local_core::local::Local::machine(&*t.ana.local).unwrap();
    t.fake.remove_machine(&machine);
    assert_eq!(t.ana.core().round().await.unwrap_err(), Stop::SignedOut);
    assert!(t.ana.local.is_signed_out());
    assert_eq!(t.ana.local.pending_count(), 1);
    assert_eq!(t.ana.local.home(&repo), Home::Joining);
}

/// A machine whose agents never pause: each time the server took one change, there is another.
struct Busy {
    local: Arc<MemoryLocal>,
    session: SessionId,
    /// How many more there will be.
    more: std::sync::atomic::AtomicI64,
    at: Millis,
}

impl Local for Busy {
    fn settle(&self, seq: i64, outcome: Settled) -> LocalResult<()> {
        use std::sync::atomic::Ordering;
        self.local.settle(seq, outcome)?;
        if self.more.fetch_sub(1, Ordering::SeqCst) > 0 {
            let repo = &self.local.team_repositories()?[0].id;
            let prompt = session_event(&self.session, HookEvent::Prompt);
            self.local.record(repo, prompt, self.at);
        }
        Ok(())
    }

    fn machine(&self) -> LocalResult<MachineId> {
        self.local.machine()
    }

    fn team_repositories(&self) -> LocalResult<Vec<Repo>> {
        self.local.team_repositories()
    }

    fn pending(&self, repo: &RepositoryId, limit: usize) -> LocalResult<Vec<Pending>> {
        self.local.pending(repo, limit)
    }

    fn join_answered(&self, seq: i64, answer: &JoinAnswer) -> LocalResult<()> {
        self.local.join_answered(seq, answer)
    }

    fn not_a_member(&self, repo: &RepositoryId) -> LocalResult<()> {
        self.local.not_a_member(repo)
    }

    fn feed_position(&self, repo: &RepositoryId) -> LocalResult<i64> {
        self.local.feed_position(repo)
    }

    fn save_copy(
        &self,
        repo: &RepositoryId,
        board: &Board,
        last_seq: i64,
        as_of: Millis,
    ) -> LocalResult<()> {
        self.local.save_copy(repo, board, last_seq, as_of)
    }

    fn outcome(&self, seq: i64) -> LocalResult<Option<Settled>> {
        self.local.outcome(seq)
    }

    fn session_repository(&self, session: &SessionId) -> LocalResult<Option<RepositoryId>> {
        self.local.session_repository(session)
    }

    fn shared_item(&self, repo: &RepositoryId, item: &ItemId) -> LocalResult<ItemId> {
        self.local.shared_item(repo, item)
    }
}

/// Agents write while the server answers. A round sends what waited when it asked and then reads
/// the feed. Else no message would reach anybody here before the agents pause. What came meanwhile
/// goes with the next round.
#[tokio::test]
async fn a_round_reads_the_feed_while_agents_go_on_writing() {
    let t = team().await;
    let repo = t.ana.local.add_repository("github:1001", "shop");
    t.ana.local.start_join(&repo, &t.team, &[]).unwrap();
    t.ana.core().round().await.unwrap();
    let session = SessionId::new(new_id());
    let at = t.fake.clock.now();
    let start = session_event(&session, HookEvent::Start);
    t.ana.local.record(&repo, start, at);
    let busy = Busy {
        local: t.ana.local.clone(),
        session,
        more: 300.into(),
        at,
    };
    let core = Sync::new(Arc::new(busy), t.ana.server.clone());
    let round = core.round().await.unwrap();
    assert_eq!((round.accepted, round.refused, round.copies), (1, 0, 1));
    assert_eq!(t.ana.local.pending_count(), 1);
    t.ana.core().round().await.unwrap();
    assert_eq!(t.ana.local.pending_count(), 0);
}
