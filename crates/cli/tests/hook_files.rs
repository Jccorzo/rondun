//! The project files at a hook, end to end (plan 07, 4.5, 6.4, 6.5 and 11.5): the real binary,
//! a temporary home, a real git checkout, the saved events of each tool, and the test team
//! server for a cloud sandbox.

use serde_json::Value;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};
use testkit::hooks::sample;
use testkit::server::{FakeServer, new_id};

const BIN: &str = env!("CARGO_BIN_EXE_agent-sync");
const LINE: &str = "Project files (not in git):";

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
        let dir = std::env::temp_dir().join(format!("agent-sync-hook-files-{}", new_id()));
        std::fs::create_dir_all(dir.join("shop")).unwrap();
        std::fs::create_dir_all(dir.join("home/.agent-sync")).unwrap();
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
        self.env
            .push(("AGENT_SYNC_SERVER".into(), fake.url.clone()));
        if let Some(k) = key {
            self.env.push(("AGENT_SYNC_CLOUD_KEY".into(), k.into()));
        }
        self
    }

    fn repo(&self) -> PathBuf {
        self.dir.join("shop")
    }

    fn files(&self) -> PathBuf {
        self.repo().join(".agent-sync/files")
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
            .env("AGENT_SYNC_HOME", self.dir.join("home/.agent-sync"))
            .env("AGENT_SYNC_SECRETS", "file")
            .env("HOME", self.dir.join("home"))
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
        let moved = |t: &str| {
            t.replace("/Users/someone/work/shop", &root)
                .replace(&old, session)
        };
        let mut input: Value =
            serde_json::from_str(&moved(&String::from_utf8(s.input.clone()).unwrap())).unwrap();
        edit(&mut input);
        let env: Vec<(String, String)> = s.env.iter().map(|(k, v)| (k.clone(), moved(v))).collect();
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
    Team { fake, shop, key }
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
    assert!(start.out.contains("agent-sync"), "{}", start.out);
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
    w.env.push(("AGENT_SYNC_SERVER".into(), t.fake.url.clone()));
    w.env.push(("AGENT_SYNC_CLOUD_KEY".into(), t.key.clone()));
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
    assert!(!w.files().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sandbox_start_puts_the_files_beside_the_repository_and_git_status_is_clean() {
    let t = team().await;
    let w = World::new().in_sandbox(&t.fake, Some(&t.key));
    let start = w.send("claude-code/session-start", "conv-cloud");
    assert!(
        start.out.contains(".agent-sync/files/shop/"),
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
    assert!(pull.out.contains(".agent-sync/files/shop/"), "{}", pull.out);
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
