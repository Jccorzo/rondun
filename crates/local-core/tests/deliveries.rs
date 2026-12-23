//! Messages on their way to this machine's agents: the core on the real local store
//! (`store::Store`), against the test server. The hook's part is played by the store calls it
//! makes (`crates/cli/tests/hook.rs` runs the real one).
//!
//! Each message is given to its session's agent once, and is shown when the machine has reported
//! that: not when the server listed it, not never when an answer or a report is lost, and not
//! twice.

use api::delivery::DeliveriesAnswer;
use api::requests::{MessagePut, One};
use api::views::MessageView;
use api::{MachineId, MessageId, RepositoryId, SessionId, TeamId, Word};
use local_core::mcp::Mcp;
use local_core::net::{NetConfig, Reply, Server, http_client};
use local_core::stored::StoreLocal;
use local_core::sync::Sync;
use rules::message::MessageKind;
use rules::session::{Agent, HookEvent};
use rules::{Code, Millis, Refusal};
use serde_json::json;
use std::sync::Arc;
use store::{Event, RepositorySpec, Store, TakenMessages};
use testkit::server::{FakeServer, TestPerson, new_id};

fn now() -> Millis {
    testkit::NOW.into()
}

struct Machine {
    local: Arc<StoreLocal>,
    server: Server,
    team: TeamId,
}

impl Machine {
    async fn joined(fake: &FakeServer, person: &TestPerson, team: &TeamId, name: &str) -> Machine {
        let mut store = Store::open_in_memory().unwrap();
        let machine = store.machine_id(now()).unwrap();
        let token = fake.add_machine(person, &MachineId::new(&machine), name);
        let spec = RepositorySpec {
            root_key: "github:1001".into(),
            name: "shop".into(),
        };
        let repo = store.ensure_repository(&spec, now()).unwrap();
        let issue = store
            .add_issue(&repo.id, 42, "Fix the login page", now())
            .unwrap();
        store
            .start_join(&repo.id, team.as_str(), &[issue], now())
            .unwrap();
        let http = http_client(&NetConfig::default()).unwrap();
        let m = Machine {
            local: Arc::new(StoreLocal::new(store, now)),
            server: Server::new(http, &fake.url, Some(token)),
            team: team.clone(),
        };
        m.round().await;
        m
    }

    /// One round of the core.
    async fn round(&self) {
        Sync::new(self.local.clone(), self.server.clone())
            .round()
            .await
            .unwrap();
    }

