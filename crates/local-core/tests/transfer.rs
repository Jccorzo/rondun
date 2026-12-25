//! The checkpoint outbox against the test server: each checkpoint saved for a team repository
//! is uploaded by the core's pass, once, in the repository's mode.
//!
//! - Only the newest of a session is sent; older waiting ones are skipped as superseded, before
//!   it, or it waits too.
//! - A pass opens one file of a session with nothing to send, and none of one that may not send.
//! - A pass without an answer leaves it waiting; the next pass (or the first after a restart)
//!   sends it, and a pass after that sends nothing.
//! - `off` skips it; `conversation` sends the redacted conversation, which opens on the reader.

use api::requests::ChangeBody;
use api::{ItemId, MachineId, SessionId};
use checkpoint::shelf::{CONVERSATION_FILE, UploadRecord};
use checkpoint::{Shelf, Take};
use local_core::cloud_wait::CloudWaits;
use local_core::memory::MemoryLocal;
use local_core::net::{NetConfig, Server, http_client};
use local_core::sync::{Stop, Sync};
use local_core::transfer;
use rules::Millis;
use rules::checkpoint::{CheckpointMode, CheckpointUpload};
use rules::repository::CheckpointSetting;
use rules::session::{Agent, HookEvent};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use testkit::server::{FakeServer, new_id};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A repository with one commit and an uncommitted change.
fn work(root: &Path) -> PathBuf {
    let work = root.join("shop");
    std::fs::create_dir_all(work.join("src")).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("src/login.rs"), "fn login() {}\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "first"]);
    work
}

struct Fixture {
    fake: FakeServer,
    local: Arc<MemoryLocal>,
    server: Server,
    repo: api::RepositoryId,
    team: api::TeamId,
    item: ItemId,
    session: SessionId,
    shelf: Shelf,
    work: PathBuf,
    root: PathBuf,
}

