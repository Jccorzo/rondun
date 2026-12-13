//! The core on the real local store (`store::Store`), against the test server.
//!
//! - Two machines, each with its own store, both know #42 and are stopped half way through
//!   their join: the team has one #42.
//! - One works 2 hours offline: its hooks keep writing to the store; when it is back, nothing it
//!   sends undoes the teammate who took #42 meanwhile.
//! - An agent claims through MCP: the store records it and queues it; the core sends it.

use api::{MachineId, RepositoryId, TeamId, Word};
use local_core::local::{Local, LocalApi};
use local_core::mcp::Mcp;
use local_core::net::{NetConfig, Server, http_client};
use local_core::stored::StoreLocal;
use local_core::sync::{Stop, Sync};
use rules::Millis;
use rules::claim::ClaimStatus;
use rules::repository::Home;
use rules::session::{Agent, HookEvent};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use store::{Event, RepositorySpec, Store};
use testkit::server::{FakeServer, TestPerson};

/// One clock for both machines and the server, moved by the test. A `fn` reads it, as the
/// store's clock is a plain function.
static CLOCK: AtomicI64 = AtomicI64::new(0);

fn now() -> Millis {
    Millis(CLOCK.load(Ordering::SeqCst))
}

fn advance(fake: &FakeServer, by: Millis) {
    fake.clock.advance(by);
    CLOCK.store(fake.clock.now().0, Ordering::SeqCst);
}

struct Machine {
    local: Arc<StoreLocal>,
    server: Server,
    repo: RepositoryId,
    issue: String,
}

impl Machine {
    fn new(fake: &FakeServer, person: &TestPerson, team: &TeamId, name: &str) -> Machine {
        let mut store = Store::open_in_memory().unwrap();
        let machine = store.machine_id(now()).unwrap();
        let token = fake.add_machine(person, &MachineId::new(&machine), name);
        let repo = store
            .ensure_repository(
                &RepositorySpec {
                    root_key: "github:1001".into(),
                    name: "shop".into(),
                },
                now(),
            )
            .unwrap();
        let issue = store
            .add_issue(&repo.id, 42, "Fix the login page", now())
            .unwrap();
        store
            .start_join(&repo.id, team.as_str(), std::slice::from_ref(&issue), now())
            .unwrap();
        let http = http_client(&NetConfig::default()).unwrap();
        Machine {
            local: Arc::new(StoreLocal::new(store, now)),
            server: Server::new(http, &fake.url, Some(token)),
            repo: RepositoryId::new(repo.id),
            issue,
        }
    }

    fn core(&self) -> Sync<StoreLocal> {
        Sync::new(self.local.clone(), self.server.clone())
    }

    fn event(&self, conversation: &str, kind: HookEvent, seq: i64) -> store::EventAnswer {
        let event = Event {
            root_key: "github:1001".into(),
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
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            transcript_path: None,
            prompt: None,
            folder: None,
        };
        self.local
            .with(|s, now| s.apply_event(&event, now))
            .unwrap()
    }

    fn shared(&self) -> Option<String> {
        self.local
            .with(|s, now| s.shared_id(self.repo.as_str(), &self.issue, now))
            .unwrap()
    }

    fn pending(&self) -> usize {
        self.local
            .with(|s, now| s.pending(self.repo.as_str(), 1000, now))
            .unwrap()
            .len()
    }
}

