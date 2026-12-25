//! A message to a session that is over: the core on the real local store (`store::Store`),
//! against the test server, which answers as the team server in production does. The hook's part
//! is played by the store calls it makes.
//!
//! A message to a session that was replaced goes to the one that goes on with its work, once, and
//! says for whom it was, however the session was replaced and whenever the message was sent.
//! Where no session goes on with the work, its sender is told that it didn't arrive, and when it is
//! heard later, that too. Of a session of another machine it is told no more than is known.
//!
//! `old_sender` is a rondun from before this: it writes to the session it knows, and never looks
//! again.

use api::requests::{MessagePut, One, SessionLinkAnswer, SessionLinkPut, TakeoverOffer};
use api::views::{MessageView, TakeoverView};
use api::{MachineId, MessageId, SessionId, TeamId, Word};
use local_core::mcp::Mcp;
use local_core::net::{NetConfig, Reply, Server, http_client};
use local_core::stored::StoreLocal;
use local_core::sync::Sync;
use rules::Millis;
use rules::message::{GIVING_FOR, MessageKind, OWN_MACHINE_FIRST};
use rules::session::{Agent, HookEvent, PauseReason};
use rules::session_link::LinkState;
use rules::takeover::TakeoverReason;
use serde_json::{Value, json};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use store::{Event, RepositorySpec, SessionRow, Store, TakenMessages};
use testkit::server::{FakeServer, TestPerson, new_id};

thread_local! {
    /// The machines' clock. A test and all that it starts run on a thread of its own, so each test
    /// has its own clock, also when several run in one process.
    static CLOCK: Cell<i64> = const { Cell::new(0) };
}
static SEQ: AtomicI64 = AtomicI64::new(1);

fn now() -> Millis {
    Millis(CLOCK.get())
}

struct Machine {
    local: Arc<StoreLocal>,
    server: Server,
    team: TeamId,
    repo: String,
}

struct World {
    fake: FakeServer,
    person: TestPerson,
    /// Ana's Mac, where the session `old` works on #42 and `other` works beside it.
    ana: Machine,
    old: SessionRow,
    other: SessionRow,
}

/// What a hook of Claude Code tells the core.
fn hook_event(conversation: &str, event: HookEvent) -> Event {
    // Claude Code shows its agent nothing of what a hook says at a turn's or a session's end.
    let heard = matches!(event, HookEvent::Start | HookEvent::Prompt);
    Event {
        root_key: "github:1001".into(),
        repository_name: "shop".into(),
        agent: Word(Agent::ClaudeCode),
        external_id: conversation.into(),
        parent_id: None,
        event: Word(event),
        reason: (event == HookEvent::TurnFailed).then_some(Word(PauseReason::RateLimit)),
        attended: None,
        at: now().0,
        seq: SEQ.fetch_add(1, Ordering::SeqCst),
        paths: vec![],
        tool_digests: vec![],
        title: None,
        repeat_key: None,
        ran_shell: false,
        carries_context: heard,
        takes_waiting: heard,
        transcript_path: None,
        prompt: None,
        folder: None,
        limit_resets_at: None,
        tool: None,
    }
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
        let repo = store.ensure_repository(&spec, now()).unwrap().id;
        let issue = store
            .add_issue(&repo, 42, "Fix the login page", now())
            .unwrap();
        store
            .start_join(&repo, team.as_str(), &[issue], now())
            .unwrap();
        let http = http_client(&NetConfig::default()).unwrap();
        let m = Machine {
            local: Arc::new(StoreLocal::new(store, now)),
            server: Server::new(http, &fake.url, Some(token)),
            team: team.clone(),
            repo,
        };
        m.round().await;
        m
    }

    async fn round(&self) {
        Sync::new(self.local.clone(), self.server.clone())
            .round()
            .await
            .unwrap();
    }

    fn event(&self, conversation: &str, event: HookEvent) -> store::EventAnswer {
        let event = hook_event(conversation, event);
        self.local
            .with(|s, now| s.apply_event(&event, now))
            .unwrap()
    }

    fn start(&self, conversation: &str) -> SessionRow {
        self.event(conversation, HookEvent::Start).session.unwrap()
    }

    /// The agent's program opens the conversation again, and all that its agent is told then.
    async fn opens_again(&self, conversation: &str) -> String {
        let answer = self.event(conversation, HookEvent::Start);
        answer.context.unwrap_or_default() + &self.listens(conversation).await
    }

    /// Its agent stops at a usage limit: a teammate may take its work over.
    async fn stops(&self, conversation: &str) {
        self.event(conversation, HookEvent::TurnFailed);
        self.round().await;
    }

    /// All that a conversation's agent is told at its next prompt.
    fn hears(&self, conversation: &str) -> String {
        let (session, mut text, taken) = self.takes(conversation);
        if let Some(taken) = taken {
            self.notes(&session, &taken);
            text.push('\n');
            text.push_str(&taken.text);
        }
        text
    }

    /// The first half of [`Machine::hears`]: the hook has taken what waits, and hasn't printed it.
    fn takes(&self, conversation: &str) -> (String, String, Option<TakenMessages>) {
        let answer = self.event(conversation, HookEvent::Prompt);
        let session = answer.session.unwrap().id;
        let taken = self
            .local
            .with(|s, now| s.take_messages(&session, 10_000, now))
            .unwrap();
        (session, answer.context.unwrap_or_default(), taken)
    }

    /// The second half: the hook printed it, and notes that.
    fn notes(&self, session: &str, taken: &TakenMessages) {
        self.local
            .with(|s, now| s.messages_printed(session, taken, now))
            .unwrap();
    }

    /// A hook takes what waits, `body` too, and is stopped before it prints.
    fn hook_is_stopped(&self, conversation: &str, body: &str) {
        let (_, _, taken) = self.takes(conversation);
        let text = taken.expect("something waits").text;
        assert_eq!(times(&text, body), 1, "{text}");
    }

    fn call(&self, tool: &str, input: Value) -> (u16, Value) {
        let mcp = Mcp {
            api: self.local.as_ref(),
            now,
            new_id,
            folder: None,
        };
        mcp.call(tool, input).unwrap()
    }

    fn notice(&self, from: &SessionRow, to: &str, body: &str) -> (u16, Value) {
        self.call(
            "sync_message",
            json!({"session": from.handle, "kind": "notice", "to_session": to, "body": body}),
        )
    }

    fn question(&self, from: &SessionRow, to: &str, body: &str) -> (u16, Value) {
        self.call(
            "sync_message",
            json!({"session": from.handle, "kind": "question", "to_session": to, "body": body,
                "due_in_minutes": 60}),
        )
    }

    fn shared_repo(&self, fake: &FakeServer) -> String {
        let all = fake.repositories();
        let r = all.into_iter().find(|r| r.1 == self.team).unwrap();
        r.0.as_str().to_owned()
    }

    /// `rondun continue #42` on this machine: the new session accepts in its start hook.
    async fn takes_over(
        &self,
        fake: &FakeServer,
        old: &SessionRow,
        conversation: &str,
    ) -> SessionRow {
        self.round().await;
        let item = self
            .local
            .with(|s, now| s.team_item(&self.repo, "#42", now))
            .unwrap();
        let shared = self
            .local
            .with(|s, now| s.shared_id(&self.repo, &item.id, now))
            .unwrap()
            .unwrap();
        let id = new_id();
        let offer = TakeoverOffer {
            item: api::ItemId::new(shared),
            reason: Word(TakeoverReason::Person),
        };
        let repo = self.shared_repo(fake);
        let made: Reply<One<TakeoverView>> = self
            .server
            .route(
                "takeover_offer",
                &[self.team.as_str(), &repo, &id],
                None,
                Some(&offer),
            )
            .await;
        let Reply::Done { answer, .. } = made else {
            panic!("{made:?}")
        };
        assert_eq!(answer.view.from_session.as_str(), old.id);
        let new = self.start(conversation);
        self.local
            .with(|s, now| {
                s.record_team_offer(
                    &id,
                    &item.id,
                    &old.id,
                    TakeoverReason::Person,
                    now + Millis::minutes(15),
                    now,
                )?;
                s.accept_takeover(&id, &new.id, None, now)
            })
            .unwrap();
        self.round().await;
        new
    }

    /// A rondun from before this writes to `to`.
    async fn old_sender(
        &self,
        fake: &FakeServer,
        kind: MessageKind,
        to: &SessionRow,
        body: &str,
    ) -> MessageId {
        let id = MessageId::new(new_id());
        let put = MessagePut {
            kind: Word(kind),
            to_item: None,
            to_session: Some(SessionId::new(&to.id)),
            from_session: None,
            about_item: None,
            body: body.into(),
            due_at: (kind == MessageKind::Question).then(|| (now() + Millis::HOUR).into()),
        };
        let repo = self.shared_repo(fake);
        let sent: Reply<One<MessageView>> = self
            .server
            .route(
                "message",
                &[self.team.as_str(), &repo, id.as_str()],
                None,
                Some(&put),
            )
            .await;
        assert!(matches!(sent, Reply::Done { .. }), "{sent:?}");
        id
    }

    /// Its core works for a while, and all that a conversation's agent is told meanwhile.
    async fn listens(&self, conversation: &str) -> String {
        let mut all = String::new();
        for _ in 0..4 {
            self.round().await;
            all.push_str(&self.hears(conversation));
            all.push('\n');
        }
        all
    }

    /// How many writes of this machine the team refused.
    fn refused(&self) -> usize {
        let row = |seq| self.local.with(|s, now| s.outbox_row(seq, now)).ok();
        let refused = rules::repository::UploadState::Refused;
        (1..500)
            .filter_map(row)
            .filter(|r| r.upload == refused)
            .count()
    }

    /// The word this machine's board has for the message with exactly these words, not for one that
    /// passes it on.
    fn word(&self, body: &str) -> String {
        let board = self
            .local
            .with(|s, now| s.board(&self.repo, rules::actions::Surface::Command, now))
            .unwrap();
        let of = |list: &[MessageView]| {
            let found = list.iter().find(|m| m.body == body);
            found.map(|m| m.word.as_str().to_owned())
        };
        of(&board.notices)
            .or_else(|| of(&board.questions))
            .unwrap_or_else(|| panic!("{body} isn't on the board"))
    }
}

async fn world() -> World {
    let fake = FakeServer::start().await;
    CLOCK.set(fake.clock.now().0);
    let person = fake.add_person("Ana");
    let team = fake.add_team(&person);
    let ana = Machine::joined(&fake, &person, &team, "ana-mac").await;
    let old = ana.start("old");
    let (status, claimed) = ana.call("sync_claim", json!({"session": old.handle, "item": "#42"}));
    assert!((200..300).contains(&status), "{claimed}");
    let other = ana.start("other");
    ana.round().await;
    World {
        fake,
        person,
        ana,
        old,
        other,
    }
}

