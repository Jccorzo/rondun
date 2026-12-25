//! The project files at a hook, end to end (plan 07, 4.5, 6.4, 6.5 and 11.5): the real binary,
//! a temporary home, a real git checkout, the saved events of each tool, and the test team
//! server for a cloud sandbox.

use serde_json::Value;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use testkit::hooks::sample;
use testkit::server::{FakeServer, new_id};

const BIN: &str = env!("CARGO_BIN_EXE_rondun");
const LINE: &str = "Project files (not in git):";
const START: &str = "claude-code/session-start";
/// What Claude Code's settings of rondun send while an agent works: before an edit, and after the
/// tools of a step. It is never asked for a `PostToolUse`.
const BEFORE_WRITE: &str = "claude-code/pre-tool-use-write";
const AFTER_WRITE: &str = "claude-code/post-tool-batch-write";
const AFTER_COMMAND: &str = "claude-code/post-tool-batch-bash";

/// A temporary home and a git checkout named `shop`.
struct World {
    dir: PathBuf,
    env: Vec<(String, String)>,
}

struct Ran {
    out: String,
    err: String,
    code: i32,
}

fn git(top: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

impl World {
    fn new() -> World {
        let dir = std::env::temp_dir().join(format!("rondun-hook-files-{}", new_id()));
        std::fs::create_dir_all(dir.join("shop")).unwrap();
        std::fs::create_dir_all(dir.join("home/.rondun")).unwrap();
        let w = World {
            dir,
            env: Vec::new(),
        };
        git(&w.repo(), &["init", "-q"]);
        std::fs::write(w.repo().join("README.md"), "hi\n").unwrap();
        git(&w.repo(), &["add", "-A"]);
        git(&w.repo(), &["commit", "-q", "-m", "first"]);
        w
    }

    /// The same world as a cloud sandbox of `fake`, with `key` when given.
    fn in_sandbox(mut self, fake: &FakeServer, key: Option<&str>) -> World {
        self.env.push(("CLAUDE_CODE_REMOTE".into(), "true".into()));
        self.env.push(("RONDUN_SERVER".into(), fake.url.clone()));
        if let Some(k) = key {
            self.env.push(("RONDUN_CLOUD_KEY".into(), k.into()));
        }
        self
    }

    fn repo(&self) -> PathBuf {
        self.dir.join("shop")
    }

    fn files(&self) -> PathBuf {
        // Name by name: on Windows the hook names the folder with one kind of separator.
        self.repo().join(".rondun").join("files")
    }

    /// Runs the binary with `args`, `input` on stdin, in the checkout.
    fn run(&self, args: &[&str], input: &[u8], more: &[(String, String)]) -> Ran {
        let mut child = Command::new(BIN)
            .args(args)
            .current_dir(self.repo())
            .env_clear()
            .envs(
                ["SystemRoot", "SYSTEMROOT", "TEMP", "TMP", "PATH"]
                    .iter()
                    .filter_map(|k| Some((*k, std::env::var(k).ok()?))),
            )
            .env("RONDUN_HOME", self.dir.join("home/.rondun"))
            .env("RONDUN_SECRETS", "file")
            .env("HOME", self.dir.join("home"))
            // Windows reads the home folder from USERPROFILE.
            .env("USERPROFILE", self.dir.join("home"))
            .envs(self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .envs(more.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        Ran {
            out: String::from_utf8(out.stdout).unwrap(),
            err: String::from_utf8(out.stderr).unwrap(),
            code: out.status.code().unwrap_or(-1),
        }
    }

    /// Sends a saved event of a tool, moved into this checkout and renamed to `session`.
    fn send(&self, name: &str, session: &str) -> Ran {
        self.send_with(name, session, |_| {})
    }

    /// `send`, with the event's JSON changed by `edit` first.
    fn send_with(&self, name: &str, session: &str, edit: impl FnOnce(&mut Value)) -> Ran {
        let s = sample(name);
        let root = self.repo().to_string_lossy().into_owned();
        let old = s.expect["session"].as_str().unwrap_or_default().to_owned();
        let moved = |t: &str, root: &str| {
            t.replace("/Users/someone/work/shop", root)
                .replace(&old, session)
        };
        // Inside JSON text the root is written escaped: a Windows path has backslashes.
        let root_in_json = serde_json::to_string(&root).unwrap();
        let root_in_json = &root_in_json[1..root_in_json.len() - 1];
        let mut input: Value = serde_json::from_str(&moved(
            &String::from_utf8(s.input.clone()).unwrap(),
            root_in_json,
        ))
        .unwrap();
        // Each is a call of its own.
        if input.get("tool_use_id").is_some() {
            input["tool_use_id"] = new_id().into();
        }
        let calls = input.get_mut("tool_calls").and_then(Value::as_array_mut);
        for call in calls.into_iter().flatten() {
            call["tool_use_id"] = new_id().into();
        }
        edit(&mut input);
        let env: Vec<(String, String)> = s
            .env
            .iter()
            .map(|(k, v)| (k.clone(), moved(v, &root)))
            .collect();
        let ran = self.run(
            &["hook", &s.event_arg, "--agent", &s.agent_flag],
            input.to_string().as_bytes(),
            &env,
        );
        assert_eq!(ran.code, 0, "{name}: {}", ran.err);
        ran
    }

    fn put(&self, path: &str, text: &str) {
        let at = self.files().join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
        // Dated a little in the past, so the scan takes it at once.
        let f = std::fs::File::options().write(true).open(&at).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(10))
            .unwrap();
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A team whose repository `shop` has a project with one file, and a cloud key of ana's.
struct Team {
    fake: FakeServer,
    shop: api::ProjectId,
    key: String,
    ana: testkit::server::TestPerson,
}

async fn team() -> Team {
    let fake = FakeServer::start().await;
    let ana = fake.add_person("ana");
    let team = fake.add_team(&ana);
    let repo = fake.add_repository(&team, "shop");
    let shop = fake.add_project(&team, "shop");
    fake.set_repository_project(&repo, &shop);
    let (status, _) = fake.save_project_file(&ana, &shop, "notes/rollout.md", b"roll out", 0);
    assert_eq!(status, 200);
    let key = fake.add_cloud_key(&ana, &team, &repo);
    Team {
        fake,
        shop,
        key,
        ana,
    }
}

fn sent(fake: &FakeServer, project: &api::ProjectId) -> Vec<String> {
    let mut paths: Vec<_> = fake
        .project_files(project)
        .into_iter()
        .filter(|f| f.content.is_some())
        .map(|f| f.path)
        .collect();
    paths.sort();
    paths
}

const FILE_ROUTES: &[&str] = &[
    "cloud_key_scope",
    "repository_project",
    "repository_project_set",
    "project_changes",
    "project_files",
    "project_file",
    "project_file_write",
];

#[test]
fn the_line_is_said_at_the_start_and_once_for_a_tool_without_a_start_event() {
    let w = World::new();
    // Claude Code: at the start, not at the prompt after it.
    let start = w.send("claude-code/session-start", "conv-claude");
    assert!(start.out.contains(LINE), "{}", start.out);
    assert!(start.out.contains("rondun"), "{}", start.out);
    let prompt = w.send("claude-code/user-prompt-submit", "conv-claude");
    assert!(!prompt.out.contains(LINE), "{}", prompt.out);
    // Grok Build: its start carries nothing; the first event that does gets the line, once.
    let start = w.send("grok/session-start", "conv-grok");
    assert!(!start.out.contains(LINE), "{}", start.out);
    let first = w.send("grok/post-tool-use-search-replace", "conv-grok");
    assert!(first.out.contains(LINE), "{}", first.out);
    let again = w.send("grok/post-tool-use-search-replace", "conv-grok");
    assert!(!again.out.contains(LINE), "{}", again.out);
    // A compaction starts the session again: the line again.
    let compacted = w.send("claude-code/session-start", "conv-claude");
    assert!(compacted.out.contains(LINE), "{}", compacted.out);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_a_laptop_the_hook_makes_no_request_for_files() {
    let t = team().await;
    let mut w = World::new();
    w.env.push(("RONDUN_SERVER".into(), t.fake.url.clone()));
    w.env.push(("RONDUN_CLOUD_KEY".into(), t.key.clone()));
    for event in [
        "claude-code/session-start",
        "claude-code/user-prompt-submit",
        "claude-code/stop",
        "claude-code/session-end",
    ] {
        w.send(event, "conv-laptop");
    }
    for route in FILE_ROUTES {
        assert_eq!(t.fake.count(route), 0, "{route}");
    }
    // On a laptop, project files are mirrored locally under `.rondun/files/<project>/` (hidden
    // from git) with no cloud manifest and no network calls.
    assert!(w.files().join("shop").is_dir());
    assert!(!w.files().join("README.md").exists());
    assert_eq!(
        git(
            &w.repo(),
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        ""
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sandbox_start_puts_the_files_beside_the_repository_and_git_status_is_clean() {
    let t = team().await;
    let w = World::new().in_sandbox(&t.fake, Some(&t.key));
    let start = w.send("claude-code/session-start", "conv-cloud");
    assert!(
        start.out.contains(".rondun/files/shop/"),
        "{}{}",
        start.out,
        start.err
    );
    assert_eq!(
        std::fs::read_to_string(w.files().join("shop/notes/rollout.md")).unwrap(),
        "roll out"
    );
    assert!(w.files().join("README.md").is_file());
    assert_eq!(
        git(
            &w.repo(),
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        ""
    );
    // The turn's end saves the session's plan and sends it with what the agent wrote.
    w.put("shop/notes/new.md", "new");
    let transcript = w.dir.join("home/.claude/projects/shop/conv-cloud.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    // An approved plan, as Claude Code writes it in the conversation.
    let lines = [
        serde_json::json!({"type":"assistant","timestamp":"2026-12-13T15:02:00Z","message":{"role":"assistant","content":[
            {"type":"tool_use","id":"e1","name":"ExitPlanMode","input":{"plan":"# CSV\n\nWrite the CSV writer."}}]}}),
        serde_json::json!({"type":"user","timestamp":"2026-12-13T15:02:01Z","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"e1","content":"User has approved your plan. You can now start coding."}]}}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&transcript, text).unwrap();
    w.send_with("claude-code/stop", "conv-cloud", |v| {
        v["transcript_path"] = Value::from(transcript.to_string_lossy().into_owned());
    });
    let paths = sent(&t.fake, &t.shop);
    assert_eq!(paths.len(), 3, "{paths:?}");
    assert_eq!(paths[..2], ["notes/new.md", "notes/rollout.md"]);
    assert!(paths[2].starts_with("personal/plans/"), "{paths:?}");
    assert_eq!(t.fake.count("project_file_delete"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_key_means_no_files_and_the_hook_still_exits_zero() {
    let t = team().await;
    let w = World::new().in_sandbox(&t.fake, None);
    let start = w.send("claude-code/session-start", "conv-no-key");
    assert!(!start.out.contains(LINE), "{}", start.out);
    assert_eq!(start.err.lines().count(), 1, "{}", start.err);
    assert!(!w.files().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloud_without_hooks_pulls_and_pushes_by_hand() {
    let t = team().await;
    let w = World::new().in_sandbox(&t.fake, Some(&t.key));
    let pull = w.run(&["files", "pull"], b"", &[]);
    assert_eq!(pull.code, 0, "{}", pull.err);
    assert!(pull.out.contains(".rondun/files/shop/"), "{}", pull.out);
    assert!(w.files().join("shop/notes/rollout.md").is_file());
    w.put("shop/personal/plans/p.md", "plan");
    let push = w.run(&["files", "push"], b"", &[]);
    assert_eq!(push.code, 0, "{}", push.err);
    assert!(push.out.contains("Project files sent."), "{}", push.out);
    assert_eq!(
        sent(&t.fake, &t.shop),
        ["notes/rollout.md", "personal/plans/p.md"]
    );
    // On a laptop it does nothing.
    let laptop = World::new();
    let ran = laptop.run(&["files", "pull"], b"", &[]);
    assert_eq!(ran.code, 0);
    assert!(ran.out.contains("Not in a cloud sandbox"), "{}", ran.out);
}

/// A sandbox's passes move no big file's bytes by themselves; `files get` and `files put`
/// do, in the foreground, with the cloud key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sandbox_gets_and_puts_a_big_file_when_asked() {
    let t = team().await;
    t.fake.use_bucket(true);
    let clip: Vec<u8> = (0..1_048_577u32).map(|i| (i % 251) as u8).collect();
    t.fake
        .save_big_file(&t.ana, &t.shop, "media/clip.mp4", &clip, 0);
    let w = World::new().in_sandbox(&t.fake, Some(&t.key));
    assert_eq!(w.run(&["files", "pull"], b"", &[]).code, 0);
    assert!(!w.files().join("shop/media/clip.mp4").exists());
    let got = w.run(&["files", "get", "media/clip.mp4"], b"", &[]);
    assert_eq!(got.code, 0, "{}{}", got.out, got.err);
    assert!(std::fs::read(w.files().join("shop/media/clip.mp4")).unwrap() == clip);
    // A big file the agent wrote waits for a put, and says so.
    let video: Vec<u8> = clip.iter().map(|b| b ^ 7).collect();
    let at = w.files().join("shop/media/new.mov");
    std::fs::write(&at, &video).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&at)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
    w.run(&["files", "push"], b"", &[]);
    assert!(!sent(&t.fake, &t.shop).contains(&"media/new.mov".to_owned()));
    let list = w.run(&["files", "list"], b"", &[]);
    let waits = rules::ClosedList::label(rules::project_file::HeldBack::AskToSend);
    assert!(list.out.contains(waits), "{}", list.out);
    let put = w.run(
        &["files", "put", at.to_str().unwrap(), "media/new.mov"],
        b"",
        &[],
    );
    assert_eq!(put.code, 0, "{}{}", put.out, put.err);
    assert!(put.out.contains("saved and sent"), "{}", put.out);
    assert!(sent(&t.fake, &t.shop).contains(&"media/new.mov".to_owned()));
}

/// In a sandbox any turn's end may be the last: a second Stop with no prompt in between still
/// sends what the agent wrote since the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_stop_with_no_prompt_between_still_sends_the_new_file() {
    let t = team().await;
    let w = World::new().in_sandbox(&t.fake, Some(&t.key));
    w.send("claude-code/session-start", "conv-twice");
    w.put("shop/notes/first.md", "first");
    w.send("claude-code/stop", "conv-twice");
    assert_eq!(
        sent(&t.fake, &t.shop),
        ["notes/first.md", "notes/rollout.md"]
    );
    w.put("shop/notes/second.md", "second");
    w.send("claude-code/stop", "conv-twice");
    assert_eq!(
        sent(&t.fake, &t.shop),
        ["notes/first.md", "notes/rollout.md", "notes/second.md"]
    );
}

/// The store and folders of `w`'s home, as the binary finds them.
fn local(w: &World) -> (store::Store, platform::Folders) {
    let vars = platform::Vars {
        home: Some(w.dir.join("home")),
        rondun_home: Some(w.dir.join("home/.rondun")),
        // Windows names the core's pipe after the user; the store's folder doesn't depend on it.
        user_id: Some("S-1-5-21-1-2-3-1001".into()),
        ..platform::Vars::default()
    };
    let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
    let store = store::Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
    (store, folders)
}

fn now() -> rules::Millis {
    rules::Millis(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    )
}

/// A session of `w` started, holding issue #42, with a team note that mentions #42 in its
/// heading and a file that doesn't. Its id.
fn on_issue_42(w: &World, conversation: &str) -> String {
    let start = w.send("claude-code/session-start", conversation);
    assert!(start.out.contains(LINE), "{}", start.out);
    let (mut store, folders) = local(w);
    let repo = store.repositories(now()).unwrap().remove(0).id;
    let session = store
        .open_sessions(&repo, now())
        .unwrap()
        .into_iter()
        .find(|s| s.external_id == conversation)
        .expect("the session")
        .id;
    let item = store.add_issue(&repo, 42, "Add CSV export", now()).unwrap();
    store
        .claim(&item, &session, None, rules::actions::Surface::Agent, now())
        .unwrap();
    let project =
        local_core::files::project_of_repository(&mut store, &folders, &repo, now()).unwrap();
    for (path, text) in [
        ("notes/rollout.md", "# Rollout\n\nOn Monday.\n"),
        ("notes/ideas.md", "# Ideas for #42\n\nA button.\n"),
    ] {
        local_core::files::write_text(
            &mut store,
            &folders,
            &project.id,
            path,
            text,
            None,
            rules::project_file::VersionSource::Tool,
            Some(&session),
            now(),
        )
        .unwrap();
    }
    session
}

#[test]
fn an_existing_plan_of_the_sessions_item_is_named_at_the_start() {
    let w = World::new();
    let session = on_issue_42(&w, "conv-plan");
    let (mut store, folders) = local(&w);
    let saved = local_core::files::save_session_plan(
        &mut store,
        &folders,
        &session,
        "# Plan\n\n1. Write the CSV writer.\n",
        now(),
    )
    .unwrap()
    .expect("the plan is saved");
    drop(store);
    // A compaction starts the session again: the line names the item's plan first.
    let again = w.send("claude-code/session-start", "conv-plan");
    let told = again.out.replace("\\n", "\n");
    let sentence = format!(
        "A plan for #42 exists: {}. Read it before you plan.",
        saved.path
    );
    assert!(
        saved.path.ends_with("-42-add-csv-export.md"),
        "{}",
        saved.path
    );
    assert!(told.contains(&sentence), "{told}");
    assert!(
        told.contains("Files that mention #42: notes/ideas.md"),
        "{told}"
    );
    assert!(told.contains("Changed lately: "), "{told}");
}

#[test]
fn no_plan_means_no_plan_sentence_but_the_files_to_look_at() {
    let w = World::new();
    on_issue_42(&w, "conv-none");
    let again = w.send("claude-code/session-start", "conv-none");
    let told = again.out.replace("\\n", "\n");
    assert!(told.contains(LINE), "{told}");
    assert!(!told.contains("A plan for"), "{told}");
    assert!(
        told.contains("Files that mention #42: notes/ideas.md"),
        "{told}"
    );
    assert!(
        told.contains("Changed lately: notes/rollout.md")
            || told.contains("Changed lately: notes/ideas.md"),
        "{told}"
    );
}

/// Somebody removed most files of the project, and a person is asked about it. The store has them
/// until then, but an agent can't read a file that isn't there: the line names the ones that are.
/// And it says that the project waits, which nothing else tells an agent that starts.
#[test]
fn a_start_names_only_files_that_are_there_and_says_that_the_project_waits() {
    use rules::project::{FolderMove, FolderState};
    let w = World::new();
    let session = on_issue_42(&w, "conv-gone");
    let (mut store, folders) = local(&w);
    let repo = store.repositories(now()).unwrap().remove(0).id;
    let project = store.project_of(&repo).unwrap().expect("the project");
    let folder = local_core::files::folder_of(&folders, &project);
    let plan = local_core::files::save_session_plan(
        &mut store,
        &folders,
        &session,
        "# Plan\n\n1. Write the CSV writer.\n",
        now(),
    )
    .unwrap()
    .expect("the plan is saved");
    // More than the line looks at in one go, all newer than the ones that stay.
    let later = rules::Millis(now().0 + 60_000);
    let gone: Vec<String> = (0..220).map(|i| format!("kept/{i}-of-#42.md")).collect();
    for path in &gone {
        local_core::files::write_text(
            &mut store,
            &folders,
            &project.id,
            path,
            "# Kept for #42\n",
            None,
            rules::project_file::VersionSource::Tool,
            None,
            later,
        )
        .unwrap();
    }
    let told = |event: &str| w.send(event, "conv-gone").out.replace("\\n", "\n");
    let before = told(START);
    assert!(before.contains("Changed lately: kept/"), "{before}");
    let waits = rules::project::folder_waits_line(FolderState::ManyMissing).unwrap();
    assert!(!before.contains(waits), "{before}");

    std::fs::remove_dir_all(folder.join("kept")).unwrap();
    std::fs::remove_file(folder.join(&plan.path)).unwrap();
    store
        .folder_move(&project.id, FolderMove::ManyGone, FolderState::Ok)
        .unwrap();
    let after = told(START);
    assert!(after.contains(LINE), "{after}");
    assert!(
        !after.contains("kept/") && !after.contains(&plan.path),
        "{after}"
    );
    assert!(
        after.contains("Files that mention #42: notes/ideas.md"),
        "{after}"
    );
    assert!(
        after.contains("Changed lately: notes/rollout.md"),
        "{after}"
    );
    assert!(after.contains(waits), "{after}");

    store
        .folder_move(&project.id, FolderMove::PutBack, FolderState::ManyMissing)
        .unwrap();
    assert!(!told(START).contains(waits));
}

#[test]
fn a_new_session_that_takes_an_item_is_told_of_the_plan_made_for_it_elsewhere() {
    let w = World::new();
    let start = w.send("claude-code/session-start", "conv-fresh");
    assert!(start.out.contains(LINE), "{}", start.out);
    assert!(!start.out.contains("A plan for"), "{}", start.out);
    let (mut store, folders) = local(&w);
    let repo = store.repositories(now()).unwrap().remove(0).id;
    let project =
        local_core::files::project_of_repository(&mut store, &folders, &repo, now()).unwrap();
    // A plan for #42 saved by a cloud session this machine never saw, just pulled: recorded,
    // and no pass has read it yet.
    let plan = "personal/plans/2026-12-13-42-add-csv-export.md";
    local_core::files::write_text(
        &mut store,
        &folders,
        &project.id,
        plan,
        "# Plan\n\nSession s_cl0ud1, Claude Code. Item #42 \"Add CSV export\". \
         Last changed 2026-12-13 15:02 UTC.\n\n1. Add the button.\n",
        None,
        rules::project_file::VersionSource::Folder,
        None,
        now(),
    )
    .unwrap();
    // The new session takes #42, not through `continue`: the next event that carries text
    // names the plan, once.
    let session = store
        .open_sessions(&repo, now())
        .unwrap()
        .into_iter()
        .find(|s| s.external_id == "conv-fresh")
        .expect("the session")
        .id;
    let item = store.add_issue(&repo, 42, "Add CSV export", now()).unwrap();
    store
        .claim(&item, &session, None, rules::actions::Surface::Agent, now())
        .unwrap();
    drop(store);
    let prompt = w.send("claude-code/user-prompt-submit", "conv-fresh");
    let told = prompt.out.replace("\\n", "\n");
    assert!(
        told.contains(&format!(
            "A plan for #42 exists: {plan}. Read it before you plan."
        )),
        "{told}"
    );
    let again = w.send("claude-code/user-prompt-submit", "conv-fresh");
    assert!(!again.out.contains(LINE), "{}", again.out);
}

/// A prompt and the app name a plan by its path in the project's own folder, so an agent edits it
/// there and not in the checkout's copy.
#[test]
fn a_project_file_edited_in_its_own_folder_is_the_sessions_write() {
    let w = World::new();
    let session = on_issue_42(&w, "conv-own-folder");
    let (_, folders) = local(&w);
    let edit = |path: std::path::PathBuf| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "# Plan\n\n- [x] one\n").unwrap();
        let path = path.to_string_lossy().into_owned();
        w.send_with("claude-code/post-tool-use-edit", "conv-own-folder", |v| {
            v["tool_use_id"] = new_id().into();
            v["tool_input"]["file_path"] = path.clone().into();
            v["tool_response"]["filePath"] = path.clone().into();
        });
    };
    let written = || -> Vec<String> {
        let (mut store, _) = local(&w);
        store
            .session_access(&session)
            .unwrap()
            .into_iter()
            .filter(|r| r.source == "Workspace file write")
            .map(|r| r.path)
            .collect()
    };
    edit(folders.projects().join("shop/plans/rollout.md"));
    assert_eq!(written(), ["plans/rollout.md"]);
    // The checkout's copy, as before, and a file of neither.
    edit(w.files().join("shop/plans/copy.md"));
    edit(w.repo().join("plans/not-a-project-file.md"));
    let mut all = written();
    all.sort();
    assert_eq!(all, ["plans/copy.md", "plans/rollout.md"]);

    // The project becomes part of its team's, in another folder. An agent that was told the old
    // names still writes for it.
    {
        let (mut store, _) = local(&w);
        let repo = store.repositories(now()).unwrap().remove(0).id;
        let mine = store.project_of(&repo).unwrap().unwrap().id;
        store.create_project("p-team", "Shop", "shop-team").unwrap();
        store.adopt_project(&mine, "p-team").unwrap();
    }
    edit(folders.projects().join("shop/plans/late.md"));
    edit(w.files().join("shop/plans/late-copy.md"));
    edit(w.files().join("shop-team/plans/new.md"));
    let (mut store, _) = local(&w);
    let rows = store.session_access(&session).unwrap();
    assert!(rows.iter().all(|r| r.project_id == "p-team"), "{rows:?}");
    let mut all = written();
    all.sort();
    let want = ["copy", "late-copy", "late", "new", "rollout"].map(|f| format!("plans/{f}.md"));
    assert_eq!(all, want);
}

/// The nudge at a turn's end: plan-like Markdown changed in the repository and no project file
/// saved; said once, at the next event that carries text, and never for the same change twice.
#[test]
fn a_turn_that_wrote_a_plan_in_the_repository_is_told_once_to_save_it() {
    const NUDGE: &str = "rondun: you wrote";
    let w = World::new();
    let session = "conv-nudge";
    w.send("claude-code/session-start", session);
    // Every event its own id, so none is taken for a repeat of an earlier one.
    let n = std::cell::Cell::new(0);
    let fresh = |v: &mut Value| {
        n.set(n.get() + 1);
        v["tool_use_id"] = format!("toolu_nudge_{}", n.get()).into();
        v["prompt_id"] = format!("prompt-nudge-{}", n.get()).into();
    };
    let prompt = || w.send_with("claude-code/user-prompt-submit", session, |v| fresh(v));
    let stop = || w.send_with("claude-code/stop", session, |v| fresh(v));
    let edit = |rel: &str| {
        let full = w.repo().join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, "# Go to market plan\n\n- [ ] one\n- [ ] two\n").unwrap();
        let path = full.to_string_lossy().into_owned();
        w.send_with("claude-code/post-tool-use-edit", session, |v| {
            fresh(v);
            v["tool_input"]["file_path"] = path.clone().into();
            v["tool_response"]["filePath"] = path.clone().into();
        });
    };

    edit("docs/gtm-plan.md");
    let stopped = stop();
    assert!(
        !stopped.out.contains(NUDGE),
        "the stop answer carries nothing: {}",
        stopped.out
    );
    let said = prompt();
    assert!(said.out.contains(NUDGE), "{}", said.out);
    assert!(said.out.contains("docs/gtm-plan.md"), "{}", said.out);
    assert!(said.out.contains("sync_file_write"), "{}", said.out);

    // A turn that changed nothing new: silent.
    stop();
    let said = prompt();
    assert!(!said.out.contains(NUDGE), "{}", said.out);

    // A turn that changed it again but also saved a project file: silent.
    edit("docs/gtm-plan.md");
    edit(".rondun/files/shop/personal/plans/gtm.md");
    stop();
    let said = prompt();
    assert!(!said.out.contains(NUDGE), "{}", said.out);

    // An ordinary doc: silent.
    let full = w.repo().join("docs/api.md");
    std::fs::write(&full, "# The API\n").unwrap();
    let path = full.to_string_lossy().into_owned();
    w.send_with("claude-code/post-tool-use-edit", session, |v| {
        fresh(v);
        v["tool_input"]["file_path"] = path.clone().into();
        v["tool_response"]["filePath"] = path.clone().into();
    });
    stop();
    let said = prompt();
    assert!(!said.out.contains(NUDGE), "{}", said.out);

    // The plan changed again, and no project file saved: told again, for this change.
    edit("docs/gtm-plan.md");
    stop();
    let said = prompt();
    assert!(said.out.contains(NUDGE), "{}", said.out);
}

/// Without git nobody can say whether the files would be seen: none is written in the checkout,
/// and the agent is told the folder outside it.
#[test]
fn without_git_no_project_file_is_written_in_the_checkout() {
    let mut w = World::new();
    let empty = w.dir.join("no-programs");
    std::fs::create_dir_all(&empty).unwrap();
    w.env
        .push(("PATH".into(), empty.to_string_lossy().into_owned()));
    let start = w.send("claude-code/session-start", "conv-no-git");
    assert_eq!(start.code, 0, "{}", start.err);
    assert!(start.out.contains(LINE), "{}", start.out);
    assert!(!start.out.contains(".rondun/files"), "{}", start.out);
    w.send("claude-code/stop", "conv-no-git");
    assert!(!w.files().exists());
}

/// Starting git takes longer than all else a hook does. What git said holds while nothing it
/// rests on has changed.
#[test]
fn a_hook_starts_git_only_after_a_change() {
    if platform::Os::current() == platform::Os::Windows {
        // The counting `git` below is a shell script.
        return;
    }
    let mut w = World::new();
    let programs = w.dir.join("programs");
    std::fs::create_dir_all(&programs).unwrap();
    let (script, log) = (programs.join("git"), w.dir.join("git.log"));
    let path = std::env::var("PATH").unwrap();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nPATH='{path}' exec git \"$@\"\n",
            log.display()
        ),
    )
    .unwrap();
    platform::make_runnable(&script).unwrap();
    // macOS looks a new program over at its first start. A person's git has that behind it, and the
    // hook names the folder in the checkout only when git answers soon.
    std::process::Command::new(&script)
        .arg("--version")
        .output()
        .unwrap();
    w.env
        .push(("PATH".into(), format!("{}:{path}", programs.display())));
    // The store is made at the first command, and that is no part of what the hook waits for.
    let ran = w.run(&["files", "status"], b"", &[]);
    assert_eq!(ran.code, 0, "{}", ran.err);
    // The two questions of this check; a checkpoint at a turn's end asks git other things.
    let starts = || {
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        log.lines()
            .filter(|l| l.contains("check-ignore") || l.contains("ls-files -z -- .rondun/files"))
            .count()
    };
    let start = w.send("claude-code/session-start", "conv-git");
    assert!(start.out.contains(".rondun/files"), "{}", start.out);
    assert_eq!(starts(), 2, "ignored, and nothing tracked");
    for event in ["user-prompt-submit", "post-tool-use-edit", "stop"] {
        w.send(&format!("claude-code/{event}"), "conv-git");
    }
    assert_eq!(starts(), 2, "nothing changed");
    std::fs::write(w.repo().join("new.rs"), "\n").unwrap();
    git(&w.repo(), &["add", "new.rs"]);
    w.send("claude-code/stop", "conv-git");
    assert_eq!(starts(), 4, "the index changed");
}

/// The files are in the checkout and git begins to see them: the next answer that carries text
/// tells it, once.
#[test]
fn the_agent_is_told_once_that_git_sees_the_files() {
    let w = World::new();
    let warning = "git no longer ignores";
    let start = w.send("claude-code/session-start", "conv-seen");
    assert!(!start.out.contains(warning), "{}", start.out);
    let project = local(&w).1.projects().join("shop");
    assert!(project.is_dir(), "{}", project.display());
    std::fs::write(project.join("notes.md"), "private\n").unwrap();
    std::fs::write(w.repo().join(".gitignore"), "!/.rondun/\n").unwrap();
    let again = w.send("claude-code/session-start", "conv-seen");
    assert!(again.out.contains(LINE), "{}", again.out);
    assert!(again.out.contains(warning), "{}", again.out);
    assert!(again.out.contains("Tell your person"), "{}", again.out);
    let after = w.send("claude-code/session-start", "conv-seen");
    assert!(!after.out.contains(warning), "{}", after.out);
    assert!(!w.files().join("shop/notes.md").exists());
    let status = w.run(&["files", "status"], b"", &[]);
    assert!(status.out.contains(warning), "{}{}", status.out, status.err);

    // Then they are added to git, which needs another remedy: that is told too, once.
    let remedy = "git rm -r --cached .rondun/files";
    std::fs::write(w.files().join("shop/plan.md"), "private\n").unwrap();
    git(&w.repo(), &["add", "-A"]);
    let tracked = w.send("claude-code/session-start", "conv-seen");
    assert!(tracked.out.contains(remedy), "{}", tracked.out);
    assert!(!tracked.out.contains(warning), "{}", tracked.out);
    let after = w.send("claude-code/session-start", "conv-seen");
    assert!(!after.out.contains(remedy), "{}", after.out);
    let status = w.run(&["files", "status"], b"", &[]);
    assert!(status.out.contains(remedy), "{}{}", status.out, status.err);
}

/// Whether `out`, the JSON a tool reads, names `folder`.
fn names(out: &str, folder: &Path) -> bool {
    let text = serde_json::to_string(&folder.to_string_lossy()).unwrap();
    out.contains(&text[1..text.len() - 1])
}

/// Another program of this machine holds the project, as the core does in a pass. No hook waits
/// for it: a start names the folder in the checkout before it brings the files along, or the
/// project's own folder when there is none in the checkout yet.
#[test]
fn a_hook_does_not_wait_for_a_project_another_program_holds() {
    const TOOL: &str = "claude-code/post-tool-use-edit";
    const STOP: &str = "claude-code/stop";
    let w = World::new();
    let timed = |name: &str| {
        let started = Instant::now();
        let ran = w.send(name, "conv-held");
        (ran.out, started.elapsed())
    };
    timed(START);
    let free = [START, TOOL, STOP].map(|name| timed(name).1);
    let (mut store, folders) = local(&w);
    let project = store.projects().unwrap().pop().unwrap();
    let lock = folders.locks().join(format!("files-{}.lock", project.id));
    let held = platform::FileLock::acquire(&lock, Duration::from_secs(5)).unwrap();
    let beside = w.files().join("shop");
    let own = folders.projects().join("shop");

    for (name, free) in [START, TOOL, STOP].into_iter().zip(free) {
        let (out, took) = timed(name);
        assert_eq!(names(&out, &beside), name == START, "{name}: {out}");
        let most = free + Duration::from_secs(1);
        assert!(took < most, "{name}: {took:?}, and {free:?} when free");
    }
    std::fs::remove_dir_all(w.files()).unwrap();
    let (out, _) = timed(START);
    assert!(names(&out, &own), "{out}");
    assert!(!beside.exists());

    drop(held);
    let (out, _) = timed(START);
    assert!(names(&out, &beside) && beside.is_dir(), "{out}");
    std::fs::write(own.join("notes.md"), "hi\n").unwrap();
    timed(START);
    assert!(
        beside.join("notes.md").is_file(),
        "brought along at a start"
    );
}

/// Puts something that never opens where the last pass noted what it copied.
fn make_a_file_that_does_not_open(w: &World) {
    let state = w.files().join(".mirror-state/shop.json");
    std::fs::remove_file(&state).unwrap();
    let made = Command::new("mkfifo").arg(&state).status().unwrap();
    assert!(made.success());
}

/// The person of `w` is in a team, so a new repository's project is asked for there.
fn in_a_team(w: &World) -> String {
    let id = new_id();
    let team = store::TeamCacheRow {
        id: id.clone(),
        name: "Acme".into(),
        role: rules::people::Role::Member,
        is_personal: false,
        updated_at: now(),
        cloud: None,
    };
    local(w).0.save_teams(&[team], now()).unwrap();
    id
}

/// Which project a new repository is in is asked first: until the answer the hook makes no folder
/// and names none. The first event after it names the folder, once.
#[test]
fn a_new_repositorys_folder_is_told_when_its_project_is_known() {
    const PROMPT: &str = "claude-code/user-prompt-submit";
    let w = World::new();
    in_a_team(&w);
    let start = w.send(START, "conv-new");
    let looked_up = rules::project::looked_up_line();
    assert!(start.out.contains(&looked_up), "{}", start.out);
    w.send("claude-code/stop", "conv-new");
    let (mut store, folders) = local(&w);
    let made = std::fs::read_dir(folders.projects()).map_or(0, Iterator::count);
    assert_eq!(made, 0, "no folder that may have to go away");
    assert!(!w.files().exists());

    // What a tool saves before that needs a project, and a person can see that it may change.
    let repo = store.repositories(now()).unwrap().remove(0).id;
    local_core::files::project_of_repository(&mut store, &folders, &repo, now()).unwrap();
    let status = w.run(&["files", "status"], b"", &[]).out;
    let looked_up = rules::ClosedList::label(rules::project::ProjectLink::LookedUp);
    assert!(status.contains(looked_up), "{status}");
    let still = w.send(PROMPT, "conv-new");
    assert!(!still.out.contains(LINE), "{}", still.out);

    let step = rules::moves::NewRepositoryStep::StayHere;
    store
        .place_repository(&repo, step, None, None, now())
        .unwrap();
    let shop = w.files().join("shop");
    let told = w.send(AFTER_COMMAND, "conv-new");
    assert!(names(&told.out, &shop) && shop.is_dir(), "{}", told.out);
    let again = w.send(AFTER_COMMAND, "conv-new");
    assert!(!again.out.contains(LINE), "{}", again.out);
}

/// A session `conv-moved` was told the folder `shop`, and then its repository got the project
/// `other`. The old folder and the new one, beside the checkout.
fn moved_while_it_runs(w: &World) -> (PathBuf, PathBuf) {
    let (old, new) = (w.files().join("shop"), w.files().join("other"));
    // On a busy machine git may answer too late for the first one.
    let named = (0..10).any(|_| names(&w.send(START, "conv-moved").out, &old));
    assert!(named);
    let (mut store, _) = local(w);
    let repo = store.repositories(now()).unwrap().remove(0).id;
    let was = store.project_of(&repo).unwrap().unwrap().id;
    let free = |_: &str| false;
    store
        .repository_into(&repo, &new_id(), Some("Other"), &free, Some(&was))
        .unwrap();
    (old, new)
}

/// Whether `out` says that `old` isn't the project's folder any more and `new` is.
fn says_moved(out: &str, old: &Path, new: &Path) -> bool {
    let line = rules::project::moved_line(&old.to_string_lossy(), &new.to_string_lossy(), false);
    let line = serde_json::to_string(&line).unwrap();
    out.contains(&line[1..line.len() - 1])
}

/// Changes a saved event of one file tool to be about `path`, in the subagent `agent` when given.
fn about(path: &Path, agent: Option<&str>) -> impl FnOnce(&mut Value) + use<> {
    let path = path.to_string_lossy().into_owned();
    let agent = agent.map(str::to_owned);
    move |v: &mut Value| {
        let call = match v.get("tool_calls") {
            Some(_) => &mut v["tool_calls"][0],
            None => &mut *v,
        };
        call["tool_input"]["file_path"] = path.into();
        if let Some(agent) = agent {
            v["agent_id"] = agent.into();
        }
    }
}

/// The repository gets another project while a session runs. Its next event may be a write in the
/// old folder: the answer names the new folder and says that the old one isn't it any more. So does
/// each later write there, once. What is saved there stays where it is.
#[test]
fn a_running_session_is_told_the_new_folder() {
    let w = World::new();
    let (old, new) = moved_while_it_runs(&w);
    let late = old.join("late.md");
    let next = w.send_with(BEFORE_WRITE, "conv-moved", about(&late, None));
    assert!(next.out.contains(LINE), "{}", next.out);
    assert!(says_moved(&next.out, &old, &new), "{}", next.out);
    assert!(new.is_dir());

    w.put("shop/late.md", "late");
    let after = w.send_with(AFTER_WRITE, "conv-moved", about(&late, None));
    assert_eq!(after.out, "", "said already");
    let again = w.send_with(BEFORE_WRITE, "conv-moved", about(&late, None));
    assert!(!again.out.contains(LINE), "{}", again.out);
    assert!(says_moved(&again.out, &old, &new), "{}", again.out);
    let right = w.send_with(BEFORE_WRITE, "conv-moved", about(&new.join("a.md"), None));
    assert_eq!(right.out, "");
    assert_eq!(std::fs::read_to_string(&late).unwrap(), "late");
    assert!(!new.join("late.md").exists());
}

/// A session that only runs commands, or saves its plans with rondun's own tools, hears of its new
/// folder in the middle of its turn too, once.
#[test]
fn a_session_that_edits_no_file_is_told_the_new_folder() {
    let w = World::new();
    let (_, new) = moved_while_it_runs(&w);
    let next = w.send(AFTER_COMMAND, "conv-moved");
    assert!(names(&next.out, &new) && new.is_dir(), "{}", next.out);
    let again = w.send(AFTER_COMMAND, "conv-moved");
    assert_eq!(again.out, "");
}

/// Subagents work under the session's own id. What one of them hears doesn't count as told to the
/// session's agent, which is told the new folder at its own next event.
#[test]
fn a_subagent_does_not_use_up_what_the_session_is_told() {
    for event in [
        "claude-code/pre-tool-use-edit",
        "claude-code/post-tool-batch-subagent",
        "claude-code/session-start-subagent-compact",
    ] {
        let w = World::new();
        let (_, new) = moved_while_it_runs(&w);
        let sub = w.send_with(event, "conv-moved", |v| v["agent_id"] = "a0b1c2d3".into());
        // One that starts again lost what it knew, so it is told the folder too.
        let starts = event.contains("start");
        assert_eq!(names(&sub.out, &new), starts, "{event}: {}", sub.out);
        let main = w.send("claude-code/user-prompt-submit", "conv-moved");
        assert!(main.out.contains(LINE), "{event}: {}", main.out);
        assert!(names(&main.out, &new), "{event}: {}", main.out);
    }
}

/// A subagent that writes in the old folder hears where its file belongs.
#[test]
fn a_subagent_that_writes_in_the_old_folder_is_told_the_new_one() {
    let w = World::new();
    let (old, new) = moved_while_it_runs(&w);
    let write = about(&old.join("a.md"), Some("a0b1c2d3"));
    let sub = w.send_with(BEFORE_WRITE, "conv-moved", write);
    assert!(says_moved(&sub.out, &old, &new), "{}", sub.out);
    assert!(!sub.out.contains(LINE), "{}", sub.out);
}

/// The repository `shop` of `w` joined the team `Acme`, whose server has it in the project `Shop
/// web`, after files were saved here: `rondun files status` says which files the team doesn't have
/// and how a person moves them there.
#[test]
fn status_tells_of_files_the_teams_project_does_not_have() {
    let w = World::new();
    w.send(START, "conv-left");
    let (mut store, folders) = local(&w);
    let repo = store.repositories(now()).unwrap().remove(0).id;
    let shop = store.project_of(&repo).unwrap().unwrap();
    let file = folders.projects().join("shop/notes/rollout.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "On Monday.").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
    assert_eq!(w.run(&["files", "sync"], b"", &[]).code, 0);

    let team = in_a_team(&w);
    let there = new_id();
    rusqlite::Connection::open(folders.data().join(store::FILE_NAME))
        .unwrap()
        .execute(
            "UPDATE repositories SET home = 'team', team_id = ?1, team_repository_id = ?2,
               placing = 0",
            [&team, &there],
        )
        .unwrap();
    let view: api::project::ProjectView = serde_json::from_value(serde_json::json!({
        "id": new_id(), "team": team, "name": "Shop web", "state": "active", "seq": 1,
        "live_files": 0, "stored_bytes": 0, "max_files": 100, "max_bytes": 1000,
        "repositories": [{"id": there, "name": "shop", "home": "team", "team": team}],
        "created_at": 0, "actions": [],
    }))
    .unwrap();
    let free = |_: &str| false;
    let went = store.into_the_teams(&repo, &view, &|_| true, &free);
    assert_eq!(went.unwrap(), store::IntoTeams::Gone);
    assert_ne!(store.project_of(&repo).unwrap().unwrap().id, shop.id);

    let status = w.run(&["files", "status"], b"", &[]);
    for part in [
        "The team has its repository in the project Shop web.",
        "they are only on this computer",
        "rondun files share shop --team \"Acme\"",
    ] {
        assert!(status.out.contains(part), "{}{}", status.out, status.err);
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "On Monday.");
}

/// The team has the project again that was only this machine's: `rondun files status` says which
/// files wait for a person, and what they run to send them.
#[test]
fn status_tells_of_files_that_wait_for_a_persons_yes() {
    let w = World::new();
    w.send(START, "conv-back");
    let (mut store, folders) = local(&w);
    let repo = store.repositories(now()).unwrap().remove(0).id;
    let shop = store.project_of(&repo).unwrap().unwrap();
    let file = folders.projects().join("shop/notes/rollout.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "On Monday.").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
    assert_eq!(w.run(&["files", "sync"], b"", &[]).code, 0);
    let status = || w.run(&["files", "status"], b"", &[]).out;
    assert!(status().contains("shop (Only on this machine)"));

    let team = in_a_team(&w);
    let view: api::project::ProjectView = serde_json::from_value(serde_json::json!({
        "id": shop.id, "team": team, "name": "shop", "state": "active", "seq": 1,
        "live_files": 0, "stored_bytes": 0, "max_files": 100, "max_bytes": 1000,
        "repositories": [], "created_at": 0, "actions": [],
    }))
    .unwrap();
    assert!(store.back_in_team(&view).unwrap());
    let command = "rondun files share shop --team \"Acme\"";
    let said = status();
    for part in [
        "Not sent: notes/rollout.md (It waits for a person's yes)",
        "Team Acme doesn't have them.",
        command,
    ] {
        assert!(said.contains(part), "{said}");
    }
    assert!(!said.contains("Only on this machine"), "{said}");
    // Under another name, and copied by the command, it is told the same way.
    let renamed = file.with_file_name("renamed.md");
    std::fs::rename(&file, &renamed).unwrap();
    assert_eq!(w.run(&["files", "sync"], b"", &[]).code, 0);
    let from = renamed.to_str().unwrap();
    let put = w
        .run(&["files", "put", from, "notes/copy.md"], b"", &[])
        .out;
    let why = "It waits for a person's yes";
    assert!(put.contains(&format!("Not sent: {why}")), "{put}");
    let said = status();
    for part in [
        &format!("Not sent: notes/renamed.md ({why})"),
        &format!("Not sent: notes/copy.md ({why})"),
        command,
    ] {
        assert!(said.contains(part), "{said}");
    }
    assert!(!said.contains("rollout.md"), "{said}");
    // The command asks for a person; this is what it does.
    assert_eq!(store.share_waiting(&shop.id).unwrap(), 2);
    let said = status();
    assert!(!said.contains("Not sent"), "{said}");
    assert!(!said.contains(command), "{said}");
    assert!(said.contains("2 waiting to send"), "{said}");
}

/// `rondun leave` says what becomes of the project's files, and what is saved from then on isn't
/// sent: `rondun files status` says so, and what a person runs to share it again.
#[test]
fn leave_says_that_what_is_saved_later_waits() {
    let w = World::new();
    w.send(START, "conv-leaves");
    let (mut store, folders) = local(&w);
    let repo = store.repositories(now()).unwrap().remove(0).id;
    let shop = store.project_of(&repo).unwrap().unwrap().id;
    let team = in_a_team(&w);
    // As a join and a share that the team answered leave them.
    let db = rusqlite::Connection::open(folders.data().join(store::FILE_NAME)).unwrap();
    for table in ["repositories", "projects"] {
        let sql = format!("UPDATE {table} SET home = 'team', team_id = ?1");
        assert_eq!(db.execute(&sql, [&team]).unwrap(), 1, "{table}");
    }
    let placed = "UPDATE repositories SET placing = 0";
    assert_eq!(db.execute(placed, []).unwrap(), 1);
    let left = w.run(&["leave"], b"", &[]);
    assert_eq!(left.code, 0, "{}{}", left.out, left.err);
    let command = "rondun files share shop --team \"Acme\"";
    let stays = "Its project shop stays in team Acme. What is saved or deleted in it on this \
                 computer waits for your yes.";
    for part in ["is at home on this machine again", stays, command] {
        assert!(left.out.contains(part), "{}", left.out);
    }

    // The agent hears it at its next start, instead of that the rest is shared.
    let start = w.send(START, "conv-after").out;
    assert!(
        start.contains("waits here for your person's yes"),
        "{start}"
    );
    assert!(!start.contains("shared with the team"), "{start}");

    let status = || w.run(&["files", "status"], b"", &[]).out;
    let said = status();
    assert!(said.contains("left team Acme"), "{said}");
    assert!(said.contains(command), "nothing waits yet: {said}");
    let file = folders.projects().join("shop/notes/rollout.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "On Monday.").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(10))
        .unwrap();
    assert_eq!(w.run(&["files", "sync"], b"", &[]).code, 0);
    let said = status();
    for part in [
        "0 waiting to send, 1 not sent",
        "Not sent: notes/rollout.md (It waits for a person's yes)",
        command,
    ] {
        assert!(said.contains(part), "{said}");
    }
    assert_eq!(store.share_waiting(&shop).unwrap(), 1);
    let said = status();
    assert!(!said.contains(command), "{said}");
    assert!(said.contains("1 waiting to send, 0 not sent"), "{said}");
}

/// What the last pass wrote about the files doesn't open. The start has its line all the same.
#[test]
fn a_start_has_its_line_while_a_file_does_not_open() {
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let w = World::new();
    w.send(START, "conv-stuck");
    make_a_file_that_does_not_open(&w);
    let start = w.send(START, "conv-stuck");
    let own = local(&w).1.projects().join("shop");
    assert!(names(&start.out, &own), "{}", start.out);
}

/// The copy after the answer doesn't hold the tool up either, at each step of its work.
#[test]
fn a_tool_goes_on_while_a_file_does_not_open() {
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let w = World::new();
    let timed = |name: &str| {
        let started = Instant::now();
        w.send(name, "conv-stuck-later");
        started.elapsed()
    };
    timed(START);
    let steps = ["claude-code/post-tool-use-edit", "claude-code/stop"];
    let free = steps.map(timed);
    make_a_file_that_does_not_open(&w);
    for (name, free) in steps.into_iter().zip(free) {
        let took = timed(name);
        let most = free + Duration::from_secs(1);
        assert!(took < most, "{name}: {took:?}, and {free:?} before");
    }
}