#[tokio::test]
async fn two_stores_share_one_42_and_two_hours_offline_undo_nothing() {
    let fake = FakeServer::start().await;
    CLOCK.store(fake.clock.now().0, Ordering::SeqCst);
    let ana_person = fake.add_person("Ana");
    let bob_person = fake.add_person("Bob");
    let team = fake.add_team(&ana_person);
    fake.add_member(&team, &bob_person, rules::people::Role::Member);
    let ana = Machine::new(&fake, &ana_person, &team, "ana-mac");
    let bob = Machine::new(&fake, &bob_person, &team, "bob-mac");

    // Ana's core joins; Bob's is stopped before the answer reaches his store, then started
    // again: the same row goes again with the same ids.
    ana.core().round().await.unwrap();
    fake.set_reachable(false);
    assert!(matches!(bob.core().round().await, Err(Stop::NoAnswer(_))));
    fake.set_reachable(true);
    bob.core().round().await.unwrap();
    for m in [&ana, &bob] {
        let row = m
            .local
            .with(|s, now| s.repository(m.repo.as_str(), now))
            .unwrap();
        assert_eq!(row.home, Home::Team);
    }
    let shared = ana.shared().expect("ana's #42 maps");
    assert_eq!(bob.shared().as_deref(), Some(shared.as_str()));
    let team_repo = fake.repositories();
    assert_eq!(team_repo.len(), 1);
    let numbered: Vec<_> = fake
        .items(&team_repo[0].0)
        .into_iter()
        .filter(|i| i.1 == Some(42))
        .collect();
    assert_eq!(numbered.len(), 1, "one #42");

    // Ana's agent starts and takes #42 through MCP; the core sends it.
    let started = ana.event("conv-ana", HookEvent::Start, 1);
    let ana_session = started.session.unwrap();
    let mcp = Mcp {
        api: ana.local.as_ref(),
        now,
        new_id: testkit::server::new_id,
        folder: None,
    };
    let (status, answer) = mcp
        .call(
            "sync_claim",
            serde_json::json!({"session": ana_session.handle, "item": "#42"}),
        )
        .unwrap();
    assert!((200..300).contains(&status), "{status} {answer}");
    ana.core().round().await.unwrap();
    let shared_item = api::ItemId::new(&shared);
    assert_eq!(
        fake.holder(&shared_item),
        Some((api::SessionId::new(&ana_session.id), ClaimStatus::Live))
    );

    // Ana goes offline for 2 hours (her core reaches no server); her hooks keep writing.
    let offline = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        "http://127.0.0.1:9",
        None,
    );
    for i in 0..8 {
        advance(&fake, Millis::minutes(15));
        ana.event("conv-ana", HookEvent::Prompt, 10 + i);
        let stop = Sync::new(ana.local.clone(), offline.clone())
            .round()
            .await
            .unwrap_err();
        assert!(matches!(stop, Stop::NoAnswer(_)), "{stop:?}");
    }
    assert!(ana.pending() > 0);

    // Meanwhile her lease ran out on the server, and Bob took #42.
    let bob_session = bob.event("conv-bob", HookEvent::Start, 1).session.unwrap();
    bob.local
        .with(|s, now| {
            s.claim(
                &bob.issue,
                &bob_session.id,
                None,
                rules::actions::Surface::Agent,
                now,
            )
        })
        .unwrap();
    bob.core().round().await.unwrap();
    assert_eq!(
        fake.holder(&shared_item).map(|h| h.0),
        Some(api::SessionId::new(&bob_session.id))
    );

    // Ana is back: everything she wrote goes out; none of it takes #42 back.
    ana.core().round().await.unwrap();
    assert_eq!(ana.pending(), 0);
    assert_eq!(
        fake.holder(&shared_item).map(|h| h.0),
        Some(api::SessionId::new(&bob_session.id))
    );
    // Ana's copy says Bob holds it.
    let board = ana
        .local
        .with(|s, now| s.board(ana.repo.as_str(), rules::actions::Surface::App, now))
        .unwrap();
    let item = board.items.iter().find(|i| i.number == Some(42)).unwrap();
    assert_eq!(
        item.holder.as_ref().map(|h| h.session.as_str()),
        Some(bob_session.id.as_str())
    );
    let _ = ana.local.machine().unwrap();
    let _ = ana.local.item_by_ref(&ana.repo, "#42").unwrap();
}