impl World {
    async fn bob(&self) -> Machine {
        self.teammate("Bob").await
    }

    async fn teammate(&self, name: &str) -> Machine {
        let person = self.fake.add_person(name);
        let team = &self.ana.team;
        self.fake
            .add_member(team, &person, rules::people::Role::Member);
        Machine::joined(&self.fake, &person, team, &format!("{name}-mac")).await
    }

    /// Another machine of Ana's.
    async fn anas_desktop(&self) -> Machine {
        Machine::joined(&self.fake, &self.person, &self.ana.team, "ana-desktop").await
    }

    /// Time passes for the server and the machines.
    fn later(&self, by: Millis) {
        self.fake.clock.advance(by);
        CLOCK.set(self.fake.clock.now().0);
    }
}

fn times(text: &str, words: &str) -> usize {
    text.matches(words).count()
}

/// The new session hears `body` once, with the old one's handle, and never again.
async fn heard_once(m: &Machine, conversation: &str, old: &SessionRow, body: &str) -> String {
    m.round().await;
    m.round().await;
    let text = m.hears(conversation);
    assert_eq!(times(&text, body), 1, "{text}");
    assert!(text.contains(&old.handle), "for whom it was: {text}");
    for _ in 0..3 {
        m.round().await;
        let again = m.hears(conversation);
        assert_eq!(times(&again, body), 0, "{again}");
    }
    text
}

#[tokio::test]
async fn a_notice_to_a_session_continued_here_goes_to_the_new_one() {
    let w = world().await;
    w.ana.takes_over(&w.fake, &w.old, "new").await;
    let (status, answer) = w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    assert_eq!(status, 202, "{answer}");
    let told = answer["message"].as_str().unwrap_or_default();
    assert!(told.contains(&w.old.handle), "{answer}");
    heard_once(&w.ana, "new", &w.old, "The tests moved.").await;
}

#[tokio::test]
async fn a_notice_sent_before_its_session_was_continued_here_goes_to_the_new_one() {
    let w = world().await;
    let (status, _) = w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    assert_eq!(status, 202);
    w.ana.round().await;
    w.ana.takes_over(&w.fake, &w.old, "new").await;
    heard_once(&w.ana, "new", &w.old, "The tests moved.").await;
}

#[tokio::test]
async fn a_notice_to_a_session_continued_on_another_machine_goes_there() {
    let w = world().await;
    let bob = w.bob().await;
    let (_, _) = w.ana.notice(&w.other, &w.old.handle, "Before.");
    w.ana.round().await;
    w.ana.stops("old").await;
    let new = bob.takes_over(&w.fake, &w.old, "new").await;
    w.ana.round().await;
    let (status, answer) = w.ana.notice(&w.other, &w.old.handle, "After.");
    assert_eq!(status, 202, "{answer}");
    w.ana.round().await;
    bob.round().await;
    let text = heard_once(&bob, "new", &w.old, "After.").await;
    assert_eq!(times(&text, "Before."), 1, "{text}");
    // The sender knows where it went.
    let told = w.ana.hears("other");
    assert!(
        told.contains("Before.") && told.contains(&new.handle),
        "{told}"
    );
}

/// The line of three: the message goes to the last one only.
#[tokio::test]
async fn a_notice_follows_every_takeover() {
    let w = world().await;
    let bob = w.bob().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.stops("old").await;
    let second = bob.takes_over(&w.fake, &w.old, "second").await;
    bob.stops("second").await;
    w.ana.takes_over(&w.fake, &second, "third").await;
    // The machine of the second doesn't look.
    w.later(OWN_MACHINE_FIRST);
    heard_once(&w.ana, "third", &w.old, "The tests moved.").await;
    bob.round().await;
}

#[tokio::test]
async fn a_question_to_a_replaced_session_is_answered_by_the_new_one() {
    let w = world().await;
    let bob = w.bob().await;
    w.ana.question(&w.other, &w.old.handle, "Which port?");
    w.ana.round().await;
    w.ana.stops("old").await;
    let new = bob.takes_over(&w.fake, &w.old, "new").await;
    w.ana.round().await;
    let text = heard_once(&bob, "new", &w.old, "Which port?").await;
    // The question stays the one it is: its id is in the text, and its asker hears the answer.
    let board = w
        .ana
        .local
        .with(|s, now| s.board(&w.ana.repo, rules::actions::Surface::Command, now))
        .unwrap();
    let id = board.questions[0].id.as_str().to_owned();
    assert!(text.contains(&id), "{text}");
    assert_eq!(w.ana.word("Which port?"), "passed_on");
    let (status, answer) = bob.call(
        "sync_answer",
        json!({"session": new.handle, "message": id, "answer": "8080."}),
    );
    assert_eq!(status, 202, "{answer}");
    bob.round().await;
    w.ana.round().await;
    assert!(w.ana.hears("other").contains("8080."));

    // Asked afterwards, it is a question to the new session.
    let (status, answer) = w.ana.question(&w.other, &w.old.handle, "And the host?");
    assert_eq!(status, 202, "{answer}");
    w.ana.round().await;
    heard_once(&bob, "new", &w.old, "And the host?").await;
}

#[tokio::test]
async fn a_message_to_a_session_that_ended_is_refused_or_its_sender_told() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.question(&w.other, &w.old.handle, "Which port?");
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    w.ana.round().await;
    // Its tool may open it again.
    assert_eq!(w.ana.word("The tests moved."), "sent");
    assert!(!w.ana.hears("other").contains("didn't arrive"));
    w.later(rules::message::COMES_BACK);
    w.ana.round().await;
    let told = w.ana.hears("other");
    assert_eq!(times(&told, "The tests moved."), 1, "{told}");
    assert_eq!(times(&told, "Which port?"), 1, "{told}");
    assert_eq!(times(&told, "didn't arrive"), 1, "{told}");
    assert_eq!(times(&told, "has no answer"), 1, "{told}");
    assert_eq!(w.ana.word("The tests moved."), "undeliverable");
    assert_eq!(w.ana.word("Which port?"), "undeliverable");
    assert_eq!(
        times(&w.ana.listens("other").await, "Your "),
        0,
        "told once"
    );

    let (status, answer) = w.ana.notice(&w.other, &w.old.handle, "And the docs.");
    assert_eq!(status, 409, "{answer}");
    let why = answer["error"]["message"].as_str().unwrap();
    assert!(why.contains(&w.old.handle), "{why}");
}

/// The agent's own program opens a conversation again that had ended: a new session, with
/// another id.
#[tokio::test]
async fn a_message_to_a_conversation_that_was_opened_again_goes_to_it() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "Before.");
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    let again = w.ana.start("old");
    assert_ne!(again.id, w.old.id);
    w.ana.round().await;
    let (status, answer) = w.ana.notice(&w.other, &w.old.handle, "After.");
    assert_eq!(status, 202, "{answer}");
    w.ana.round().await;
    let text = heard_once(&w.ana, "old", &w.old, "After.").await;
    assert_eq!(times(&text, "Before."), 1, "{text}");
}

#[tokio::test]
async fn the_sender_hears_that_a_quiet_session_heard_nothing() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.later(Millis::HOUR);
    w.ana.round().await;
    assert_eq!(w.ana.word("The tests moved."), "sent");
    assert!(!w.ana.hears("other").contains("The tests moved."));
    w.later(Millis::DAY);
    w.ana.round().await;
    let told = w.ana.hears("other");
    assert_eq!(times(&told, "The tests moved."), 1, "{told}");
    assert_eq!(times(&told, "didn't arrive"), 1, "{told}");
    // It comes back after all, and hears it.
    assert!(w.ana.hears("old").contains("The tests moved."));
    let told = w.ana.listens("other").await;
    assert_eq!(times(&told, "The tests moved."), 1, "{told}");
    assert_eq!(times(&told, "was heard after all"), 1, "{told}");
}

/// Its sender knows already that a notice didn't arrive, and the person opens the conversation
/// again: the sender is told where it goes.
#[tokio::test]
async fn the_sender_is_told_that_a_notice_goes_on_after_all() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.question(&w.other, &w.old.handle, "Which port?");
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    w.ana.round().await;
    w.later(Millis::minutes(30));
    let told = w.ana.listens("other").await;
    assert_eq!(times(&told, "didn't arrive"), 1, "{told}");
    w.later(Millis::minutes(30));
    let again = w.ana.start("old");
    let heard = w.ana.listens("old").await;
    assert_eq!(times(&heard, "The tests moved."), 1, "{heard}");
    assert_eq!(times(&heard, "Which port?"), 1, "{heard}");
    let told = w.ana.listens("other").await;
    let goes = format!("goes to {}", again.handle);
    assert_eq!(times(&told, &goes), 2, "{told}");
    assert_eq!(times(&told, "Your "), 2, "{told}");
    assert_eq!(w.ana.word("The tests moved."), "shown");
}

// ---- Only its own machine knows that a conversation was opened again ----

/// A sender on another machine sees the session it wrote to closed: it is told no more than that,
/// may write again, and hears when the conversation heard it.
#[tokio::test]
async fn a_sender_elsewhere_is_not_told_that_nobody_goes_on() {
    let w = world().await;
    let cid = w.teammate("Cid").await;
    let asks = cid.start("asks");
    cid.round().await;
    cid.notice(&asks, &w.old.handle, "The tests moved.");
    cid.round().await;
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    w.ana.round().await;
    // Opened again, and its person writes nothing for half an hour.
    w.later(Millis::minutes(1));
    let again = w.ana.start("old");
    assert_ne!(again.id, w.old.id);
    w.ana.round().await;
    cid.round().await;
    w.later(Millis::minutes(29));
    w.ana.round().await;
    let told = cid.listens("asks").await;
    assert_eq!(times(&told, "wasn't heard yet"), 1, "{told}");
    let (status, answer) = cid.notice(&asks, &w.old.handle, "And the docs.");
    assert_eq!(status, 202, "{answer}");
    let waits = answer["message"].as_str().unwrap_or_default();
    assert!(waits.contains("may still hear"), "{answer}");
    cid.round().await;
    for text in [&told, waits] {
        assert_eq!(times(text, "didn't arrive"), 0, "{text}");
        assert_eq!(times(text, "no other session"), 0, "{text}");
    }

    let heard = w.ana.listens("old").await;
    assert_eq!(times(&heard, "The tests moved."), 1, "{heard}");
    assert_eq!(times(&heard, "And the docs."), 1, "{heard}");
    let told = cid.listens("asks").await;
    assert_eq!(times(&told, "was heard after all"), 1, "{told}");
    assert_eq!(times(&told, "Your "), 1, "{told}");
}

