//! What a join carries of a repository's past, on the real local store against the test
//! server: into the person's own workspace a past session's head goes with the join and its
//! newest checkpoint is sent afterwards; into a team "only from now on" the session stays
//! behind, and none of its checkpoints is ever sent.

use api::{MachineId, SessionId, Word};
use checkpoint::{Shelf, Take};
use local_core::net::{NetConfig, Server, http_client};
use local_core::stored::StoreLocal;
use local_core::sync::Sync;
use local_core::transfer;
use rules::Millis;
use rules::checkpoint::{CheckpointMode, CheckpointUpload};
use rules::moves::MoveHistory;
use rules::repository::Home;
use rules::session::{Agent, HookEvent};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use store::{Event, Store};
use testkit::server::{FakeServer, new_id};

static CLOCK: AtomicI64 = AtomicI64::new(0);

fn now() -> Millis {
    Millis(CLOCK.load(Ordering::SeqCst))
}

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

fn work(root: &Path) -> PathBuf {
    let work = root.join("shop");
    std::fs::create_dir_all(work.join("src")).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("src/login.rs"), "fn login() {}\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "first"]);
    work
}

fn event(external_id: &str, kind: HookEvent, seq: i64) -> Event {
    Event {
        root_key: "github:1001".into(),
        repository_name: "shop".into(),
        agent: Word(Agent::ClaudeCode),
        external_id: external_id.into(),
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
    }
}

/// A past session with one checkpoint, then a join to the person's own workspace (`true`) or a
/// team "only from now on"; the session's id, whether its checkpoint was sent, and how many of the
/// checkpoint's files the pass opened.
async fn join_with_a_past_session(
    to_workspace: bool,
) -> (FakeServer, SessionId, CheckpointUpload, u64) {
    let root = std::env::temp_dir().join(format!("join-past-{}", new_id()));
    std::fs::create_dir_all(&root).unwrap();
    let fake = FakeServer::start().await;
    CLOCK.store(fake.clock.now().0, Ordering::SeqCst);
    let ana = fake.add_person("Ana");
    let workspace = fake.add_workspace(&ana);
    let acme = fake.add_team(&ana);
    let mut store = Store::open_in_memory().unwrap();
    let machine = store.machine_id(now()).unwrap();
    let token = fake.add_machine(&ana, &MachineId::new(&machine), "mac");
    store
        .save_teams(
            &[store::TeamCacheRow {
                id: workspace.as_str().into(),
                name: "Ana".into(),
                role: rules::people::Role::Owner,
                is_personal: true,
                updated_at: now(),
                cloud: None,
            }],
            now(),
        )
        .unwrap();
    let session = store
        .apply_event(&event("conv-1", HookEvent::Start, 1), now())
        .unwrap()
        .session
        .unwrap();
    store
        .apply_event(&event("conv-1", HookEvent::End, 2), now())
        .unwrap();
    let shelf = Shelf::new(root.join("checkpoints"));
    let folder = work(&root);
    let redactor = checkpoint::redact::Redactor::new();
    let seq = shelf
        .take(Take {
            session: &session.id,
            agent: Agent::ClaudeCode,
            item: None,
            mode: CheckpointMode::Code,
            now: now(),
            folder: &folder,
            transcript_path: None,
            hook_prompts: vec![],
            redactor: &redactor,
            plan: None,
        })
        .unwrap()
        .seq();
    let repo = session.repository_id.clone();
    let team = if to_workspace { &workspace } else { &acme };
    store
        .start_join_with(&repo, team.as_str(), &[], MoveHistory::FromNow, now())
        .unwrap();
    let local = Arc::new(StoreLocal::new(store, now));
    let server = Server::new(
        http_client(&NetConfig::default()).unwrap(),
        &fake.url,
        Some(token),
    );
    Sync::new(local.clone(), server.clone())
        .round()
        .await
        .unwrap();
    assert_eq!(
        local.with(|s, now| s.repository(&repo, now)).unwrap().home,
        Home::Team
    );
    let before = shelf.opened();
    transfer::pass(local.as_ref(), &server, &shelf, now())
        .await
        .unwrap();
    let opened = shelf.opened() - before;
    let upload = shelf
        .upload_record(&session.id, seq)
        .and_then(|r| r.upload())
        .unwrap();
    // Git's object files are read-only, which some Windows won't delete as they are.
    platform::remove_tree(&root).unwrap();
    (fake, SessionId::new(&session.id), upload, opened)
}

#[tokio::test]
async fn a_join_to_the_workspace_carries_a_past_session_and_sends_its_newest_checkpoint() {
    let (fake, session, upload, _) = join_with_a_past_session(true).await;
    assert_eq!(fake.session_carried(&session), Some(true));
    assert_eq!(upload, CheckpointUpload::Sent);
    assert_eq!(fake.count("checkpoint_begin"), 1);
}

#[tokio::test]
async fn a_join_to_a_team_from_now_on_leaves_the_past_session_and_its_checkpoints_here() {
    let (fake, session, upload, opened) = join_with_a_past_session(false).await;
    assert_eq!(fake.session_carried(&session), None);
    assert_eq!(upload, CheckpointUpload::Waiting);
    assert_eq!(fake.count("checkpoint_begin"), 0);
    assert_eq!(opened, 0);
}