/// What an agent asked for goes to the server as the agent's (`agent-sync-surface: agent`),
/// what the person typed as the command's (no header). Before, every outbox row went without
/// the header, so the server took an agent's writes for the person's.
#[tokio::test]
async fn each_queued_write_is_sent_for_whoever_asked() {
    let fake = FakeServer::start().await;
    CLOCK.store(fake.clock.now().0, Ordering::SeqCst);
    let ana_person = fake.add_person("Ana");
    let team = fake.add_team(&ana_person);
    let ana = Machine::new(&fake, &ana_person, &team, "ana-mac");
    ana.core().round().await.unwrap();
    let session = ana.event("conv-ana", HookEvent::Start, 1).session.unwrap();
    // The agent takes #42 through MCP.
    let mcp = Mcp {
        api: ana.local.as_ref(),
        now,
        new_id: testkit::server::new_id,
        folder: None,
    };
    let (status, answer) = mcp
        .call(
            "sync_claim",
            serde_json::json!({"session": session.handle, "item": "#42"}),
        )
        .unwrap();
    assert!((200..300).contains(&status), "{status} {answer}");
    ana.core().round().await.unwrap();
    // The person lets it go with `agent-sync release`.
    ana.local
        .with(|s, now| s.release(&session.id, rules::actions::Surface::Command, now))
        .unwrap();
    ana.core().round().await.unwrap();
    assert_eq!(ana.pending(), 0);
    assert_eq!(fake.surfaces("claim"), vec![Some("agent".to_owned())]);
    assert_eq!(fake.surfaces("claim_release"), vec![None]);
    let batches = fake.surfaces("batch");
    assert!(!batches.is_empty());
    assert!(
        batches.iter().all(|s| s.as_deref() == Some("agent")),
        "{batches:?}"
    );
}

/// A question without a due time is refused by the team, so the tool refuses it at once with
/// rules' words. Before, the agent got 202 "waiting" and the refusal stayed in the outbox.
#[tokio::test]
async fn a_message_the_team_would_refuse_is_refused_at_once() {
    let fake = FakeServer::start().await;
    CLOCK.store(fake.clock.now().0, Ordering::SeqCst);
    let ana_person = fake.add_person("Ana");
    let team = fake.add_team(&ana_person);
    let ana = Machine::new(&fake, &ana_person, &team, "ana-mac");
    ana.core().round().await.unwrap();
    let session = ana.event("conv-ana", HookEvent::Start, 1).session.unwrap();
    ana.core().round().await.unwrap();
    let mcp = Mcp {
        api: ana.local.as_ref(),
        now,
        new_id: testkit::server::new_id,
        folder: None,
    };
    let (status, answer) = mcp
        .call(
            "sync_message",
            serde_json::json!({"session": session.handle, "kind": "question", "body": "Can I merge?"}),
        )
        .unwrap();
    assert_eq!(status, 400, "{answer}");
    assert!(
        answer.to_string().contains("A question needs a due time."),
        "{answer}"
    );
    assert_eq!(ana.pending(), 0, "nothing queued");
    // With a due time it waits for the team.
    let (status, answer) = mcp
        .call(
            "sync_message",
            serde_json::json!({"session": session.handle, "kind": "question", "body": "Can I merge?", "due_in_minutes": 30}),
        )
        .unwrap();
    assert_eq!(status, 202, "{answer}");
}

/// A write by a session that is over (taken over, revoked or ended) is refused at once with
/// `session_over`, as the team would refuse it. Before, the old session's answer to a question
/// got 202 "waiting", and the refusal stayed in the outbox where its agent never saw it.
#[tokio::test]
async fn a_write_by_a_session_that_is_over_is_refused_at_once() {
    let fake = FakeServer::start().await;
    CLOCK.store(fake.clock.now().0, Ordering::SeqCst);
    let ana_person = fake.add_person("Ana");
    let team = fake.add_team(&ana_person);
    let ana = Machine::new(&fake, &ana_person, &team, "ana-mac");
    ana.core().round().await.unwrap();
    let session = ana.event("conv-ana", HookEvent::Start, 1).session.unwrap();
    ana.core().round().await.unwrap();
    ana.event("conv-ana", HookEvent::End, 2);
    let before = ana.pending();
    let mcp = Mcp {
        api: ana.local.as_ref(),
        now,
        new_id: testkit::server::new_id,
        folder: None,
    };
    let over = rules::ClosedList::as_str(rules::Code::SessionOver);
    for (tool, args) in [
        (
            "sync_message",
            serde_json::json!({"session": session.handle, "kind": "notice", "body": "Done here."}),
        ),
        (
            "sync_answer",
            serde_json::json!({"session": session.handle, "message": testkit::server::new_id(),
                               "answer": "Keep GitHub."}),
        ),
    ] {
        let (status, answer) = mcp.call(tool, args).unwrap();
        assert_eq!(status, 409, "{tool}: {answer}");
        assert_eq!(answer["error"]["code"], over, "{tool}: {answer}");
    }
    assert_eq!(ana.pending(), before, "nothing queued");
}