/// Taken over by a teammate, or on another machine of the same person, whose conversation is then
/// closed and opened again. Written to the first session from the web, from a third machine and
/// from the first one's own.
#[tokio::test]
async fn a_notice_reaches_the_conversation_that_took_over_and_was_opened_again() {
    for teammate in [true, false] {
        let w = world().await;
        let (cid, web) = (w.teammate("Cid").await, w.teammate("Dan").await);
        let bob = if teammate {
            w.bob().await
        } else {
            w.anas_desktop().await
        };
        let asks = cid.start("asks");
        cid.round().await;
        web.old_sender(&w.fake, MessageKind::Notice, &w.old, "Before.")
            .await;
        w.ana.stops("old").await;
        bob.takes_over(&w.fake, &w.old, "new").await;
        bob.event("new", HookEvent::End);
        let again = bob.start("new");
        bob.round().await;
        cid.round().await;
        web.old_sender(&w.fake, MessageKind::Notice, &w.old, "From the web.")
            .await;
        for (m, from, body) in [(&cid, &asks, "From Cid."), (&w.ana, &w.other, "From Ana.")] {
            m.round().await;
            let (status, answer) = m.notice(from, &w.old.handle, body);
            assert_eq!(status, 202, "{answer}");
            assert!(!answer.to_string().contains("no other session"), "{answer}");
            m.round().await;
        }
        let bodies = ["Before.", "From the web.", "From Cid.", "From Ana."];
        let mut heard = String::new();
        for _ in 0..3 {
            w.ana.round().await;
            cid.round().await;
            heard += &bob.listens("new").await;
        }
        for body in bodies {
            assert_eq!(times(&heard, &format!("> {body}")), 1, "{heard}");
        }
        assert_eq!(bob.start("new").id, again.id);
        // Nobody is told anything else, and the board says that it was heard.
        w.later(Millis::minutes(20));
        let told = cid.listens("asks").await + &w.ana.listens("other").await;
        assert_eq!(times(&told, "didn't arrive"), 0, "{told}");
        assert_eq!(times(&told, "wasn't heard"), 0, "{told}");
        for body in ["Before.", "From the web."] {
            assert_eq!(w.ana.word(body), "shown", "{body}");
        }
    }
}

/// The conversation that was opened again is taken over in its turn, and that one too: a message
/// goes the whole way, though no machine knows all of it, and an open question to every one.
#[tokio::test]
async fn a_message_goes_on_from_a_conversation_that_was_opened_again() {
    let w = world().await;
    let (bob, web) = (w.bob().await, w.teammate("Dan").await);
    let desktop = w.anas_desktop().await;
    w.ana.stops("old").await;
    let second = bob.takes_over(&w.fake, &w.old, "second").await;
    bob.event("second", HookEvent::End);
    let again = bob.start("second");
    let claim = json!({"session": again.handle, "item": "#42"});
    let (status, claimed) = bob.call("sync_claim", claim);
    assert!((200..300).contains(&status), "{claimed}");
    bob.stops("second").await;
    let third = w.ana.takes_over(&w.fake, &again, "third").await;
    web.old_sender(&w.fake, MessageKind::Notice, &w.old, "First.")
        .await;
    web.old_sender(&w.fake, MessageKind::Question, &w.old, "Which port?")
        .await;
    let mut heard = String::new();
    for _ in 0..3 {
        w.ana.round().await;
        bob.round().await;
        heard += &w.ana.listens("third").await;
    }
    assert_eq!(times(&heard, "> First."), 1, "{heard}");
    assert_eq!(times(&heard, "> Which port?"), 1, "{heard}");

    // Its own machine follows this one from `second`, and then sees it come back with `third`.
    let (status, answer) = w.ana.notice(&w.other, &second.handle, "Second.");
    assert_eq!(status, 202, "{answer}");
    web.old_sender(&w.fake, MessageKind::Notice, &w.old, "Third.")
        .await;
    w.ana.stops("third").await;
    desktop.takes_over(&w.fake, &third, "fourth").await;
    let mut heard = String::new();
    for _ in 0..4 {
        bob.round().await;
        w.ana.round().await;
        heard += &desktop.listens("fourth").await;
        w.later(OWN_MACHINE_FIRST);
    }
    assert_eq!(times(&heard, "> First."), 0, "{heard}");
    for body in ["> Second.", "> Third.", "> Which port?"] {
        assert_eq!(times(&heard, body), 1, "{body} {heard}");
    }
}

#[tokio::test]
async fn a_notice_that_was_heard_goes_nowhere_else() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.round().await;
    assert!(w.ana.hears("old").contains("The tests moved."));
    w.ana.round().await;
    w.ana.round().await;
    assert_eq!(w.ana.word("The tests moved."), "shown");
    let bob = w.bob().await;
    w.ana.stops("old").await;
    bob.takes_over(&w.fake, &w.old, "new").await;
    w.ana.round().await;
    bob.round().await;
    assert!(!bob.hears("new").contains("The tests moved."));
    assert!(!w.ana.hears("other").contains("The tests moved."));
}

/// The message comes from a rondun from before this: the machine of the new session gives it to
/// it, when its person may read it.
#[tokio::test]
async fn a_message_from_an_older_rondun_goes_to_the_new_session() {
    let w = world().await;
    let bob = w.bob().await;
    let before = bob
        .old_sender(&w.fake, MessageKind::Notice, &w.old, "Before.")
        .await;
    w.ana.takes_over(&w.fake, &w.old, "new").await;
    bob.old_sender(&w.fake, MessageKind::Notice, &w.old, "After.")
        .await;
    bob.old_sender(&w.fake, MessageKind::Question, &w.old, "Which port?")
        .await;
    let text = heard_once(&w.ana, "new", &w.old, "After.").await;
    assert_eq!(times(&text, "Before."), 1, "{text}");
    assert_eq!(times(&text, "Which port?"), 1, "{text}");
    assert!(!text.contains("undeliverable"), "it is delivered: {text}");
    // And the older one reads that it was shown.
    assert!(!w.fake.shown_to(&before).is_empty());
}

/// Both sides know of the new session: the sender's machine passes the message on, and the new
/// session's machine gives it what it finds. It is heard once.
#[tokio::test]
async fn both_sides_together_give_it_once() {
    let w = world().await;
    let bob = w.bob().await;
    let asks = bob.start("bob");
    bob.round().await;
    // Bob writes to a session of another machine, by the handle on the board.
    let (status, answer) = bob.notice(&asks, &w.old.handle, "The tests moved.");
    assert_eq!(status, 202, "{answer}");
    bob.round().await;
    let new = w.ana.start("new");
    w.ana.round().await;
    assert_ne!(new.id, w.old.id);
    w.ana.takes_over(&w.fake, &w.old, "new").await;
    // The new session hears it before the sender's machine looks again.
    let first = w.ana.hears("new");
    bob.round().await;
    bob.round().await;
    w.ana.round().await;
    w.ana.round().await;
    let second = w.ana.hears("new");
    w.ana.round().await;
    let third = w.ana.hears("new");
    let all = format!("{first}\n{second}\n{third}");
    assert_eq!(times(&all, "The tests moved."), 1, "{all}");
    assert!(all.contains(&w.old.handle), "{all}");
}

/// What was listed for the old session and never given goes along: also the answer to a question
/// of its own.
#[tokio::test]
async fn an_answer_that_waited_for_the_old_session_goes_to_the_new_one() {
    let w = world().await;
    w.ana
        .question(&w.old, &w.other.handle, "May I drop the cookie?");
    w.ana.round().await;
    w.ana.round().await;
    let asked = w.ana.hears("other");
    let id = asked.split_whitespace().skip_while(|t| *t != "question");
    let id = id.skip(1).find(|t| api::is_uuid(t)).expect("its id");
    let (status, answer) = w.ana.call(
        "sync_answer",
        json!({"session": w.other.handle, "message": id, "answer": "Yes, drop it."}),
    );
    assert_eq!(status, 202, "{answer}");
    w.ana.round().await;
    w.ana.takes_over(&w.fake, &w.old, "new").await;
    let text = heard_once(&w.ana, "new", &w.old, "Yes, drop it.").await;
    assert!(text.contains("May I drop the cookie?"), "{text}");
}

/// Who sent the message takes the work over itself: it isn't told its own words, and can't write
/// to the session it replaced.
#[tokio::test]
async fn a_sender_that_goes_on_with_the_work_itself_hears_nothing_of_its_own() {
    let w = world().await;
    w.ana
        .notice(&w.other, &w.old.handle, "I need the login page.");
    w.ana.round().await;
    let me = w.ana.takes_over(&w.fake, &w.old, "other").await;
    assert_eq!(me.id, w.other.id);
    w.ana.round().await;
    w.ana.round().await;
    let told = w.ana.hears("other");
    assert_eq!(times(&told, "I need the login page."), 0, "{told}");
    let (status, answer) = w.ana.notice(&w.other, &w.old.handle, "Hello?");
    assert_eq!(status, 409, "{answer}");
    let why = answer["error"]["message"].as_str().unwrap();
    assert!(why.contains("yourself"), "{why}");
}

/// Its conversation was closed and opened again before that, or wrote to itself: its own words
/// don't come back to it as another one's, also when another machine passes them on.
#[tokio::test]
async fn a_conversation_never_hears_its_own_words_from_a_session_it_goes_on_with() {
    for case in ["took over", "took over from a teammate", "wrote to itself"] {
        let w = world().await;
        let bob = w.bob().await;
        let mut to = w.old.clone();
        if case == "took over from a teammate" {
            w.ana.stops("old").await;
            to = bob.takes_over(&w.fake, &w.old, "second").await;
            w.ana.round().await;
        }
        if case == "wrote to itself" {
            to = w.other.clone();
        }
        let (status, answer) = w.ana.notice(&w.other, &to.handle, "The tests moved.");
        assert_eq!(status, 202, "{case}: {answer}");
        w.ana.round().await;
        w.ana.event("other", HookEvent::End);
        let mut all = w.ana.opens_again("other").await;
        if to.id != w.other.id {
            if case == "took over from a teammate" {
                bob.stops("second").await;
            }
            w.ana.takes_over(&w.fake, &to, "other").await;
        }
        for _ in 0..3 {
            bob.round().await;
            all += &w.ana.listens("other").await;
            w.later(OWN_MACHINE_FIRST);
        }
        assert_eq!(times(&all, "The tests moved."), 0, "{case}: {all}");
    }
}

