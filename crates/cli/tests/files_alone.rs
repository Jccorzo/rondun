//! Project files on one machine with no server and no sign-in (plan 07, 11.9): `rondun
//! checkpoint save` puts a session's plan into the folder, a tool writes a file twice, and
//! `rondun files` shows the history, restores the first version and says the files are only
//! on this machine. Also the plan file's own moves (11.4): an edited plan is never overwritten,
//! and the file keeps its name when the session takes an item later.

mod person;

use api::Word;
use local_core::mcp::Mcp;
use local_core::stored::StoreLocal;
use rules::Millis;
use rules::session::{Agent, HookEvent};
use serde_json::json;
use std::path::{Path, PathBuf};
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
        // A counter too: tests that start in the same millisecond must not share a folder.
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "as-files-alone-{}-{}-{n}",
            std::process::id(),
            now().0
        ));
        let place = Place { root };
        let shop = place.root.join("shop");
        std::fs::create_dir_all(&shop).unwrap();
        std::fs::create_dir_all(place.person()).unwrap();
        // A real repository with one commit and no remote: `checkpoint save` needs one.
        std::fs::write(shop.join("README.md"), "shop\n").unwrap();
        place.git(&["init", "-q", "-b", "main"]);
        place.git(&["add", "-A"]);
        place.git(&["commit", "-q", "-m", "start"]);
        place
    }

    /// The person's own home folder: a temporary one, never the real one.
    fn person(&self) -> PathBuf {
        self.root.join("person")
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(self.root.join("shop"))
            .env("HOME", self.person())
            .env("USERPROFILE", self.person())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test Person")
            .env("GIT_AUTHOR_EMAIL", "person@company.test")
            .env("GIT_COMMITTER_NAME", "Test Person")
            .env("GIT_COMMITTER_EMAIL", "person@company.test")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
    }

    /// A Claude Code conversation file with these lines.
    fn transcript(&self, lines: &[serde_json::Value]) -> PathBuf {
        let path = self.root.join("conversation.jsonl");
        let mut body = String::new();
        for l in lines {
            body.push_str(&l.to_string());
            body.push('\n');
        }
        std::fs::write(&path, body).unwrap();
        path
    }

    /// `rondun checkpoint save` for the session, as the stop hook runs it. Where the
    /// session's plan was saved in the project folder, when it was.
    fn save(&self, session: &str, transcript: &Path) -> Option<PathBuf> {
        let out = self.run(&[
            "checkpoint",
            "save",
            "--session",
            session,
            "--agent",
            "claude-code",
            "--transcript",
            transcript.to_str().unwrap(),
        ]);
        let said = text(&out.stdout);
        assert!(out.status.success(), "{said}{}", text(&out.stderr));
        assert!(
            !text(&out.stderr).contains("wasn't saved"),
            "{}",
            text(&out.stderr)
        );
        said.lines().find_map(|l| {
            l.strip_prefix("Saved the session's plan as ")
                .and_then(|p| p.strip_suffix('.'))
                .map(PathBuf::from)
        })
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn folders(&self) -> platform::Folders {
        let vars = platform::Vars {
            rondun_home: Some(self.home()),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        platform::Folders::resolve(platform::Os::current(), &vars).unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_rondun"))
            .args(args)
            .output()
            .unwrap()
    }

    fn command(&self, program: &str) -> Command {
        let mut command = person::command(program);
        command
            .current_dir(self.root.join("shop"))
            .env("HOME", self.person())
            .env("USERPROFILE", self.person())
            .env(platform::HOME_VARIABLE, self.home())
            // Never the system's keychain in a test.
            .env(platform::secrets::SECRETS_VARIABLE, "file")
            .env_remove("RONDUN_SESSION");
        command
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

/// A plan the person approved, shown with ExitPlanMode at `at` (`hh:mm`).
fn approved_plan(id: &str, plan: &str, at: &str) -> [serde_json::Value; 2] {
    [
        json!({"type":"assistant","timestamp":format!("2026-12-13T{at}:00Z"),"message":{"role":"assistant","content":[
            {"type":"tool_use","id":id,"name":"ExitPlanMode","input":{"plan": plan}}]}}),
        json!({"type":"user","timestamp":format!("2026-12-13T{at}:01Z"),"message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":id,"content":"User has approved your plan. You can now start coding."}]}}),
    ]
}