    fn session(&self, conversation: &str, seq: i64) -> store::SessionRow {
        let event = Event {
            root_key: "github:1001".into(),
            repository_name: "shop".into(),
            agent: Word(Agent::ClaudeCode),
            external_id: conversation.into(),
            parent_id: None,
            event: Word(HookEvent::Start),
            reason: None,
            attended: None,
            at: now().0,
            seq,
            paths: vec![],
            tool_digests: vec![],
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
        let answer = self.local.with(|s, now| s.apply_event(&event, now));
        answer.unwrap().session.unwrap()
    }

    /// The team's id of the repository.
    fn shared_repo(&self, fake: &FakeServer) -> RepositoryId {
        let all = fake.repositories();
        all.into_iter().find(|r| r.1 == self.team).unwrap().0
    }

    /// Sends a notice to a session or to everyone, as this machine's person.
    async fn notice(&self, fake: &FakeServer, to: Option<&str>, body: &str) -> MessageId {
        self.send(fake, to.map(SessionId::new), None, body).await
    }

    async fn send(
        &self,
        fake: &FakeServer,
        to_session: Option<SessionId>,
        to_item: Option<api::ItemId>,
        body: &str,
    ) -> MessageId {
        let id = MessageId::new(new_id());
        let repo = self.shared_repo(fake);
        let put = MessagePut {
            kind: Word(MessageKind::Notice),
            to_item,
            to_session,
            from_session: None,
            about_item: None,
            body: body.into(),
            due_at: None,
        };
        let sent: Reply<One<MessageView>> = self
            .server
            .route(
                "message",
                &[self.team.as_str(), repo.as_str(), id.as_str()],
                None,
                Some(&put),
            )
            .await;
        assert!(matches!(sent, Reply::Done { .. }), "{sent:?}");
        id
    }

    /// What the hook does at a prompt before it prints its answer.
    fn take(&self, session: &str) -> Option<TakenMessages> {
        self.local
            .with(|s, now| s.take_messages(session, 10_000, now))
            .unwrap()
    }

    /// What it does after.
    fn printed(&self, session: &str, taken: &TakenMessages) {
        self.local
            .with(|s, now| s.messages_printed(session, &taken.messages, now))
            .unwrap();
    }

    fn give(&self, session: &str) -> String {
        let taken = self.take(session).expect("a message waits");
        self.printed(session, &taken);
        taken.text
    }
}

async fn world() -> (FakeServer, Machine, Machine) {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("Ana");
    let bob = fake.add_person("Bob");
    let team = fake.add_team(&ana);
    fake.add_member(&team, &bob, rules::people::Role::Member);
    let a = Machine::joined(&fake, &ana, &team, "ana-mac").await;
    let b = Machine::joined(&fake, &bob, &team, "bob-mac").await;
    (fake, a, b)
}

#[tokio::test]
async fn a_message_is_given_to_its_session_and_shown_once_that_is_reported() {
    let (fake, ana, bob) = world().await;
    let me = ana.session("conv-1", 1).id;
    let other = ana.session("conv-2", 2).id;
    ana.round().await;
    let id = bob.notice(&fake, Some(&me), "The tests moved.").await;
    assert_eq!(ana.take(&me), None, "the core hasn't read it yet");
    ana.round().await;
    assert_eq!(ana.take(&other), None, "it isn't for the other session");
    let text = ana.give(&me);
    assert!(text.contains("> The tests moved."), "{text}");
    assert!(text.contains("Bob") && text.contains("not from your person"));
    assert!(fake.shown_to(&id).is_empty(), "not reported yet");
    ana.round().await;
    assert_eq!(fake.shown_to(&id), [SessionId::new(&me)]);
    // Nothing more to say or ask.
    let asked = fake.count("message_deliveries");
    ana.round().await;
    ana.round().await;
    assert!(fake.count("message_deliveries") <= asked + 1);
    assert_eq!(ana.take(&me), None);
}

#[tokio::test]
async fn a_lost_answer_or_report_gives_the_message_once() {
    let (fake, ana, bob) = world().await;
    let me = ana.session("conv-1", 1).id;
    ana.round().await;
    let id = bob.notice(&fake, Some(&me), "The tests moved.").await;
    // The list is lost on its way: the round goes on, and the next one asks again.
    fake.lose_answer_once("message_deliveries");
    ana.round().await;
    assert_eq!(ana.take(&me), None);
    ana.round().await;
    ana.give(&me);
    // The report arrives and its answer is lost: reported again, given no more.
    fake.lose_answer_once("message_deliveries");
    ana.round().await;
    assert_eq!(fake.shown_to(&id), [SessionId::new(&me)]);
    ana.round().await;
    assert_eq!(ana.take(&me), None);
    let due = |m: &Machine| m.local.with(|s, now| s.reports_due(&me, now)).unwrap();
    assert!(due(&ana).is_empty());

    // The report never arrives: the server lists the message again meanwhile.
    let second = bob.notice(&fake, Some(&me), "And the docs.").await;
    ana.round().await;
    ana.give(&me);
    fake.set_reachable(false);
    let down = Sync::new(ana.local.clone(), ana.server.clone())
        .round()
        .await;
    assert!(down.is_err());
    fake.set_reachable(true);
    assert!(fake.shown_to(&second).is_empty());
    assert_eq!(due(&ana), std::slice::from_ref(&second));
    ana.round().await;
    assert_eq!(fake.shown_to(&second), [SessionId::new(&me)]);
    assert_eq!(ana.take(&me), None);
}

/// A server from before messages were delivered answers 404: everything else goes on, and the
/// messages come once it knows the route.
#[tokio::test]
async fn an_old_server_stops_nothing() {
    let (fake, ana, bob) = world().await;
    let me = ana.session("conv-1", 1).id;
    bob.notice(&fake, Some(&me), "The tests moved.").await;
    fake.refuse_once("message_deliveries", Refusal::new(Code::NotFound));
    ana.round().await;
    assert_eq!(ana.take(&me), None);
    let asked = fake.count("message_deliveries");
    ana.round().await;
    assert_eq!(
        fake.count("message_deliveries"),
        asked,
        "asked again only when something changed"
    );
    bob.notice(&fake, None, "The build is red.").await;
    ana.round().await;
    let text = ana.give(&me);
    assert!(text.contains("The tests moved.") && text.contains("The build is red."));
}

/// The agent reads the notices it may act on with `sync_board`; that counts for nothing.
#[tokio::test]
async fn the_board_has_the_sessions_notices_and_shows_none_of_them() {
    let (fake, ana, bob) = world().await;
    let me = ana.session("conv-1", 1);
    let other = ana.session("conv-2", 2);
    ana.round().await;
    let mcp = Mcp {
        api: ana.local.as_ref(),
        now,
        new_id,
        folder: None,
    };
    let (status, claimed) = mcp
        .call("sync_claim", json!({"session": me.handle, "item": "#42"}))
        .unwrap();
    assert!((200..300).contains(&status), "{claimed}");
    ana.round().await;
    let item = fake.items(&bob.shared_repo(&fake)).remove(0).0;
    bob.send(&fake, None, Some(item), "For who has #42").await;
    let mine = bob.notice(&fake, Some(&me.id), "For you").await;
    bob.notice(&fake, Some(&other.id), "For the other").await;
    bob.notice(&fake, None, "For everyone").await;
    ana.round().await;
    let reads = |handle: &str| -> Vec<String> {
        let (status, board) = mcp.call("sync_board", json!({"session": handle})).unwrap();
        assert_eq!(status, 200, "{board}");
        let notices = board["notices"].as_array().unwrap();
        let mut bodies: Vec<String> = notices
            .iter()
            .map(|n| n["body"].as_str().unwrap().to_owned())
            .collect();
        bodies.sort();
        bodies
    };
    assert_eq!(
        reads(&me.handle),
        ["For everyone", "For who has #42", "For you"]
    );
    assert_eq!(reads(&other.handle), ["For everyone", "For the other"]);
    ana.round().await;
    assert!(fake.shown_to(&mine).is_empty());
    assert!(ana.give(&me.id).contains("> For you"));
}

/// Another machine can't report for a session, nor see what waits for it.
#[tokio::test]
async fn a_machine_speaks_only_for_its_own_sessions() {
    let (fake, ana, bob) = world().await;
    let me = ana.session("conv-1", 1).id;
    ana.round().await;
    let id = bob.notice(&fake, Some(&me), "The tests moved.").await;
    let repo = bob.shared_repo(&fake);
    let answer: Reply<DeliveriesAnswer> = bob
        .server
        .route(
            "message_deliveries",
            &[bob.team.as_str(), repo.as_str()],
            None,
            Some(&json!({"shown": [{"session": me, "messages": [id]}]})),
        )
        .await;
    let Reply::Done { answer, .. } = answer else {
        panic!("{answer:?}")
    };
    assert!(answer.sessions.iter().all(|s| s.session.as_str() != me));
    assert!(fake.shown_to(&id).is_empty());
}