/// The network fails while the message is passed on: it is heard once all the same.
#[tokio::test]
async fn a_lost_answer_passes_a_message_on_once() {
    let w = world().await;
    let bob = w.bob().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.stops("old").await;
    bob.takes_over(&w.fake, &w.old, "new").await;
    // First the state of the old one can't be read, then the answer to the new one is lost.
    w.fake.lose_answer_once("message_withdraw");
    w.ana.round().await;
    w.fake.lose_answer_once("message");
    let sync = Sync::new(w.ana.local.clone(), w.ana.server.clone());
    assert!(sync.round().await.is_err());
    w.ana.round().await;
    w.ana.round().await;
    heard_once(&bob, "new", &w.old, "The tests moved.").await;
    assert_eq!(times(&w.ana.hears("other"), "The tests moved."), 1);
}

/// The team refuses the notice that passes the message on: its sender is told.
#[tokio::test]
async fn the_sender_hears_that_the_team_refused_to_pass_it_on() {
    let w = world().await;
    let bob = w.bob().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.stops("old").await;
    bob.takes_over(&w.fake, &w.old, "new").await;
    w.fake
        .refuse_once("message", rules::Refusal::new(rules::Code::NotFound));
    w.ana.round().await;
    let told = w.ana.hears("other");
    assert!(told.contains("didn't arrive"), "{told}");
}

/// The takeovers can't be read: the copy that shows the old session closed isn't saved without
/// them, so nobody is told that the message didn't arrive.
#[tokio::test]
async fn a_takeover_that_cannot_be_read_yet_is_read_before_anything_is_decided() {
    let w = world().await;
    let bob = w.bob().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.stops("old").await;
    bob.takes_over(&w.fake, &w.old, "new").await;
    w.fake.lose_answer_once("takeover_read");
    let sync = Sync::new(w.ana.local.clone(), w.ana.server.clone());
    assert!(sync.round().await.is_err());
    assert!(!w.ana.hears("other").contains("didn't arrive"));
    w.ana.round().await;
    heard_once(&bob, "new", &w.old, "The tests moved.").await;
}

// ---- Heard once, however many sessions go on with the work ----

/// The session that replaced the old one heard it, and is continued itself.
#[tokio::test]
async fn a_notice_that_the_new_session_heard_is_not_given_to_the_one_after_it() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    let second = w.ana.takes_over(&w.fake, &w.old, "second").await;
    assert_eq!(times(&w.ana.listens("second").await, "The tests moved."), 1);
    let third = w.ana.takes_over(&w.fake, &second, "third").await;
    let all = w.ana.listens("third").await;
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
    assert_eq!(w.ana.word("The tests moved."), "shown");
    // And once more, by the agent's own program: the conversation is closed and opened again.
    w.ana.event("third", HookEvent::End);
    let again = w.ana.start("third");
    assert_ne!(again.id, third.id);
    let all = w.ana.listens("third").await;
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
}

/// The new session heard it, and its person closes the same conversation and opens it again.
#[tokio::test]
async fn a_notice_that_was_heard_is_not_given_again_when_the_conversation_is_opened_again() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.takes_over(&w.fake, &w.old, "new").await;
    assert_eq!(times(&w.ana.listens("new").await, "The tests moved."), 1);
    w.ana.event("new", HookEvent::End);
    w.ana.start("new");
    let all = w.ana.listens("new").await;
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
}

/// A teammate's session heard it, and the work is taken back: only the team server knows it.
#[tokio::test]
async fn a_notice_that_a_teammates_session_heard_is_not_given_when_the_work_comes_back() {
    for from_before in [false, true] {
        let w = world().await;
        let bob = w.bob().await;
        if from_before {
            bob.old_sender(&w.fake, MessageKind::Notice, &w.old, "The tests moved.")
                .await;
        } else {
            w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
        }
        w.ana.round().await;
        w.ana.stops("old").await;
        let second = bob.takes_over(&w.fake, &w.old, "second").await;
        w.ana.round().await;
        assert_eq!(times(&bob.listens("second").await, "The tests moved."), 1);
        bob.stops("second").await;
        w.ana.round().await;
        w.ana.takes_over(&w.fake, &second, "third").await;
        let all = w.ana.listens("third").await;
        assert_eq!(times(&all, "The tests moved."), 0, "{all}");
    }
}

/// The old session's machine doesn't know of the takeover yet, and its hook gives the notice it had
/// fetched. The new one's machine leaves it a while to say so.
#[tokio::test]
async fn a_notice_heard_right_after_the_takeover_is_not_given_again() {
    let w = world().await;
    let (desktop, web) = (w.anas_desktop().await, w.teammate("Dan").await);
    web.old_sender(&w.fake, MessageKind::Notice, &w.old, "The tests moved.")
        .await;
    w.ana.round().await;
    desktop.takes_over(&w.fake, &w.old, "new").await;
    let all = desktop.listens("new").await;
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
    assert_eq!(times(&w.ana.hears("old"), "The tests moved."), 1);
    w.ana.round().await;
    w.later(OWN_MACHINE_FIRST);
    let all = desktop.listens("new").await;
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
}

/// The one in between ran on another machine of the same person, and the sender runs a rondun from
/// before this: no other machine passes the message on.
#[tokio::test]
async fn a_notice_heard_on_the_persons_other_machine_is_not_given_when_the_work_comes_back() {
    let w = world().await;
    let bob = w.bob().await;
    let desktop = w.anas_desktop().await;
    bob.old_sender(&w.fake, MessageKind::Notice, &w.old, "The tests moved.")
        .await;
    // The machine of the old session doesn't look: the one of the new one sees to it.
    let second = desktop.takes_over(&w.fake, &w.old, "second").await;
    w.later(OWN_MACHINE_FIRST);
    let text = desktop.listens("second").await;
    assert_eq!(times(&text, "The tests moved."), 1, "{text}");
    assert!(text.contains(&w.old.handle), "for whom it was: {text}");
    desktop.round().await;
    w.ana.round().await;
    w.ana.takes_over(&w.fake, &second, "third").await;
    let all = w.ana.listens("third").await;
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
}

// ---- While a hook is giving it ----

/// How the work goes on while a hook of the old session has the message to print.
#[derive(Clone, Copy, Debug, PartialEq)]
enum GoesOn {
    OpenedAgain,
    ContinuedHere,
    ByATeammate,
}

impl GoesOn {
    const ALL: [GoesOn; 3] = [
        GoesOn::OpenedAgain,
        GoesOn::ContinuedHere,
        GoesOn::ByATeammate,
    ];

    /// The machine and the conversation that go on with the work of `old`.
    async fn now<'a>(self, w: &'a World, bob: &'a Machine) -> (&'a Machine, &'static str) {
        match self {
            GoesOn::OpenedAgain => {
                w.ana.event("old", HookEvent::End);
                w.ana.start("old");
                (&w.ana, "old")
            }
            GoesOn::ContinuedHere => {
                w.ana.takes_over(&w.fake, &w.old, "new").await;
                (&w.ana, "new")
            }
            GoesOn::ByATeammate => {
                w.ana.stops("old").await;
                bob.takes_over(&w.fake, &w.old, "new").await;
                (bob, "new")
            }
        }
    }
}

/// A hook takes the notice and is stopped before it prints, and the work goes on at once. When the
/// hook's time is over, whoever goes on with the work hears the notice, also when nothing else
/// happens in the repository by then. Until then nobody reads that it was shown.
#[tokio::test]
async fn a_notice_that_a_stopped_hook_took_goes_on_with_the_work() {
    for how in GoesOn::ALL {
        for from_the_web in [false, true] {
            let case = format!("{how:?}, from the web: {from_the_web}");
            let w = world().await;
            let (bob, web) = (w.bob().await, w.teammate("Dan").await);
            if from_the_web {
                web.old_sender(&w.fake, MessageKind::Notice, &w.old, "The tests moved.")
                    .await;
            } else {
                w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
            }
            w.ana.round().await;
            w.ana.round().await;
            w.ana.hook_is_stopped("old", "The tests moved.");
            let (m, conversation) = how.now(&w, &bob).await;
            for _ in 0..2 {
                w.ana.round().await;
                bob.round().await;
            }
            assert_ne!(w.ana.word("The tests moved."), "shown", "{case}");
            w.later(GIVING_FOR);
            for _ in 0..3 {
                w.ana.round().await;
                bob.round().await;
            }
            let text = m.hears(conversation);
            assert_eq!(times(&text, "The tests moved."), 1, "{case}: {text}");
            for _ in 0..3 {
                w.ana.round().await;
                let again = m.listens(conversation).await;
                assert_eq!(times(&again, "The tests moved."), 0, "{case}: {again}");
            }
            assert_eq!(w.ana.word("The tests moved."), "shown", "{case}");
            assert!(!w.ana.hears("other").contains("didn't arrive"), "{case}");
        }
    }
}

/// The same, when the conversation is closed and opened again long after the hook was stopped, and
/// no other hook ran in between.
#[tokio::test]
async fn a_notice_that_a_stopped_hook_took_is_heard_when_the_conversation_comes_back_later() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.round().await;
    w.ana.hook_is_stopped("old", "The tests moved.");
    w.ana.round().await;
    w.later(Millis::HOUR);
    w.ana.event("old", HookEvent::End);
    let text = w.ana.opens_again("old").await;
    assert_eq!(times(&text, "The tests moved."), 1, "{text}");
}

/// The same for the answer to the session's own question, which is on no board.
#[tokio::test]
async fn an_answer_that_a_stopped_hook_took_goes_on_with_the_work() {
    for how in GoesOn::ALL {
        let w = world().await;
        let bob = w.bob().await;
        let id = asked(&w).await;
        answers(&w, &id).await;
        w.ana.round().await;
        w.ana.hook_is_stopped("old", "Port 8080.");
        let (m, conversation) = how.now(&w, &bob).await;
        for wait in [Millis(0), GIVING_FOR] {
            w.later(wait);
            for _ in 0..3 {
                w.ana.round().await;
                bob.round().await;
            }
        }
        let text = m.hears(conversation);
        assert_eq!(times(&text, "Port 8080."), 1, "{how:?}: {text}");
        w.ana.round().await;
        let again = m.listens(conversation).await;
        assert_eq!(times(&again, "Port 8080."), 0, "{how:?}: {again}");
    }
}