/// A step made with TaskCreate at `at`.
fn task(n: u32, subject: &str, at: &str) -> [serde_json::Value; 2] {
    let id = format!("tc{n}");
    [
        json!({"type":"assistant","timestamp":format!("2026-12-13T{at}:00Z"),"message":{"role":"assistant","content":[
            {"type":"tool_use","id":id,"name":"TaskCreate","input":{"subject":subject,"description":"","activeForm":subject}}]}}),
        json!({"type":"user","timestamp":format!("2026-12-13T{at}:01Z"),"message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":id,"content":format!("Task #{n} created successfully: {subject}")}]},
            "toolUseResult":{"task":{"id":n.to_string(),"subject":subject}}}),
    ]
}

/// A step marked done with TaskUpdate at `at`.
fn done(n: u32, at: &str) -> [serde_json::Value; 2] {
    let id = format!("tu{n}");
    [
        json!({"type":"assistant","timestamp":format!("2026-12-13T{at}:00Z"),"message":{"role":"assistant","content":[
            {"type":"tool_use","id":id,"name":"TaskUpdate","input":{"taskId":n.to_string(),"status":"completed"}}]}}),
        json!({"type":"user","timestamp":format!("2026-12-13T{at}:01Z"),"message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":id,"content":format!("Updated task #{n} status")}]}}),
    ]
}