impl Fixture {
    async fn new(name: &str) -> Fixture {
        let root = std::env::temp_dir().join(format!("transfer-{name}-{}", new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let fake = FakeServer::start().await;
        let ana = fake.add_person("Ana");
        let team = fake.add_team(&ana);
        let id = MachineId::new(new_id());
        let token = fake.add_machine(&ana, &id, "mac");
        let local = Arc::new(MemoryLocal::new(id));
        let repo = local.add_repository("github:1001", "shop");
        let item = local.add_item(&repo, Some(42), "Fix the login page");
        local
            .start_join(&repo, &team, std::slice::from_ref(&item))
            .unwrap();
        let server = Server::new(
            http_client(&NetConfig::default()).unwrap(),
            &fake.url,
            Some(token),
        );
        let (session, _) = local.start_session(&repo, testkit::NOW.into());
        let f = Fixture {
            fake,
            local,
            server,
            repo,
            team,
            item,
            session,
            shelf: Shelf::new(root.join("checkpoints")),
            work: work(&root),
            root,
        };
        f.round().await;
        f
    }

    async fn round(&self) {
        Sync::new(self.local.clone(), self.server.clone())
            .round()
            .await
            .unwrap();
    }

    fn server_repo(&self) -> api::RepositoryId {
        self.local.team_repository(&self.repo).unwrap()
    }

    /// The agent edits, then the hook saves a checkpoint at `at`.
    fn save(&self, content: &str, at: i64, transcript: Option<&Path>) -> i64 {
        self.save_with_plan(content, at, transcript, None)
    }

    /// [`Fixture::save`] of a session that has a plan.
    fn save_with_plan(
        &self,
        content: &str,
        at: i64,
        transcript: Option<&Path>,
        plan: Option<&str>,
    ) -> i64 {
        self.save_of(&self.session, content, at, transcript, plan)
    }

    /// [`Fixture::save_with_plan`] of any session.
    fn save_of(
        &self,
        session: &SessionId,
        content: &str,
        at: i64,
        transcript: Option<&Path>,
        plan: Option<&str>,
    ) -> i64 {
        std::fs::write(self.work.join("src/login.rs"), content).unwrap();
        let redactor = checkpoint::redact::Redactor::new();
        let saved = self
            .shelf
            .take(Take {
                session: session.as_str(),
                agent: Agent::ClaudeCode,
                item: Some(checkpoint::facts::ItemRef {
                    id: self.item.as_str().to_owned(),
                    number: Some(42),
                    title: Some("Fix the login page".into()),
                }),
                mode: CheckpointMode::Conversation,
                now: Millis(at),
                folder: &self.work,
                transcript_path: transcript,
                hook_prompts: vec!["Fix the login page".into()],
                redactor: &redactor,
                plan,
            })
            .unwrap();
        saved.seq()
    }

    async fn pass(&self, at: i64) -> Result<transfer::Pass, Stop> {
        transfer::pass(self.local.as_ref(), &self.server, &self.shelf, Millis(at)).await
    }

    fn upload(&self, seq: i64) -> CheckpointUpload {
        self.upload_of(&self.session, seq)
    }

    fn upload_of(&self, session: &SessionId, seq: i64) -> CheckpointUpload {
        self.shelf
            .upload_record(session.as_str(), seq)
            .and_then(|r: UploadRecord| r.upload())
            .unwrap()
    }

    async fn download(&self) -> local_core::upload::Incoming {
        let team = &self.team;
        let shared = self.local.shared_id(&self.item).unwrap();
        local_core::upload::download(
            &self.server,
            team.as_str(),
            self.server_repo().as_str(),
            &shared,
        )
        .await
        .unwrap()
        .expect("a checkpoint on the server")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

const T: i64 = 1_797_000_000_000;

#[tokio::test]
async fn the_newest_checkpoint_is_uploaded_once_and_a_lost_answer_is_sent_again() {
    let f = Fixture::new("once").await;
    let first = f.save("fn login() { 1 }\n", T, None);
    let second = f.save("fn login() { 2 }\n", T + 1_000, None);
    let done = f.pass(T + 2_000).await.unwrap();
    let s = f.session.as_str().to_owned();
    assert_eq!(done.sent, [(s.clone(), second)]);
    assert_eq!(done.skipped, [(s.clone(), first)]);
    assert_eq!(f.upload(first), CheckpointUpload::Skipped);
    assert_eq!(f.upload(second), CheckpointUpload::Sent);
    // On the server: the newest work, opened with its key.
    let got = f.download().await;
    assert_eq!(got.checkpoint.seq, second);
    let bundle = got
        .files
        .iter()
        .find(|x| x.name == checkpoint::capture::BUNDLE_FILE)
        .unwrap();
    let local = f.shelf.load(&s, second).unwrap();
    assert_eq!(bundle.bytes, std::fs::read(local.bundle()).unwrap());
    // The test server starts a repository at the default, code and requests: the conversation
    // doesn't leave the machine.
    assert!(got.files.iter().all(|x| x.name != CONVERSATION_FILE));
    assert_eq!(got.facts["mode"], "requests");
    // Nothing more to send, and one file opened to know it: the newest one's record.
    let begins = f.fake.count("checkpoint_begin");
    let opened = f.shelf.opened();
    assert_eq!(f.pass(T + 3_000).await.unwrap(), transfer::Pass::default());
    assert_eq!(f.shelf.opened(), opened + 1);
    assert_eq!(f.fake.count("checkpoint_begin"), begins);

    // The network is down: the next one stays waiting, and is sent when it is back.
    let third = f.save("fn login() { 3 }\n", T + 4_000, None);
    f.fake.set_reachable(false);
    assert!(matches!(f.pass(T + 5_000).await, Err(Stop::NoAnswer(_))));
    assert_eq!(f.upload(third), CheckpointUpload::Waiting);
    f.fake.set_reachable(true);
    let done = f.pass(T + 6_000).await.unwrap();
    assert_eq!(done.sent, [(s.clone(), third)]);
    assert_eq!(f.download().await.checkpoint.seq, third);
}

/// A session that stopped at a limit takes no new work, and its work is still saved: a takeover
/// goes on from there.
#[tokio::test]
async fn a_session_that_stopped_at_a_limit_still_saves() {
    let f = Fixture::new("limit").await;
    f.local.record(
        &f.repo,
        api::requests::ChangeBody::SessionEvent {
            session: f.session.clone(),
            agent: api::Word(Agent::ClaudeCode),
            external_id: format!("conv-{}", f.session),
            generation: 1,
            attended: true,
            event: api::Word(rules::session::HookEvent::TurnFailed),
            reason: Some(api::Word(rules::session::PauseReason::RateLimit)),
            title: None,
            limit_resets_at: None,
            child: false,
        },
        testkit::NOW.into(),
    );
    f.round().await;
    let seq = f.save("fn login() { 1 }\n", T, None);
    let done = f.pass(T + 1_000).await.unwrap();
    assert_eq!(done.sent, [(f.session.as_str().to_owned(), seq)]);
    assert_eq!(f.download().await.checkpoint.seq, seq);
}

#[tokio::test]
async fn the_repository_setting_decides_what_leaves_the_machine() {
    let f = Fixture::new("setting").await;
    let s = f.session.as_str().to_owned();
    f.fake
        .set_checkpoints(&f.server_repo(), CheckpointSetting::Off);
    let off = f.save("fn login() { 1 }\n", T, None);
    let done = f.pass(T + 1_000).await.unwrap();
    assert_eq!(done.skipped, [(s.clone(), off)]);
    assert_eq!(f.upload(off), CheckpointUpload::Skipped);
    assert_eq!(f.fake.count("checkpoint_begin"), 0);

    // Conversations on: the conversation goes too, redacted, and opens on the reader.
    let mut agent = testkit::fake_agent::FakeAgent::new(&f.root.join("t"), "conv-1");
    agent.user("Fix the login page.");
    agent.say("Done; the tests pass.");
    f.fake
        .set_checkpoints(&f.server_repo(), CheckpointSetting::Conversation);
    let talk = f.save("fn login() { 2 }\n", T + 2_000, Some(&agent.transcript));
    let done = f.pass(T + 3_000).await.unwrap();
    assert_eq!(done.sent, [(s.clone(), talk)]);
    let got = f.download().await;
    assert_eq!(got.facts["mode"], "conversation");
    let file = got
        .files
        .iter()
        .find(|x| x.name == CONVERSATION_FILE)
        .expect("the conversation");
    let t = checkpoint::transcript::from_team(&file.bytes).unwrap();
    assert!(!t.entries.is_empty(), "{t:?}");
}

/// The default for a new repository: the code, and what the person typed in its own file, which
/// only the person and whoever continues the work read. The facts, which every member reads,
/// keep no text, and the agent's answers stay on the machine.
#[tokio::test]
async fn requests_mode_sends_what_the_person_typed_in_its_own_file() {
    let f = Fixture::new("requests").await;
    let s = f.session.as_str().to_owned();
    let mut agent = testkit::fake_agent::FakeAgent::new(&f.root.join("t"), "conv-req");
    agent.user("Fix the login page. Keep the old API.");
    agent.say("Done; the tests pass.");
    let asked = f.save("fn login() { 1 }\n", T, Some(&agent.transcript));
    let done = f.pass(T + 1_000).await.unwrap();
    assert_eq!(done.sent, [(s.clone(), asked)]);
    let got = f.download().await;
    assert_eq!(got.facts["mode"], "requests");
    let facts = got.facts.to_string();
    assert!(!facts.contains("Fix the login page."), "{facts}");
    assert!(!facts.contains("Done; the tests pass."), "{facts}");
    assert!(got.files.iter().all(|x| x.name != CONVERSATION_FILE));
    let file = got
        .files
        .iter()
        .find(|x| x.name == rules::checkpoint::REQUESTS_FILE)
        .expect("the requests");
    assert!(!String::from_utf8_lossy(&file.bytes).contains("Done; the tests pass."));
    let r = checkpoint::requests::from_team(&file.bytes).unwrap();
    // The conversation's message, then the prompt only the hook saw (the fixture's).
    assert_eq!(
        r.user_messages,
        [
            "Fix the login page. Keep the old API.",
            "Fix the login page"
        ]
    );

    // Lowered to code only: the next checkpoint carries no requests.
    f.fake
        .set_checkpoints(&f.server_repo(), CheckpointSetting::Code);
    let code = f.save("fn login() { 2 }\n", T + 2_000, Some(&agent.transcript));
    f.pass(T + 3_000).await.unwrap();
    let got = f.download().await;
    assert_eq!(got.checkpoint.seq, code);
    assert!(
        got.files
            .iter()
            .all(|x| !rules::checkpoint::is_conversation_file(&x.name))
    );
}

#[tokio::test]
async fn the_plan_is_sent_in_code_only_mode_and_the_conversation_is_not() {
    let f = Fixture::new("plan").await;
    let s = f.session.as_str().to_owned();
    let mut agent = testkit::fake_agent::FakeAgent::new(&f.root.join("t"), "conv-plan");
    agent.user("Fix the login page.");
    agent.say("Done; the tests pass.");
    let plan = "# Plan\n\n## Steps\n\n- [x] Read the login page\n- [ ] Add tests\n";
    // "Code only": the plan goes, the conversation and the prompts don't.
    f.fake
        .set_checkpoints(&f.server_repo(), CheckpointSetting::Code);
    let code = f.save_with_plan("fn login() { 1 }\n", T, Some(&agent.transcript), Some(plan));
    let done = f.pass(T + 1_000).await.unwrap();
    assert_eq!(done.sent, [(s.clone(), code)]);
    let got = f.download().await;
    assert_eq!(got.facts["mode"], "code");
    let sent = got
        .files
        .iter()
        .find(|x| x.name == checkpoint::shelf::PLAN_FILE)
        .expect("plan.md in code only mode");
    assert_eq!(sent.bytes, plan.as_bytes());
    assert!(got.files.iter().all(|x| x.name != CONVERSATION_FILE));
    assert!(!got.facts.to_string().contains("Fix the login page."));

    // Conversations on: both go.
    f.fake
        .set_checkpoints(&f.server_repo(), CheckpointSetting::Conversation);
    let talk = f.save_with_plan(
        "fn login() { 2 }\n",
        T + 2_000,
        Some(&agent.transcript),
        Some(plan),
    );
    let done = f.pass(T + 3_000).await.unwrap();
    assert_eq!(done.sent, [(s.clone(), talk)]);
    let got = f.download().await;
    let names: Vec<&str> = got.files.iter().map(|x| x.name.as_str()).collect();
    assert!(names.contains(&checkpoint::shelf::PLAN_FILE), "{names:?}");
    assert!(names.contains(&CONVERSATION_FILE), "{names:?}");

    // A session without a plan sends no plan file.
    let none = f.save("fn login() { 3 }\n", T + 4_000, None);
    f.pass(T + 5_000).await.unwrap();
    let got = f.download().await;
    assert_eq!(got.checkpoint.seq, none);
    assert!(
        got.files
            .iter()
            .all(|x| x.name != checkpoint::shelf::PLAN_FILE)
    );
}

#[tokio::test]
async fn a_checkpoint_deleted_here_is_deleted_on_the_server_after_a_crash_too() {
    use checkpoint::shelf::Deleted;
    let f = Fixture::new("delete").await;
    let s = f.session.as_str().to_owned();
    let seq = f.save("fn login() { 1 }\n", T, None);
    f.pass(T + 1_000).await.unwrap();
    assert_eq!(
        f.fake.checkpoint_state(&f.session, seq),
        Some(rules::checkpoint::CheckpointState::Stored)
    );
    // The person deletes it while the server can't be reached: gone here, waiting there.
    f.fake.set_reachable(false);
    assert_eq!(
        f.shelf.withdraw(&s, seq, Millis(T + 2_000)).unwrap(),
        Deleted::ServerToo
    );
    assert!(f.shelf.load(&s, seq).is_none());
    assert!(matches!(f.pass(T + 3_000).await, Err(Stop::NoAnswer(_))));
    assert_eq!(f.shelf.withdrawals(), [(s.clone(), seq)]);
    // The core dies and starts again (a new shelf over the same folder): its first pass
    // finishes the delete.
    f.fake.set_reachable(true);
    let shelf = Shelf::new(f.root.join("checkpoints"));
    let done = transfer::pass(f.local.as_ref(), &f.server, &shelf, Millis(T + 4_000))
        .await
        .unwrap();
    assert_eq!(done.withdrawn, [(s.clone(), seq)]);
    assert_eq!(
        f.fake.checkpoint_state(&f.session, seq),
        Some(rules::checkpoint::CheckpointState::Deleting)
    );
    assert!(shelf.withdrawals().is_empty());
    // Nothing more to do, and nothing is sent again.
    let deletes = f.fake.count("checkpoint_delete");
    assert_eq!(f.pass(T + 5_000).await.unwrap(), transfer::Pass::default());
    assert_eq!(f.fake.count("checkpoint_delete"), deletes);
    assert_eq!(f.fake.count("checkpoint_begin"), 1);
}

/// Nobody looks under a sent checkpoint again, so one that is still waiting must not get there:
/// while an older one can't be settled, because a hook is saving, the newest waits too.
#[tokio::test]
async fn the_newest_checkpoint_waits_while_an_older_one_is_locked() {
    let f = Fixture::new("locked").await;
    let s = f.session.as_str().to_owned();
    let first = f.save("fn login() { 1 }\n", T, None);
    let second = f.save("fn login() { 2 }\n", T + 1_000, None);
    let lock = std::fs::File::options()
        .write(true)
        .open(f.root.join("checkpoints").join(&s).join(".lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut held = Some(lock);
    // The hook is done as soon as the pass asks for the repository's setting: after the older
    // one was tried, before anything of the newest is made.
    let asked = f.fake.count("settings");
    let pass = f.pass(T + 2_000);
    tokio::pin!(pass);
    let done = loop {
        tokio::select! {
            biased;
            done = &mut pass => break done.unwrap(),
            () = tokio::task::yield_now() => {
                if f.fake.count("settings") > asked {
                    held = None;
                }
            }
        }
    };
    assert_eq!(done, transfer::Pass::default());
    assert_eq!(f.upload(first), CheckpointUpload::Waiting);
    assert_eq!(f.upload(second), CheckpointUpload::Waiting);
    drop(held);
    let done = f.pass(T + 3_000).await.unwrap();
    assert_eq!(done.skipped, [(s.clone(), first)]);
    assert_eq!(done.sent, [(s.clone(), second)]);
}

/// While one session's checkpoint is sent, another one of the repository works and saves: its
/// event waits in the outbox, and so its checkpoint does too.
#[tokio::test]
async fn a_checkpoint_saved_while_another_is_sent_waits_for_its_events() {
    let f = Fixture::new("during").await;
    // A pass goes over the sessions in the order of their ids.
    let mut two = [
        f.session.clone(),
        f.local.start_session(&f.repo, testkit::NOW.into()).0,
    ];
    two.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    let [first, then] = two;
    f.round().await;
    f.save_of(&then, "fn login() { 1 }\n", T, None, None);
    f.pass(T + 1_000).await.unwrap();

    let one = f.save_of(&first, "fn login() { 2 }\n", T + 2_000, None, None);
    let begins = f.fake.count("checkpoint_begin");
    let mut saved = None;
    let pass = f.pass(T + 3_000);
    tokio::pin!(pass);
    let done = loop {
        tokio::select! {
            biased;
            done = &mut pass => break done.unwrap(),
            () = tokio::task::yield_now() => {
                if saved.is_none() && f.fake.count("checkpoint_begin") > begins {
                    let body = ChangeBody::SessionEvent {
                        session: then.clone(),
                        agent: api::Word(Agent::ClaudeCode),
                        external_id: format!("conv-{then}"),
                        generation: 1,
                        attended: true,
                        event: api::Word(HookEvent::Prompt),
                        reason: None,
                        title: None,
                        limit_resets_at: None,
                        child: false,
                    };
                    f.local.record(&f.repo, body, Millis(T + 3_000));
                    let text = "fn login() { 3 }\n";
                    saved = Some(f.save_of(&then, text, T + 3_000, None, None));
                }
            }
        }
    };
    let two = saved.expect("saved during the pass");
    assert_eq!(done.sent, [(first.as_str().to_owned(), one)]);
    assert_eq!(f.upload_of(&then, two), CheckpointUpload::Waiting);
    // The next round sends the event, and then the checkpoint.
    f.round().await;
    let done = f.pass(T + 4_000).await.unwrap();
    assert_eq!(done.sent, [(then.as_str().to_owned(), two)]);
}

/// An older checkpoint that can never be sent, because it lost its facts, holds nothing back.
#[tokio::test]
async fn the_newest_checkpoint_is_sent_over_one_that_lost_its_facts() {
    let f = Fixture::new("lost").await;
    let s = f.session.as_str().to_owned();
    let first = f.save("fn login() { 1 }\n", T, None);
    let second = f.save("fn login() { 2 }\n", T + 1_000, None);
    let third = f.save("fn login() { 3 }\n", T + 2_000, None);
    let lost = f.shelf.load(&s, first).unwrap().dir;
    std::fs::remove_file(lost.join("facts.json")).unwrap();
    let done = f.pass(T + 3_000).await.unwrap();
    assert_eq!(done.skipped, [(s.clone(), second)]);
    assert_eq!(done.sent, [(s.clone(), third)]);
}

#[tokio::test]
async fn checkpoints_of_a_session_that_may_not_send_are_not_opened() {
    let mut f = Fixture::new("may-not").await;
    // A repository of this machine only.
    let alone = f.local.add_repository("github:1002", "notes");
    let teams = f.session.clone();
    f.session = f.local.start_session(&alone, testkit::NOW.into()).0;
    f.save("fn login() { 1 }\n", T, None);
    let kept = f.save("fn login() { 2 }\n", T + 1_000, None);
    let opened = f.shelf.opened();
    assert_eq!(f.pass(T + 2_000).await.unwrap(), transfer::Pass::default());
    assert_eq!(f.shelf.opened(), opened);
    assert_eq!(f.upload(kept), CheckpointUpload::Waiting);

    // A team whose cloud ended.
    f.session = teams;
    let s = f.session.as_str().to_owned();
    let first = f.save("fn login() { 3 }\n", T + 3_000, None);
    let second = f.save("fn login() { 4 }\n", T + 4_000, None);
    let waits = CloudWaits::default();
    let ended = rules::Refusal::new(rules::Code::CloudEnded);
    waits.ended(
        &f.team,
        api::ErrorBody::from_refusal(&ended, None),
        Millis(T + 5_000),
    );
    let pass = |at| {
        transfer::pass_waiting(
            f.local.as_ref(),
            &f.server,
            &f.shelf,
            Millis(T + at),
            &waits,
        )
    };
    let opened = f.shelf.opened();
    assert_eq!(pass(5_000).await.unwrap(), transfer::Pass::default());
    assert_eq!(f.shelf.opened(), opened);
    // The cloud is on again: all of it goes, in order.
    waits.ended_wait(&f.team);
    let done = pass(6_000).await.unwrap();
    assert_eq!(done.skipped, [(s.clone(), first)]);
    assert_eq!(done.sent, [(s.clone(), second)]);
}