/// The hook prints the message, and the work goes on before it notes that. The conversation has the
/// message by then: it never hears it again, and a notice is heard by nobody else.
#[tokio::test]
async fn what_a_hook_prints_while_the_work_goes_on_is_heard_once() {
    for how in GoesOn::ALL {
        let w = world().await;
        let bob = w.bob().await;
        w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
        w.ana.question(&w.other, &w.old.handle, "Which port?");
        w.ana.round().await;
        w.ana.round().await;
        let (session, _, taken) = w.ana.takes("old");
        let taken = taken.expect("something waits");
        assert_eq!(times(&taken.text, "Which port?"), 1, "{}", taken.text);
        let (m, conversation) = how.now(&w, &bob).await;
        w.ana.round().await;
        bob.round().await;
        let mut all = m.hears(conversation);
        w.later(Millis(500));
        w.ana.notes(&session, &taken);
        for _ in 0..3 {
            w.ana.round().await;
            all += &m.listens(conversation).await;
            w.later(GIVING_FOR);
        }
        assert_eq!(times(&all, "> The tests moved."), 0, "{how:?}: {all}");
        let asked = usize::from(how != GoesOn::OpenedAgain);
        assert_eq!(times(&all, "> Which port?"), asked, "{how:?}: {all}");
        assert_eq!(w.ana.word("The tests moved."), "shown", "{how:?}");
    }
}

/// A conversation heard an open question, and the work comes back to it after a teammate had it:
/// the teammate's machine passes the question on, because it doesn't know that. The conversation is
/// closed and opened again before its next prompt. It has the question all the same.
#[tokio::test]
async fn an_open_question_that_comes_back_with_the_work_is_not_heard_again() {
    let w = world().await;
    let bob = w.bob().await;
    w.ana.question(&w.other, &w.old.handle, "Which port?");
    let text = w.ana.listens("old").await;
    assert_eq!(times(&text, "> Which port?"), 1);
    let id = text.split_whitespace().skip_while(|t| *t != "question");
    let id = id.skip(1).find(|t| api::is_uuid(t)).expect("its id");
    w.ana.stops("old").await;
    let second = bob.takes_over(&w.fake, &w.old, "second").await;
    w.ana.round().await;
    assert_eq!(times(&bob.listens("second").await, "> Which port?"), 1);
    bob.stops("second").await;
    let back = w.ana.takes_over(&w.fake, &second, "old").await;
    w.ana.event("old", HookEvent::End);
    bob.round().await;
    bob.round().await;
    let passes_on = rules::message::passed_on_id(id, &w.old.id, &back.id).unwrap();
    let mut all = w.ana.opens_again("old").await;
    for _ in 0..2 {
        w.later(GIVING_FOR);
        bob.round().await;
        all += &w.ana.listens("old").await;
    }
    assert_eq!(times(&all, "> Which port?"), 0, "{all}");
    // The notice that passed it on is on the board. It says no longer that nobody was shown it.
    let shown = w.fake.shown_to(&MessageId::new(passes_on));
    assert_eq!(shown, [SessionId::new(back.id)]);
}

// ---- A sender that no machine follows ----

/// Written in the web app or through the connector to a session a teammate took over: the machine
/// of the old session passes it on. Before the takeover or after it, and with no session open there.
#[tokio::test]
async fn a_notice_from_the_web_to_a_session_a_teammate_took_over_goes_to_the_new_one() {
    let w = world().await;
    let (bob, web) = (w.bob().await, w.teammate("Cid").await);
    web.old_sender(&w.fake, MessageKind::Notice, &w.old, "Before.")
        .await;
    w.ana.stops("old").await;
    w.ana.event("other", HookEvent::End);
    bob.takes_over(&w.fake, &w.old, "new").await;
    web.old_sender(&w.fake, MessageKind::Notice, &w.old, "After.")
        .await;
    w.ana.round().await;
    let text = heard_once(&bob, "new", &w.old, "Before.").await;
    assert_eq!(times(&text, "After."), 1, "{text}");
    assert!(text.contains("From Cid to"), "whose words they are: {text}");
    w.ana.round().await;
    w.ana.round().await;
    for body in ["Before.", "After."] {
        assert_eq!(w.ana.word(body), "shown");
    }
}

/// The sender's machine and the one of the old session both pass it on: one message, and nobody is
/// told of a refusal.
#[tokio::test]
async fn two_machines_that_pass_one_message_on_send_it_once() {
    let w = world().await;
    let (bob, cid) = (w.bob().await, w.teammate("Cid").await);
    let asks = cid.start("asks");
    cid.round().await;
    cid.notice(&asks, &w.old.handle, "The tests moved.");
    cid.question(&asks, &w.old.handle, "Which port?");
    cid.round().await;
    w.ana.stops("old").await;
    let new = bob.takes_over(&w.fake, &w.old, "new").await;
    cid.round().await;
    w.later(OWN_MACHINE_FIRST);
    w.ana.round().await;
    cid.round().await;
    let text = heard_once(&bob, "new", &w.old, "The tests moved.").await;
    assert_eq!(times(&text, "Which port?"), 1, "{text}");
    for _ in 0..3 {
        w.ana.round().await;
        cid.round().await;
    }
    let told = cid.hears("asks");
    assert_eq!(times(&told, &new.handle), 2, "{told}");
    assert!(!told.contains("refused"), "{told}");
    assert_eq!((w.ana.refused(), cid.refused()), (0, 0));
}

/// The notice went to a teammate's session, and was heard there: every machine that has it on its
/// board says the same, the one that passed it on and one that only sees the takeover.
#[tokio::test]
async fn every_board_has_the_same_word_for_a_notice_that_went_on() {
    let w = world().await;
    let (bob, desktop) = (w.bob().await, w.anas_desktop().await);
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.stops("old").await;
    bob.takes_over(&w.fake, &w.old, "new").await;
    desktop.round().await;
    // Nothing is known there of what becomes of it.
    assert_eq!(desktop.word("The tests moved."), "sent");
    w.ana.round().await;
    assert_eq!(w.ana.word("The tests moved."), "passed_on");
    assert_eq!(times(&bob.listens("new").await, "> The tests moved."), 1);
    for _ in 0..2 {
        w.ana.round().await;
        desktop.round().await;
    }
    for m in [&w.ana, &desktop] {
        assert_eq!(m.word("The tests moved."), "shown");
    }
}

/// That another session goes on with the work is no proof that the message went there, nor that
/// nobody hears it.
#[tokio::test]
async fn a_message_that_nobody_passes_on_is_not_said_to_be() {
    let w = world().await;
    let (bob, cid) = (w.bob().await, w.teammate("Cid").await);
    let asks = w.teammate("Dan").await;
    asks.old_sender(&w.fake, MessageKind::Question, &w.old, "Which port?")
        .await;
    w.ana.stops("old").await;
    bob.takes_over(&w.fake, &w.old, "new").await;
    // Neither the machine of the old session nor the one of the new one is there to see to it.
    cid.round().await;
    cid.round().await;
    assert_eq!(cid.word("Which port?"), "waiting");
    w.ana.round().await;
    assert_eq!(w.ana.word("Which port?"), "passed_on");
}

// ---- Its sender is told, also when that one is over by then ----

/// Two notices to sessions that end: the first is given up while the sender is open, the second
/// while it is closed.
async fn given_up(w: &World, closes: bool) {
    let gone = [w.ana.start("gone"), w.ana.start("gone-too")];
    w.ana.notice(&w.old, &gone[0].handle, "First.");
    w.ana.round().await;
    w.ana.event("gone", HookEvent::End);
    w.later(rules::message::COMES_BACK);
    w.ana.round().await;
    w.ana.notice(&w.old, &gone[1].handle, "Second.");
    w.ana.round().await;
    w.ana.event("gone-too", HookEvent::End);
    if closes {
        w.ana.event("old", HookEvent::End);
    }
    w.ana.round().await;
}

fn told_of_both(text: &str, sender: &SessionRow) {
    assert_eq!(times(text, "didn't arrive"), 2, "{text}");
    assert_eq!(times(text, "First."), 1, "{text}");
    assert_eq!(times(text, "Second."), 1, "{text}");
    assert!(text.contains(&sender.handle), "whose message: {text}");
}

#[tokio::test]
async fn a_sender_that_was_closed_is_told_when_it_is_opened_again() {
    let w = world().await;
    given_up(&w, true).await;
    w.later(rules::message::COMES_BACK);
    w.ana.round().await;
    let told = w.ana.opens_again("old").await;
    told_of_both(&told, &w.old);
}

#[tokio::test]
async fn a_sender_that_was_continued_here_has_its_successor_told() {
    let w = world().await;
    given_up(&w, false).await;
    w.ana.takes_over(&w.fake, &w.old, "new").await;
    w.later(rules::message::COMES_BACK);
    let told = w.ana.listens("new").await;
    told_of_both(&told, &w.old);
    assert!(!w.ana.hears("other").contains("didn't arrive"));
}

#[tokio::test]
async fn a_sender_that_a_teammate_continued_has_its_successor_told() {
    let w = world().await;
    let bob = w.bob().await;
    given_up(&w, false).await;
    w.ana.stops("old").await;
    bob.takes_over(&w.fake, &w.old, "new").await;
    w.later(rules::message::COMES_BACK);
    w.ana.round().await;
    w.ana.round().await;
    let told = bob.listens("new").await;
    told_of_both(&told, &w.old);
}

/// The team refuses a message, and its sender is closed before its next hook.
#[tokio::test]
async fn a_sender_that_was_closed_is_told_of_a_refusal_too() {
    let w = world().await;
    let to_all = json!({"session": w.old.handle, "kind": "notice", "body": "To everyone."});
    for to_one in [true, false] {
        let no = rules::Refusal::with_message(rules::Code::NotAllowed, "Not today.");
        w.fake.refuse_once("message", no);
        if to_one {
            w.ana.notice(&w.old, &w.other.handle, "To a session.");
        } else {
            w.ana.call("sync_message", to_all.clone());
        }
        w.ana.round().await;
    }
    assert_eq!(w.ana.refused(), 2);
    w.ana.event("old", HookEvent::End);
    let told = w.ana.opens_again("old").await;
    assert_eq!(times(&told, "Not today."), 2, "{told}");
}

/// Passed on twice before its sender looks: it is told where the message is now.
#[tokio::test]
async fn a_sender_is_told_where_its_message_went_last() {
    let w = world().await;
    let bob = w.bob().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.stops("old").await;
    let second = bob.takes_over(&w.fake, &w.old, "second").await;
    // This machine doesn't know that the team has what passes it on: nothing is said of it yet.
    w.fake.lose_answer_once("message");
    let sync = Sync::new(w.ana.local.clone(), w.ana.server.clone());
    assert!(sync.round().await.is_err());
    let told = w.ana.hears("other");
    assert!(!told.contains("The tests moved."), "{told}");
    w.ana.round().await;
    bob.stops("second").await;
    let third = w.ana.takes_over(&w.fake, &second, "third").await;
    w.later(OWN_MACHINE_FIRST);
    w.ana.round().await;
    let told = w.ana.hears("other");
    assert_eq!(times(&told, "The tests moved."), 1, "{told}");
    assert!(told.contains(&third.handle), "{told}");
    assert!(!told.contains(&second.handle), "{told}");
}