/// A session of Claude Code started in the place's repository.
fn start_session(place: &Place) -> store::SessionRow {
    // `/` between names, as the hooks write a path key on every system.
    let root_key = format!(
        "path:{}",
        platform::canonical_path(&place.root.join("shop"))
            .unwrap()
            .display()
            .to_string()
            .replace('\\', "/")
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
    store.apply_event(&event, now()).unwrap().session.unwrap()
}

#[test]
fn one_machine_with_no_server_keeps_files_plans_and_history() {
    let place = Place::new();
    let folders = place.folders();
    // A session starts in the repository: its key is its folder, as a repository with no
    // remote has.
    // `/` between names, as the hooks write a path key on every system.
    let root_key = format!(
        "path:{}",
        platform::canonical_path(&place.root.join("shop"))
            .unwrap()
            .display()
            .to_string()
            .replace('\\', "/")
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
    let session = store.apply_event(&event, now()).unwrap().session.unwrap();

    // The session's plan is saved into the project folder by `checkpoint save`, the way the
    // stop hook runs it.
    drop(store);
    let plan_lines = [
        approved_plan("e1", "# CSV\n\nWrite the CSV writer.", "15:02"),
        task(1, "Write the CSV writer", "15:03"),
    ]
    .concat();
    let transcript = place.transcript(&plan_lines);
    let saved = place
        .save(&session.id, &transcript)
        .expect("the plan was saved");
    let folder = saved.ancestors().nth(3).unwrap().to_path_buf();
    let path = saved
        .strip_prefix(&folder)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    assert!(path.starts_with("personal/plans/"), "{path}");
    let plan = std::fs::read_to_string(&saved).unwrap();
    assert!(plan.starts_with("# Plan\n"), "{plan}");
    assert!(plan.contains("Write the CSV writer."), "{plan}");
    assert!(plan.contains("- [ ] Write the CSV writer"), "{plan}");
    // The same conversation again, later: nothing changes.
    assert_eq!(place.save(&session.id, &transcript), None);
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), plan);
    let store = place.store();

    // A tool writes a file twice.
    let local = StoreLocal::new(store, now);
    local.keep_files_in(folders.clone());
    let mcp = Mcp {
        api: &local,
        now,
        new_id: local_core::files::new_id,
        folder: None,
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
fn a_saved_plan_the_person_edited_is_never_overwritten() {
    let place = Place::new();
    let session = start_session(&place);
    let mut lines = [
        approved_plan("e1", "Write the CSV writer.", "15:02"),
        task(1, "Write the CSV writer", "15:03"),
    ]
    .concat();
    let first = place
        .save(&session.id, &place.transcript(&lines))
        .expect("saved");

    // The person writes their own notes into the saved plan. The agent has nothing new to save:
    // no second file.
    std::fs::write(&first, "My own notes on the plan.\n").unwrap();
    assert_eq!(place.save(&session.id, &place.transcript(&lines)), None);
    assert_eq!(
        std::fs::read_dir(first.parent().unwrap()).unwrap().count(),
        1
    );
    // Then it finishes a step.
    lines.extend(done(1, "15:10"));
    let second = place
        .save(&session.id, &place.transcript(&lines))
        .expect("the plan goes on");
    assert_ne!(second, first);
    assert_eq!(second.parent(), first.parent());
    assert_eq!(
        std::fs::read_to_string(&first).unwrap(),
        "My own notes on the plan.\n"
    );
    assert!(
        std::fs::read_to_string(&second)
            .unwrap()
            .contains("- [x] Write the CSV writer")
    );

    // Later saves go on in the new file, and the person's file stays as they left it.
    lines.extend(task(2, "Add tests", "15:20"));
    let third = place
        .save(&session.id, &place.transcript(&lines))
        .expect("saved");
    assert_eq!(third, second);
    assert!(
        std::fs::read_to_string(&third)
            .unwrap()
            .contains("- [ ] Add tests")
    );
    assert_eq!(
        std::fs::read_to_string(&first).unwrap(),
        "My own notes on the plan.\n"
    );
}

#[test]
fn the_plan_file_keeps_its_name_when_the_session_takes_an_item_later() {
    let place = Place::new();
    let session = start_session(&place);
    let mut lines = [
        approved_plan("e1", "Write the CSV writer.", "15:02"),
        task(1, "Write the CSV writer", "15:03"),
    ]
    .concat();
    let first = place
        .save(&session.id, &place.transcript(&lines))
        .expect("saved");
    let name = first.file_name().unwrap().to_string_lossy().into_owned();
    // Named after the session, as it holds no item yet.
    assert!(
        name.contains(session.handle.trim_start_matches("s_")),
        "{name}"
    );

    // The session takes an item, and its plan changes.
    let mut store = place.store();
    let item = store
        .add_local_item(&session.repository_id, "Export the orders to CSV", now())
        .unwrap();
    store
        .claim(
            &item,
            &session.id,
            None,
            rules::actions::Surface::Agent,
            now(),
        )
        .unwrap();
    drop(store);
    lines.extend(done(1, "15:10"));
    let second = place
        .save(&session.id, &place.transcript(&lines))
        .expect("saved");
    assert_eq!(second, first);
    let plan = std::fs::read_to_string(&second).unwrap();
    assert!(plan.contains("Export the orders to CSV"), "{plan}");
    assert!(plan.contains("- [x] Write the CSV writer"), "{plan}");
}

/// The hook `kind` of an agent's session in the folder `shop`, whose tool is this test process: a
/// command it runs is below that tool.
fn session_above(place: &Place, conversation: &str, kind: HookEvent, seq: i64) {
    // `/` between names, as the hooks write a path key on every system.
    let root_key = format!(
        "path:{}",
        platform::canonical_path(&place.root.join("shop"))
            .unwrap()
            .display()
            .to_string()
            .replace('\\', "/")
    );
    let mut store = place.store();
    let event = store::Event {
        root_key,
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
    let session = store.apply_event(&event, now()).unwrap().session.unwrap();
    let me = platform::process_info(std::process::id()).expect("this process");
    let tool = store::ToolProcess {
        pid: me.pid,
        started: me.started,
    };
    store.note_tool_process(&session.id, tool, now()).unwrap();
}

/// An agent sends the command to the background, by itself or through another program, and its shell
/// ends before the command looks who runs it. Nobody can tell then, so it isn't taken for a
/// person's.
#[test]
fn a_decision_run_in_the_background_is_refused() {
    // Windows doesn't say that a shell ended (`platform::Above::starter_unknown`).
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let place = Place::new();
    session_above(&place, "conv-1", HookEvent::Start, 1);
    let (said, done) = (place.root.join("said"), place.root.join("done"));
    for command in [
        r#"(ended; "$@" > "$said" 2>&1; echo $? > "$done") &"#,
        r#"(ended; exec "$@" > "$said" 2>&1) &"#,
        r#"(ended; perl -e 'system(@ARGV)' "$@" > "$said" 2>&1) &"#,
    ] {
        // `$$` is the shell that was started here, also in its subshells.
        let ended = "ended() { while kill -0 $$ 2> /dev/null; do sleep 0.01; done; }";
        let command = format!("{ended}\n{command}");
        let mut shell = place.command("/bin/sh");
        shell.args(["-c", &command, "sh", env!("CARGO_BIN_EXE_rondun")]);
        shell.args(["files", "setting", "--fetch-up-to", "30MiB"]);
        shell.env("said", &said).env("done", &done);
        assert!(shell.status().unwrap().success());
        let start = std::time::Instant::now();
        let heard = loop {
            let heard = std::fs::read_to_string(&said).unwrap_or_default();
            if heard.ends_with('\n') {
                break heard;
            }
            assert!(start.elapsed().as_secs() < 30, "{command}: {heard}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(heard.contains("Nothing says who runs it."), "{heard}");
        let _ = std::fs::remove_file(&said);
    }
    assert_eq!(std::fs::read_to_string(&done).unwrap().trim(), "2");
}

/// One tool can hold several sessions, or one that is over: ended by its person or taken over, while
/// its agent goes on. Whose command it is can't be told then, but it is no person's.
#[test]
fn a_decision_run_by_an_agent_is_refused() {
    let place = Place::new();
    let (start, end) = (HookEvent::Start, HookEvent::End);
    for (conversation, kind) in [
        ("conv-1", start),
        ("conv-2", start),
        ("conv-1", end),
        ("conv-2", end),
    ] {
        session_above(&place, conversation, kind, if kind == end { 2 } else { 1 });
        for decision in [
            &["files", "project", "shop-notes"][..],
            &["files", "share", "shop", "--team", "Acme"],
        ] {
            let out = place.run(decision);
            let said = text(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{conversation}: {said}");
            assert!(said.contains("Ask your person to run this."), "{said}");
        }
        // Reading is not deciding.
        let out = place.run(&["files", "status"]);
        assert!(out.status.success(), "{}", text(&out.stderr));
    }
}

/// `rondun files put` copies a plan as the tool writes one: an agent reads how its order was read,
/// and a shared plan with the name of a private one is not saved. A person is told nothing of the
/// order, and is refused the same.
#[test]
fn an_agent_that_puts_a_plan_is_told_how_its_order_was_read() {
    let place = Place::new();
    let draft = place.root.join("draft.md");
    let put = |text: &str, path: &str| {
        std::fs::write(&draft, text).unwrap();
        place.run(&["files", "put", draft.to_str().unwrap(), path])
    };
    let private = "# The till\n\nWaits for: personal/plans/prices.md\n";
    let out = put(private, "plans/by-a-person.md");
    assert_eq!(out.status.code(), Some(2));
    let said = text(&out.stderr);
    assert!(
        said.contains("A shared plan can’t name a private one."),
        "{said}"
    );
    let unknown = "# The till\n\nWaits for: plans/gone.md\n";
    let out = put(unknown, "plans/by-a-person.md");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let said = text(&out.stdout);
    assert_eq!(said.lines().count(), 1, "{said}");

    session_above(&place, "conv-1", HookEvent::Start, 1);
    let out = put("# Order online\n", "plans/order-online.md");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = put(
        "# The till\n\nWaits for: plans/order-online.md\nDone: the draft\n",
        "plans/till.md",
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let said = text(&out.stdout);
    assert_eq!(
        said.lines().skip(1).collect::<Vec<_>>(),
        [
            "It waits for “Order online”.",
            "A line `Done:` counts for nothing without a day. It says that the whole plan is \
             finished, as in `Done: 2026-12-24`."
        ],
        "{said}"
    );
    let out = put(private, "plans/stock.md");
    assert_eq!(out.status.code(), Some(2));
    let said = text(&out.stderr);
    assert!(said.contains("“personal/plans/prices.md” is one"), "{said}");
}
