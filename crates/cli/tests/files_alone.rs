//! Project files on one machine with no server and no sign-in (plan 07, 11.9): a session's plan
//! is saved into the folder, a tool writes a file twice, and `agent-sync files` shows the
//! history, restores the first version and says the files are only on this machine.

use api::Word;
use local_core::mcp::Mcp;
use local_core::stored::StoreLocal;
use rules::Millis;
use rules::session::{Agent, HookEvent};
use serde_json::json;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> Millis {
    Millis(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    )
}

struct Place {
    root: PathBuf,
}

impl Place {
    fn new() -> Place {
        let root =
            std::env::temp_dir().join(format!("as-files-alone-{}-{}", std::process::id(), now().0));
        std::fs::create_dir_all(root.join("shop").join(".git")).unwrap();
        Place { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn folders(&self) -> platform::Folders {
        let vars = platform::Vars {
            agent_sync_home: Some(self.home()),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        platform::Folders::resolve(platform::Os::current(), &vars).unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_agent-sync"))
            .args(args)
            .current_dir(self.root.join("shop"))
            .env(platform::HOME_VARIABLE, self.home())
            // Never the system's keychain in a test.
            .env(platform::secrets::SECRETS_VARIABLE, "file")
            .env_remove("AGENT_SYNC_SESSION")
            .output()
            .unwrap()
    }

    fn store(&self) -> store::Store {
        let folders = self.folders();
        std::fs::create_dir_all(folders.data()).unwrap();
        store::Store::open(&folders.data().join(store::FILE_NAME)).unwrap()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn one_machine_with_no_server_keeps_files_plans_and_history() {
    let place = Place::new();
    let folders = place.folders();
    // A session starts in the repository: its key is its folder, as a repository with no
    // remote has.
    let root_key = format!(
        "path:{}",
        place.root.join("shop").canonicalize().unwrap().display()
    );
    let mut store = place.store();
    let event = store::Event {
        root_key: root_key.clone(),
        repository_name: "shop".into(),
        agent: Word(Agent::ClaudeCode),
        external_id: "conv-1".into(),
        parent_id: None,
        event: Word(HookEvent::Start),
        reason: None,
        attended: None,
        at: now().0,
        seq: 1,
        paths: vec![],
        title: None,
        repeat_key: None,
        ran_shell: false,
        carries_context: true,
        transcript_path: None,
        prompt: None,
        folder: None,
    };
    let session = store.apply_event(&event, now()).unwrap().session.unwrap();

    // The session's plan is saved into the project folder.
    let saved = local_core::files::save_session_plan(
        &mut store,
        &folders,
        &session.id,
        "# Plan\n\n- [ ] Write the CSV writer\n",
        now(),
    )
    .unwrap()
    .expect("saved");
    assert!(saved.path.starts_with("personal/plans/"), "{}", saved.path);
    assert_eq!(
        std::fs::read_to_string(&saved.full_path).unwrap(),
        "# Plan\n\n- [ ] Write the CSV writer\n"
    );
    // The same text again changes nothing.
    assert!(
        local_core::files::save_session_plan(
            &mut store,
            &folders,
            &session.id,
            "# Plan\n\n- [ ] Write the CSV writer\n",
            now(),
        )
        .unwrap()
        .is_none()
    );

    // A tool writes a file twice.
    let local = StoreLocal::new(store, now);
    local.keep_files_in(folders.clone());
    let mcp = Mcp {
        api: &local,
        now,
        new_id: local_core::files::new_id,
    };
    let (status, first) = mcp
        .call(
            "sync_file_write",
            json!({"session": session.handle, "path": "notes.md", "text": "first"}),
        )
        .unwrap();
    assert_eq!(status, 200, "{first}");
    let (status, second) = mcp
        .call(
            "sync_file_write",
            json!({"session": session.handle, "path": "notes.md", "text": "second", "seen": first["file"]["seen"]}),
        )
        .unwrap();
    assert_eq!(status, 200, "{second}");
    drop(local);

    let history = place.run(&["files", "history", "notes.md"]);
    assert!(history.status.success(), "{}", text(&history.stderr));
    let lines: Vec<String> = text(&history.stdout).lines().map(str::to_owned).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("2 "), "{lines:?}");
    assert!(lines[1].starts_with("1 "), "{lines:?}");

    let restore = place.run(&["files", "restore", "notes.md", "--version", "1"]);
    assert!(restore.status.success(), "{}", text(&restore.stderr));
    let folder = saved.full_path.ancestors().nth(3).unwrap().to_path_buf();
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.md")).unwrap(),
        "first"
    );

    let status = place.run(&["files"]);
    assert!(status.status.success(), "{}", text(&status.stderr));
    let out = text(&status.stdout);
    assert!(out.contains("Only on this machine"), "{out}");
    assert!(out.contains("shop"), "{out}");
}

#[test]
fn a_decision_run_by_an_agent_is_refused() {
    let place = Place::new();
    let root_key = format!(
        "path:{}",
        place.root.join("shop").canonicalize().unwrap().display()
    );
    let mut store = place.store();
    let event = store::Event {
        root_key,
        repository_name: "shop".into(),
        agent: Word(Agent::ClaudeCode),
        external_id: "conv-1".into(),
        parent_id: None,
        event: Word(HookEvent::Start),
        reason: None,
        attended: None,
        at: now().0,
        seq: 1,
        paths: vec![],
        title: None,
        repeat_key: None,
        ran_shell: false,
        carries_context: true,
        transcript_path: None,
        prompt: None,
        folder: None,
    };
    let session = store.apply_event(&event, now()).unwrap().session.unwrap();
    // This test process stands for the coding tool: the command runs below it.
    let me = platform::process_info(std::process::id()).expect("this process");
    store
        .note_tool_process(
            &session.id,
            store::ToolProcess {
                pid: me.pid,
                started: me.started,
            },
            now(),
        )
        .unwrap();
    drop(store);
    let out = place.run(&["files", "project", "shop-notes"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    assert!(
        text(&out.stderr).contains("Ask your person to run this."),
        "{}",
        text(&out.stderr)
    );
    // Reading is not deciding.
    let out = place.run(&["files", "status"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
}