// ---- The answer to a session that is over ----

/// `old` asks `other`: the question's id.
async fn asked(w: &World) -> String {
    w.ana.question(&w.old, &w.other.handle, "Which port?");
    let asked = w.ana.listens("other").await;
    let id = asked.split_whitespace().skip_while(|t| *t != "question");
    let id = id.skip(1).find(|t| api::is_uuid(t)).expect("its id");
    id.to_owned()
}

async fn answers(w: &World, id: &str) {
    let (status, answer) = w.ana.call(
        "sync_answer",
        json!({"session": w.other.handle, "message": id, "answer": "Port 8080."}),
    );
    assert_eq!(status, 202, "{answer}");
    w.ana.round().await;
}

#[tokio::test]
async fn an_answer_after_the_asker_was_continued_here_goes_to_the_new_session() {
    let w = world().await;
    let id = asked(&w).await;
    w.ana.takes_over(&w.fake, &w.old, "new").await;
    w.ana.round().await;
    answers(&w, &id).await;
    let text = heard_once(&w.ana, "new", &w.old, "Port 8080.").await;
    assert_eq!(times(&text, "Which port?"), 1, "{text}");
    // Continued once more, it isn't told again.
    let new = w.ana.start("new");
    w.ana.takes_over(&w.fake, &new, "newer").await;
    let all = w.ana.listens("newer").await;
    assert_eq!(times(&all, "Port 8080."), 0, "{all}");
}

/// Its asker was told that the question has no answer, and is continued before somebody answers it
/// on the board.
#[tokio::test]
async fn an_answer_to_a_question_that_was_given_up_goes_to_the_new_session() {
    for by_teammate in [false, true] {
        let w = world().await;
        let bob = w.bob().await;
        let gone = w.ana.start("gone");
        w.ana.question(&w.old, &gone.handle, "Which port?");
        w.ana.round().await;
        let board =
            |s: &mut Store, now| s.board(&w.ana.repo, rules::actions::Surface::Command, now);
        let id = w.ana.local.with(board).unwrap().questions[0].id.clone();
        w.ana.event("gone", HookEvent::End);
        w.ana.round().await;
        w.later(rules::message::COMES_BACK);
        w.ana.round().await;
        let told = w.ana.hears("old");
        assert_eq!(times(&told, "has no answer"), 1, "{told}");
        let m = if by_teammate { &bob } else { &w.ana };
        w.ana.stops("old").await;
        m.takes_over(&w.fake, &w.old, "new").await;
        w.ana.round().await;
        answers(&w, id.as_str()).await;
        w.ana.round().await;
        let all = m.listens("new").await;
        assert_eq!(times(&all, "Port 8080."), 1, "{all}");
        assert!(all.contains(&w.old.handle), "for whom it was: {all}");
        w.ana.round().await;
        assert_eq!(times(&m.listens("new").await, "Port 8080."), 0);
    }
}

/// Whoever goes on with the work gets the open question, but no conversation gets it again because
/// it was closed and opened.
#[tokio::test]
async fn an_open_question_is_given_once_to_each_conversation() {
    let w = world().await;
    let bob = w.bob().await;
    w.ana.question(&w.other, &w.old.handle, "Which port?");
    let mut heard = vec![times(&w.ana.listens("old").await, "Which port?")];
    let mut last = w.old.clone();
    for _ in 0..3 {
        w.ana.event("old", HookEvent::End);
        last = w.ana.start("old");
        heard.push(times(&w.ana.listens("old").await, "Which port?"));
    }
    assert_eq!(heard, [1, 0, 0, 0]);
    let (status, claimed) = w
        .ana
        .call("sync_claim", json!({"session": last.handle, "item": "#42"}));
    assert!((200..300).contains(&status), "{claimed}");
    w.ana.stops("old").await;
    bob.takes_over(&w.fake, &last, "new").await;
    w.ana.round().await;
    let text = bob.listens("new").await;
    assert_eq!(times(&text, "Which port?"), 1, "{text}");
    bob.event("new", HookEvent::End);
    bob.start("new");
    let text = bob.listens("new").await;
    assert_eq!(times(&text, "Which port?"), 0, "{text}");
}

#[tokio::test]
async fn an_answer_after_a_teammate_continued_the_asker_goes_there() {
    let w = world().await;
    let bob = w.bob().await;
    let id = asked(&w).await;
    w.ana.stops("old").await;
    let new = bob.takes_over(&w.fake, &w.old, "new").await;
    w.ana.round().await;
    answers(&w, &id).await;
    w.ana.round().await;
    let text = heard_once(&bob, "new", &w.old, "Port 8080.").await;
    assert_eq!(times(&text, "Which port?"), 1, "{text}");
    // The work comes back: its answer was heard.
    bob.stops("new").await;
    w.ana.takes_over(&w.fake, &new, "newer").await;
    let all = w.ana.listens("newer").await;
    assert_eq!(times(&all, "Port 8080."), 0, "{all}");
}

/// Closed when the answer comes, and opened again later.
#[tokio::test]
async fn an_answer_waits_for_an_asker_that_is_closed() {
    let w = world().await;
    let id = asked(&w).await;
    w.ana.event("old", HookEvent::End);
    w.ana.round().await;
    answers(&w, &id).await;
    w.ana.round().await;
    w.later(Millis::HOUR);
    w.ana.round().await;
    w.ana.start("old");
    let text = heard_once(&w.ana, "old", &w.old, "Port 8080.").await;
    assert_eq!(times(&text, "Which port?"), 1, "{text}");
}

/// The same for a question to everyone.
#[tokio::test]
async fn an_answer_to_a_question_to_everyone_goes_to_the_new_session() {
    let w = world().await;
    let ask = json!({"session": w.old.handle, "kind": "question", "body": "Which port?",
        "due_in_minutes": 60});
    let (status, answer) = w.ana.call("sync_message", ask);
    assert_eq!(status, 202, "{answer}");
    w.ana.round().await;
    let board = |s: &mut Store, now| s.board(&w.ana.repo, rules::actions::Surface::Command, now);
    let id = w.ana.local.with(board).unwrap().questions[0].id.clone();
    w.ana.takes_over(&w.fake, &w.old, "new").await;
    w.ana.round().await;
    answers(&w, id.as_str()).await;
    let text = heard_once(&w.ana, "new", &w.old, "Port 8080.").await;
    assert_eq!(times(&text, "Which port?"), 1, "{text}");
}

/// The asker is there: the answer comes as it always did, and an open question is never taken back
/// to look at it.
#[tokio::test]
async fn an_asker_that_is_there_hears_the_answer_once() {
    let w = world().await;
    let id = asked(&w).await;
    for _ in 0..3 {
        w.ana.round().await;
    }
    assert_eq!(w.ana.word("Which port?"), "waiting");
    answers(&w, &id).await;
    let all = w.ana.listens("old").await;
    assert_eq!(times(&all, "Port 8080."), 1, "{all}");
}

// ---- The work went on in a session that a person linked ----

impl Machine {
    /// This machine's person says of the work of `from` that it went on in `to`, or that it didn't.
    fn says(&self, from: &SessionRow, to: &SessionRow, said: LinkState) {
        let decide = |s: &mut Store, now| {
            let stopped_at = s.newest_session(&from.id, now)?.worked_at;
            let said = store::LinkSaid {
                from: &from.id,
                to: &to.id,
                stopped_at,
                back_at: None,
                state: said,
                plan: None,
                first_plan: None,
            };
            s.decide_link(&said, now)
        };
        self.local.with(decide).unwrap();
    }
}

/// `new` starts after `old`, and the person says that the work went on there.
async fn linked(w: &World) -> SessionRow {
    let new = w.ana.start("new");
    w.ana.round().await;
    w.ana.says(&w.old, &new, LinkState::Linked);
    new
}

/// The team may know the link by the ids of both. Nothing else that was sent names the session it
/// leads to, no message was sent to that one, and the team refused nothing.
fn the_team_sends_it_no_message(w: &World, to: &SessionRow) {
    let named = w.fake.any_body_holds(to.handle.as_bytes());
    let sent = format!(r#""to_session":"{}""#, to.id);
    let sent = w.fake.any_body_holds(sent.as_bytes());
    assert_eq!((named, sent), (false, false));
    assert_eq!(w.ana.refused(), 0);
}

/// Messages from before the end and after it, a teammate's too, and a question.
#[tokio::test]
async fn messages_to_a_session_that_is_over_go_where_its_person_linked_it() {
    let w = world().await;
    let bob = w.bob().await;
    w.ana.notice(&w.other, &w.old.handle, "Before.");
    let bobs = bob
        .old_sender(&w.fake, MessageKind::Notice, &w.old, "From Bob.")
        .await;
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    let new = linked(&w).await;
    let (status, answer) = w.ana.notice(&w.other, &w.old.handle, "After.");
    assert_eq!(status, 202, "{answer}");
    let told = answer["message"].as_str().unwrap_or_default();
    assert!(told.contains(&new.handle), "{answer}");
    w.ana.question(&w.other, &w.old.handle, "Which port?");
    let text = heard_once(&w.ana, "new", &w.old, "After.").await;
    for body in ["Before.", "From Bob.", "Which port?"] {
        assert_eq!(times(&text, body), 1, "{text}");
    }
    // The team reads that the session it was sent to was shown it.
    assert_eq!(w.ana.word("Before."), "shown");
    assert_eq!(w.ana.word("Which port?"), "passed_on");
    assert_eq!(w.fake.shown_to(&bobs), [SessionId::new(&*w.old.id)]);
    // Nobody is told that they didn't arrive, however long it takes from here.
    w.later(rules::message::NEWS_FOR);
    let told = w.ana.listens("other").await;
    assert!(!told.contains("didn't arrive"), "{told}");
    the_team_sends_it_no_message(&w, &new);
}

/// A session at its limit, one that is paused and one that went quiet come back: what is for them
/// waits for them, whatever link they have.
#[tokio::test]
async fn a_session_that_is_not_over_hears_its_own_messages_also_when_it_is_linked() {
    for quiet in [false, true] {
        let w = world().await;
        w.ana.notice(&w.other, &w.old.handle, "Before.");
        if quiet {
            w.ana.round().await;
            w.later(Millis::HOUR);
        } else {
            w.ana.stops("old").await;
        }
        let new = linked(&w).await;
        w.ana.notice(&w.other, &w.old.handle, "After.");
        let all = w.ana.listens("new").await;
        assert_eq!(times(&all, "Before."), 0, "{quiet} {all}");
        assert_eq!(times(&all, "After."), 0, "{quiet} {all}");
        let all = w.ana.listens("old").await;
        assert_eq!(times(&all, "Before."), 1, "{quiet} {all}");
        assert_eq!(times(&all, "After."), 1, "{quiet} {all}");
        the_team_sends_it_no_message(&w, &new);
    }
}

/// The person links the two elsewhere, on the web. The machine that has both learns of it with the
/// team's board, and gives the message to the second one then. Taken back there, the next message
/// waits for nobody.
#[tokio::test]
async fn a_link_that_comes_with_the_board_leads_messages_too() {
    let w = world().await;
    let desktop = w.anas_desktop().await;
    w.ana.hears("old");
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    let old = w.ana.event("old", HookEvent::End).session.unwrap();
    w.later(Millis::minutes(1));
    let new = w.ana.event("new", HookEvent::Prompt).session.unwrap();
    w.ana.round().await;
    let repo = desktop.shared_repo(&w.fake);
    let says = async |state: LinkState| {
        let put = SessionLinkPut {
            stopped_at: old.worked_at.into(),
            to_worked_at: new.worked_at.into(),
            back_at: None,
            state: Word(state),
            plan: None,
            said_at: None,
        };
        let ends = [desktop.team.as_str(), &repo, &old.id, &new.id];
        let said: Reply<SessionLinkAnswer> = desktop
            .server
            .route("session_link", &ends, None, Some(&put))
            .await;
        assert!(matches!(said, Reply::Done { .. }), "{said:?}");
    };
    says(LinkState::Linked).await;
    let text = heard_once(&w.ana, "new", &w.old, "The tests moved.").await;
    assert!(!text.contains("didn't arrive"), "{text}");
    w.later(Millis::minutes(1));
    says(LinkState::Dismissed).await;
    w.ana.round().await;
    let (status, answer) = w.ana.notice(&w.other, &w.old.handle, "And again.");
    assert_eq!(status, 409, "it is over, with nobody after it: {answer}");
}

/// The link is read each time: taken back, it leads nowhere, also when the message was laid out
/// for the other session by then and nothing ran since.
#[tokio::test]
async fn a_link_that_is_taken_back_leaves_the_message_to_its_session() {
    for opens_again in [true, false] {
        let w = world().await;
        w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
        w.ana.round().await;
        w.ana.event("old", HookEvent::End);
        let new = linked(&w).await;
        w.ana.round().await;
        w.ana.round().await;
        w.ana.says(&w.old, &new, LinkState::Dismissed);
        let mut all = w.ana.hears("new");
        all += &w.ana.listens("new").await;
        assert_eq!(times(&all, "The tests moved."), 0, "{all}");
        if opens_again {
            let all = w.ana.opens_again("old").await;
            assert_eq!(times(&all, "The tests moved."), 1, "{all}");
        } else {
            w.later(rules::message::COMES_BACK);
            let told = w.ana.listens("other").await;
            assert_eq!(times(&told, "didn't arrive"), 1, "{told}");
            assert_eq!(w.ana.word("The tests moved."), "undeliverable");
        }
        the_team_sends_it_no_message(&w, &new);
    }
}

/// An answer is on no board: laid out for the linked session, it isn't lost when the link is taken
/// back.
#[tokio::test]
async fn an_answer_comes_back_when_the_link_is_taken_back() {
    let w = world().await;
    let id = asked(&w).await;
    w.ana.event("old", HookEvent::End);
    let new = linked(&w).await;
    answers(&w, &id).await;
    w.ana.round().await;
    w.ana.says(&w.old, &new, LinkState::Dismissed);
    let all = w.ana.hears("new") + &w.ana.listens("new").await;
    assert_eq!(times(&all, "Port 8080."), 0, "{all}");
    let all = w.ana.opens_again("old").await + &w.ana.listens("new").await;
    assert_eq!(times(&all, "Port 8080."), 1, "{all}");
}

/// A session asks another one, which goes on with its work then: it took the work over, or a person
/// linked it. When a third one answers, that is news for the one that was asked too, although it was
/// given the question under the same id. Also when it wasn't given the question before.
#[tokio::test]
async fn an_answer_from_somebody_else_goes_to_the_session_that_was_asked() {
    for (link, was_given) in [(false, true), (true, true), (true, false)] {
        let why = format!("linked: {link}, given the question: {was_given}");
        let w = world().await;
        let asked = w.ana.start("asked");
        w.ana.round().await;
        w.ana.question(&w.old, &asked.handle, "Which port?");
        w.ana.round().await;
        let board =
            |s: &mut Store, now| s.board(&w.ana.repo, rules::actions::Surface::Command, now);
        let id = w.ana.local.with(board).unwrap().questions[0].id.clone();
        if was_given {
            let text = w.ana.listens("asked").await;
            assert_eq!(times(&text, "> Which port?"), 1, "{why}: {text}");
        }
        if link {
            w.ana.event("old", HookEvent::End);
            w.later(Millis::SECOND);
            w.ana.event("asked", HookEvent::TurnDone);
            w.ana.says(&w.old, &asked, LinkState::Linked);
            w.ana.round().await;
        } else {
            w.ana.takes_over(&w.fake, &w.old, "asked").await;
        }
        answers(&w, id.as_str()).await;
        let text = heard_once(&w.ana, "asked", &w.old, "> Port 8080.").await;
        assert_eq!(times(&text, "Which port?"), 1, "{why}: {text}");
        // The team server knows that it was shown to the one who asked.
        assert!(w.fake.shown_to(&id).contains(&SessionId::new(&w.old.id)));
        w.later(Millis::MINUTE);
        let again = w.ana.opens_again("old").await;
        assert_eq!(times(&again, "> Port 8080."), 0, "{why}: {again}");
    }
}

/// The same, and the one who asked is opened again before the other one runs a hook: it hears the
/// answer itself.
#[tokio::test]
async fn an_answer_from_somebody_else_goes_to_the_asker_that_comes_back_first() {
    let w = world().await;
    let id = asked(&w).await;
    let third = w.ana.start("third");
    w.ana.event("old", HookEvent::End);
    w.later(Millis::SECOND);
    w.ana.event("other", HookEvent::TurnDone);
    w.ana.says(&w.old, &w.other, LinkState::Linked);
    w.ana.round().await;
    let answer = json!({"session": third.handle, "message": id, "answer": "Port 8080."});
    let (status, answer) = w.ana.call("sync_answer", answer);
    assert_eq!(status, 202, "{answer}");
    w.ana.round().await;
    w.ana.round().await;
    w.later(Millis::MINUTE);
    let text = w.ana.opens_again("old").await;
    assert_eq!(times(&text, "> Port 8080."), 1, "{text}");
    let all = w.ana.listens("other").await;
    assert_eq!(times(&all, "Port 8080."), 0, "{all}");
}

/// The one who asked goes on with the work of the session it asked, and a third one answers. That is
/// news for it: also when the question came to it with the work, and when it is closed at that
/// moment and opened again.
#[tokio::test]
async fn an_answer_comes_to_an_asker_that_goes_on_with_the_work_itself() {
    for (way, closed) in [
        ("over a third session", false),
        ("a takeover", true),
        ("a link", true),
    ] {
        let why = format!("{way}, closed and opened again: {closed}");
        let w = world().await;
        let third = w.ana.start("third");
        w.ana.question(&w.other, &w.old.handle, "Which port?");
        w.ana.round().await;
        let board =
            |s: &mut Store, now| s.board(&w.ana.repo, rules::actions::Surface::Command, now);
        let id = w.ana.local.with(board).unwrap().questions[0].id.clone();
        match way {
            "over a third session" => {
                let middle = w.ana.takes_over(&w.fake, &w.old, "middle").await;
                w.ana.round().await;
                w.ana.takes_over(&w.fake, &middle, "other").await;
            }
            "a takeover" => {
                w.ana.takes_over(&w.fake, &w.old, "other").await;
            }
            _ => {
                w.ana.event("old", HookEvent::End);
                w.later(Millis::SECOND);
                w.ana.event("other", HookEvent::TurnDone);
                w.ana.says(&w.old, &w.other, LinkState::Linked);
            }
        }
        let mut all = w.ana.listens("other").await;
        let answer = json!({"session": third.handle, "message": id, "answer": "Port 8080."});
        let (status, answer) = w.ana.call("sync_answer", answer);
        assert_eq!(status, 202, "{why}: {answer}");
        w.ana.round().await;
        if closed {
            w.ana.event("other", HookEvent::End);
            w.ana.round().await;
            w.later(Millis::SECOND);
            all += &w.ana.opens_again("other").await;
        }
        all += &w.ana.listens("other").await;
        w.later(GIVING_FOR);
        all += &w.ana.listens("other").await;
        assert_eq!(times(&all, "> Port 8080."), 1, "{why}: {all}");
        assert!(w.fake.shown_to(&id).contains(&SessionId::new(&w.other.id)));
    }
}

/// The one who wrote to a session goes on with its work for a while, and then the session works
/// again: nobody heard the message until then, and no board says so.
#[tokio::test]
async fn a_message_whose_sender_went_on_with_the_work_for_a_while_is_heard_by_its_session() {
    for taken_back in [false, true] {
        let w = world().await;
        w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
        w.ana.question(&w.other, &w.old.handle, "Which port?");
        w.ana.round().await;
        w.ana.event("old", HookEvent::End);
        w.later(Millis::SECOND);
        w.ana.event("other", HookEvent::TurnDone);
        w.ana.says(&w.old, &w.other, LinkState::Linked);
        let mut told = w.ana.listens("other").await;
        assert_eq!(w.ana.word("The tests moved."), "passed_on");
        if taken_back {
            w.ana.says(&w.old, &w.other, LinkState::Dismissed);
            told += &w.ana.listens("other").await;
        }
        w.later(Millis::MINUTE);
        let all = w.ana.opens_again("old").await;
        for body in ["The tests moved.", "Which port?"] {
            assert_eq!(times(&all, body), 1, "{all}");
        }
        told += &w.ana.listens("other").await;
        assert!(!told.contains("didn't arrive"), "{told}");
        assert!(!told.contains("after all"), "{told}");
        assert_eq!(w.ana.word("The tests moved."), "shown");
    }
}

/// The same, and the session never works again: its sender did the work, so it isn't told that the
/// message didn't arrive.
#[tokio::test]
async fn a_sender_that_went_on_with_the_work_is_not_told_that_its_message_did_not_arrive() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    w.later(Millis::SECOND);
    w.ana.event("other", HookEvent::TurnDone);
    w.ana.says(&w.old, &w.other, LinkState::Linked);
    let mut told = w.ana.listens("other").await;
    w.later(Millis::DAY);
    told += &w.ana.listens("other").await;
    w.ana.event("other", HookEvent::End);
    w.ana.round().await;
    w.later(rules::message::COMES_BACK);
    w.ana.round().await;
    told += &w.ana.opens_again("other").await;
    assert_eq!(times(&told, "The tests moved."), 0, "{told}");
}

/// The conversation is opened again and works: the link is over with that, and the hook that runs
/// next knows it before any round does.
#[tokio::test]
async fn a_conversation_that_works_again_has_its_messages_itself() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    linked(&w).await;
    w.ana.start("old");
    let all = w.ana.hears("new");
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
    let all = w.ana.listens("old").await;
    assert_eq!(times(&all, "The tests moved."), 1, "{all}");
    let all = w.ana.listens("new").await;
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
}

/// Somebody else answers the question while it waits for a session that is over: whoever goes on
/// with its work isn't asked any more.
#[tokio::test]
async fn a_question_answered_meanwhile_is_not_handed_on() {
    for continued in [false, true] {
        let w = world().await;
        let bob = w.bob().await;
        let bobs = bob.start("bob");
        let ask = MessageKind::Question;
        let id = bob.old_sender(&w.fake, ask, &w.old, "Which port?").await;
        w.ana.round().await;
        if continued {
            w.ana.stops("old").await;
        } else {
            w.ana.event("old", HookEvent::End);
        }
        bob.round().await;
        let answer = json!({"session": bobs.handle, "message": id, "answer": "8080."});
        let (status, answer) = bob.call("sync_answer", answer);
        assert_eq!(status, 202, "{answer}");
        bob.round().await;
        w.ana.round().await;
        if continued {
            w.ana.takes_over(&w.fake, &w.old, "new").await;
        } else {
            linked(&w).await;
        }
        let all = w.ana.hears("new") + &w.ana.listens("new").await;
        assert_eq!(times(&all, "Which port?"), 0, "{continued} {all}");
    }
}

/// A takeover says it surely, and to the whole team. The message was laid out for the linked
/// session before.
#[tokio::test]
async fn a_takeover_counts_before_a_link() {
    for elsewhere in [false, true] {
        let w = world().await;
        let bob = w.bob().await;
        w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
        w.ana.round().await;
        if elsewhere {
            w.ana.stops("old").await;
            linked(&w).await;
            w.ana.round().await;
            bob.takes_over(&w.fake, &w.old, "third").await;
        } else {
            linked(&w).await;
            w.ana.takes_over(&w.fake, &w.old, "third").await;
        }
        let all = w.ana.listens("new").await;
        assert_eq!(times(&all, "The tests moved."), 0, "{elsewhere} {all}");
        let taker = if elsewhere { &bob } else { &w.ana };
        let all = taker.listens("third").await;
        assert_eq!(times(&all, "The tests moved."), 1, "{elsewhere} {all}");
        assert_eq!(w.ana.refused(), 0, "{elsewhere}");
        assert_eq!(
            w.fake.linked().len(),
            1,
            "{elsewhere}: the team has it as history"
        );
        // The person's word stands beside it, as history.
        let links = w.ana.local.with(|s, now| s.session_links(now)).unwrap();
        assert_eq!(links.len(), 1);
        assert!(!links[0].current, "{elsewhere}");
    }
}

/// What the linked session heard was heard, whatever becomes of the link and of both sessions.
#[tokio::test]
async fn a_notice_heard_by_a_linked_session_is_not_given_again() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    let new = linked(&w).await;
    assert_eq!(times(&w.ana.hears("new"), "The tests moved."), 1);
    let mut all = String::new();
    // The linked session is closed and opened again, before the team knows that it was heard.
    w.ana.event("new", HookEvent::End);
    all += &w.ana.opens_again("new").await;
    w.ana.says(&w.old, &new, LinkState::Dismissed);
    all += &w.ana.opens_again("old").await;
    all += &w.ana.listens("new").await;
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
    let told = w.ana.listens("other").await;
    assert!(!told.contains("didn't arrive"), "{told}");
    the_team_sends_it_no_message(&w, &new);
}

/// The person links the session only after the sender was told that nobody heard its message. The
/// linked one hears it, and the sender is told that too.
#[tokio::test]
async fn a_link_made_after_the_sender_was_told_still_leads_the_message_on() {
    let w = world().await;
    w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    w.ana.question(&w.other, &w.old.handle, "Which port?");
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    w.ana.round().await;
    w.later(Millis::minutes(30));
    let told = w.ana.listens("other").await;
    assert_eq!(times(&told, "didn't arrive"), 1, "{told}");
    assert_eq!(w.ana.word("The tests moved."), "undeliverable");

    let new = linked(&w).await;
    let heard = w.ana.listens("new").await;
    for body in ["The tests moved.", "Which port?"] {
        assert_eq!(times(&heard, body), 1, "{heard}");
    }
    assert_eq!(w.ana.word("The tests moved."), "shown");
    let told = w.ana.listens("other").await;
    assert_eq!(times(&told, "was heard after all"), 1, "{told}");
    assert_eq!(times(&told, "didn't arrive"), 0, "{told}");
    the_team_sends_it_no_message(&w, &new);
}

/// A teammate wrote it, whose machine knows of no link: it reads that nobody heard the message yet,
/// and later that it was heard.
#[tokio::test]
async fn a_sender_elsewhere_hears_that_a_linked_session_heard_it() {
    let w = world().await;
    let cid = w.teammate("Cid").await;
    let asks = cid.start("asks");
    cid.round().await;
    cid.notice(&asks, &w.old.handle, "The tests moved.");
    cid.round().await;
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    w.ana.round().await;
    cid.round().await;
    w.later(Millis::minutes(30));
    let told = cid.listens("asks").await;
    assert_eq!(times(&told, "wasn't heard yet"), 1, "{told}");
    let new = linked(&w).await;
    let heard = w.ana.listens("new").await;
    assert_eq!(times(&heard, "The tests moved."), 1, "{heard}");
    let told = cid.listens("asks").await;
    assert_eq!(times(&told, "was heard after all"), 1, "{told}");
    the_team_sends_it_no_message(&w, &new);
}

/// An open question that the linked session heard: not again when that one is closed and opened,
/// and once by its own conversation when that works again.
#[tokio::test]
async fn a_question_that_a_linked_session_heard_still_comes_to_its_own_conversation() {
    let w = world().await;
    w.ana.question(&w.other, &w.old.handle, "Which port?");
    w.ana.round().await;
    w.ana.event("old", HookEvent::End);
    let new = linked(&w).await;
    let mut heard = vec![times(&w.ana.listens("new").await, "Which port?")];
    w.ana.event("new", HookEvent::End);
    heard.push(times(&w.ana.opens_again("new").await, "Which port?"));
    heard.push(times(&w.ana.opens_again("old").await, "Which port?"));
    w.ana.event("old", HookEvent::End);
    heard.push(times(&w.ana.opens_again("old").await, "Which port?"));
    assert_eq!(heard, [1, 0, 1, 0]);
    the_team_sends_it_no_message(&w, &new);
}

/// A teammate goes on with the work of the linked session. That there was a link stays here: the
/// message isn't sent on, and its sender is told.
#[tokio::test]
async fn a_link_leads_to_no_other_machine() {
    let w = world().await;
    let bob = w.bob().await;
    let gone = w.ana.start("gone");
    w.ana.notice(&w.other, &gone.handle, "The tests moved.");
    w.ana.round().await;
    w.ana.event("gone", HookEvent::End);
    // `old`, which has the item, works after `gone`, and a teammate takes it over.
    w.ana.hears("old");
    w.ana.says(&gone, &w.old, LinkState::Linked);
    w.ana.stops("old").await;
    bob.takes_over(&w.fake, &w.old, "new").await;
    w.later(rules::message::COMES_BACK);
    let told = w.ana.listens("other").await;
    assert_eq!(times(&told, "didn't arrive"), 1, "{told}");
    let all = bob.listens("new").await;
    assert_eq!(times(&all, "The tests moved."), 0, "{all}");
    the_team_sends_it_no_message(&w, &w.old);
    let (status, answer) = w.ana.notice(&w.other, &gone.handle, "Hello?");
    assert_eq!(status, 409, "{answer}");
}

/// What a session was to be told of its own messages, and the answer to its question, go where its
/// work went too.
#[tokio::test]
async fn a_linked_session_is_told_of_the_other_ones_messages() {
    let w = world().await;
    let id = asked(&w).await;
    given_up(&w, true).await;
    let new = linked(&w).await;
    answers(&w, &id).await;
    let told = w.ana.listens("new").await;
    assert_eq!(times(&told, "Port 8080."), 1, "{told}");
    assert_eq!(times(&told, "First."), 1, "{told}");
    assert!(told.contains(&w.old.handle), "whose they were: {told}");
    assert!(!w.ana.hears("other").contains("didn't arrive"));
    // Itself, it can't write to the session whose work it goes on with.
    let (status, answer) = w.ana.notice(&new, &w.old.handle, "Hello?");
    assert_eq!(status, 409, "{answer}");
    the_team_sends_it_no_message(&w, &new);
}

// ---- Another repository ----

/// A message stays in the repository it was written in: a session of another one can't be written
/// to, and isn't taken for the one that goes on with the work.
#[tokio::test]
async fn a_message_never_goes_to_a_session_of_another_repository() {
    let w = world().await;
    let start = |s: &mut Store, now: Millis| {
        let event = Event {
            root_key: "github:2002".into(),
            repository_name: "else".into(),
            ..hook_event("elsewhere", HookEvent::Start)
        };
        s.apply_event(&event, now)
    };
    let answer = w.ana.local.with(start).unwrap();
    let elsewhere = answer.session.expect("a session");
    for to in [&elsewhere.handle, &elsewhere.id] {
        let (status, answer) = w.ana.notice(&w.other, to, "Hello.");
        assert_eq!(status, 404, "{answer}");
    }
    let follows = [(
        api::SessionId::new(&*w.old.id),
        api::SessionId::new(&*elsewhere.id),
    )];
    let says = |s: &mut Store, now| s.save_successors(&elsewhere.repository_id, &follows, now);
    w.ana.local.with(says).unwrap();
    let (status, answer) = w.ana.notice(&w.other, &w.old.handle, "The tests moved.");
    assert_eq!(status, 202, "{answer}");
    w.ana.event("old", HookEvent::End);
    w.ana.round().await;
    w.later(rules::message::COMES_BACK);
    w.ana.round().await;
    let told = w.ana.hears("other");
    assert_eq!(times(&told, "didn't arrive"), 1, "{told}");
    assert_eq!(w.ana.word("The tests moved."), "undeliverable");
}
