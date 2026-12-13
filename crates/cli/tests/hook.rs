//! The hook command end to end: the real binary, a temporary store folder, a temporary git
//! repository, and the saved events of each tool with their paths moved into that repository.

use serde_json::{Value, json};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use testkit::hooks::{Sample, sample};

const BIN: &str = env!("CARGO_BIN_EXE_agent-sync");

/// A temporary home for the store and a temporary repository.
struct World {
    dir: PathBuf,
    home: PathBuf,
    repo: PathBuf,
}

impl World {
    fn new(name: &str) -> World {
        let dir =
            std::env::temp_dir().join(format!("agent-sync-hook-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        let repo = dir.join("shop");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        World { dir, home, repo }
    }

    /// Runs `agent-sync hook <event> --agent <agent>` with `input` on stdin.
    fn hook(
        &self,
        agent: &str,
        event: &str,
        input: &Value,
        env: &[(String, String)],
    ) -> (String, i32, Duration) {
        let started = Instant::now();
        let mut child = Command::new(BIN)
            .args(["hook", event, "--agent", agent])
            .env_clear()
            // Windows needs these to start a program.
            .envs(
                ["SystemRoot", "SYSTEMROOT", "TEMP", "TMP"]
                    .iter()
                    .filter_map(|k| Some((*k, std::env::var(k).ok()?))),
            )
            .env("AGENT_SYNC_HOME", &self.home)
            .env("HOME", &self.dir)
            .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            String::from_utf8(out.stdout).unwrap(),
            out.status.code().unwrap_or(-1),
            started.elapsed(),
        )
    }

    /// A saved sample with its folder and paths moved into this world's repository, and its
    /// session renamed.
    fn moved(&self, s: &Sample, session: &str) -> (Value, Vec<(String, String)>) {
        let root = self.repo.to_string_lossy().into_owned();
        let old_session = s.expect["session"].as_str().unwrap_or_default().to_string();
        let text = String::from_utf8(s.input.clone())
            .unwrap()
            .replace("/Users/someone/work/shop", &root)
            .replace(&old_session, session);
        let env = s
            .env
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.replace("/Users/someone/work/shop", &root)
                        .replace(&old_session, session),
                )
            })
            .collect();
        (serde_json::from_str(&text).unwrap(), env)
    }

    fn send(&self, name: &str, session: &str) -> String {
        self.send_with(name, session, &[])
    }

    /// `send`, with more environment variables.
    fn send_with(&self, name: &str, session: &str, more: &[(&str, &str)]) -> String {
        let s = sample(name);
        let (input, mut env) = self.moved(&s, session);
        env.extend(more.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let (out, code, took) = self.hook(&s.agent_flag, &s.event_arg, &input, &env);
        assert_eq!(code, 0, "{name}");
        assert!(took < Duration::from_secs(2), "{name} took {took:?}");
        out
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Whatever goes wrong, the tool gets its "nothing to say" answer and exit 0, fast.
#[test]
fn the_hook_fails_open() {
    let w = World::new("fail-open");
    let env: Vec<(String, String)> = Vec::new();
    // Input that isn't an event, for each dialect.
    for (agent, event, want) in [
        ("claude-code", "PreToolUse", ""),
        ("codex", "Stop", ""),
        ("antigravity", "PreToolUse", r#"{"decision":"allow"}"#),
        ("cursor", "preToolUse", r#"{"permission":"allow"}"#),
        ("cursor", "PreToolUse", ""),
        ("no-such-tool", "PreToolUse", ""),
    ] {
        for input in [
            json!("not an object"),
            json!({}),
            json!({"hook_event_name": event}),
        ] {
            let (out, code, took) = w.hook(agent, event, &input, &env);
            assert_eq!((out.as_str(), code), (want, 0), "{agent} {event} {input}");
            assert!(took < Duration::from_secs(2), "{took:?}");
        }
    }
    // An edit outside any repository.
    let mut s = sample("claude-code/pre-tool-use-edit").json();
    s["cwd"] = json!(path(&w.dir));
    s["tool_input"]["file_path"] = json!(path(&w.dir.join("x.txt")));
    let (out, code, _) = w.hook("claude-code", "PreToolUse", &s, &env);
    assert_eq!((out.as_str(), code), ("", 0));
}

/// A store folder the hook can't write: the tool still goes on.
#[test]
fn a_broken_store_lets_the_tool_go_on() {
    let w = World::new("broken-store");
    // The store's folder is a file.
    std::fs::remove_dir_all(&w.home).unwrap();
    std::fs::write(&w.home, b"not a folder").unwrap();
    for name in [
        "claude-code/session-start",
        "claude-code/pre-tool-use-edit",
        "claude-code/session-end",
    ] {
        let out = w.send(name, "s-1");
        assert_eq!(out, "", "{name}");
    }
    let out = w.send("cursor/pre-tool-use-write", "s-2");
    assert_eq!(out, r#"{"permission":"allow"}"#);
}

/// The text the agent gets from an answer, in any tool's format, without the line about the
/// project files (`hook_files.rs` tests that one).
fn told(out: &str) -> String {
    if out.is_empty() {
        return String::new();
    }
    let v: Value = serde_json::from_str(out).unwrap();
    [
        &v["hookSpecificOutput"]["additionalContext"],
        &v["hookSpecificOutput"]["permissionDecisionReason"],
        &v["injectSteps"][0]["systemMessage"]["systemMessage"],
        &v["additional_context"],
        &v["agent_message"],
        &v["reason"],
    ]
    .iter()
    .filter_map(|x| x.as_str())
    .flat_map(|x| x.split("\n\n"))
    .filter(|block| !block.starts_with("Project files (not in git):"))
    .collect::<Vec<_>>()
    .join("\n")
}

impl World {
    /// The open sessions the store holds for this world's repository.
    fn sessions(&self) -> Vec<store::SessionRow> {
        let (mut s, repo, now) = self.store();
        s.open_sessions(&repo, now).unwrap()
    }

    /// The store, this world's repository's id, and the time.
    fn store(&self) -> (store::Store, String, rules::Millis) {
        let db = find_file(&self.home, store::FILE_NAME).expect("no store");
        let mut s = store::Store::open(&db).unwrap();
        let now = rules::Millis(
            i64::try_from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis(),
            )
            .unwrap(),
        );
        let repos = s.repositories(now).unwrap();
        assert_eq!(repos.len(), 1, "{repos:?}");
        let id = repos[0].id.clone();
        (s, id, now)
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.file_name().is_some_and(|n| n == name) {
            return Some(p);
        }
        if p.is_dir()
            && let Some(f) = find_file(&p, name)
        {
            return Some(f);
        }
    }
    None
}

/// Two sessions of each tool in one repository, with no core and no network: both are in the
/// store as soon as their hooks return, and the second hears about the first before it edits
/// a file the first edited.
#[test]
fn the_second_session_hears_about_the_first_before_its_edit() {
    for (tool, start, prompt, edit, edited) in [
        (
            "claude-code",
            "session-start",
            "user-prompt-submit",
            "pre-tool-use-edit",
            "post-tool-use-edit",
        ),
        (
            "codex",
            "session-start",
            "user-prompt-submit",
            "pre-tool-use-apply-patch",
            "post-tool-use-apply-patch",
        ),
        (
            "cursor",
            "session-start",
            "before-submit-prompt",
            "pre-tool-use-write",
            "post-tool-use-write",
        ),
        (
            "grok",
            "session-start",
            "user-prompt-submit",
            "pre-tool-use-search-replace",
            "post-tool-use-search-replace",
        ),
    ] {
        let w = World::new(&format!("two-{tool}"));
        let started = Instant::now();
        w.send(&format!("{tool}/{start}"), "one");
        w.send(&format!("{tool}/{prompt}"), "one");
        let first = w.send(&format!("{tool}/{edit}"), "one");
        assert_eq!(told(&first), "", "{tool}: {first}");
        w.send(&format!("{tool}/{edited}"), "one");
        w.send(&format!("{tool}/{start}"), "two");
        let sessions = w.sessions();
        assert_eq!(sessions.len(), 2, "{tool}: {sessions:?}");
        assert!(started.elapsed() < Duration::from_secs(4), "{tool}");
        let second = w.send(&format!("{tool}/{edit}"), "two");
        if tool == "cursor" {
            // Grok Build's desktop app shows no text with an allowed edit: the warning comes
            // with the next answer it shows.
            assert_eq!(second, r#"{"permission":"allow"}"#);
            let next = w.send(&format!("{tool}/{edited}"), "two");
            assert!(!told(&next).is_empty(), "{tool}: {next}");
        } else {
            assert!(!told(&second).is_empty(), "{tool}: {second}");
        }
    }
}

/// Antigravity can't show text before an edit unless it refuses it: the warning reaches the
/// agent at its next step that carries text.
#[test]
fn antigravity_hears_at_its_next_step() {
    let w = World::new("two-agy");
    for n in [
        "session-start",
        "pre-invocation-first",
        "pre-tool-use-write-file",
        "post-tool-use-write-file",
    ] {
        w.send(&format!("antigravity/{n}"), "one");
    }
    w.send("antigravity/session-start", "two");
    w.send("antigravity/pre-invocation-first", "two");
    let edit = w.send("antigravity/pre-tool-use-write-file", "two");
    assert_eq!(edit, r#"{"decision":"allow"}"#);
    let next = w.send("antigravity/pre-invocation-later", "two");
    assert!(!told(&next).is_empty(), "{next}");
}

/// A session started to continue another's work edits only after it restated the work; the old
/// conversation can't edit any more.
#[test]
fn a_takeover_waits_for_the_restatement() {
    let w = World::new("takeover");
    for n in [
        "session-start",
        "user-prompt-submit",
        "pre-tool-use-edit",
        "post-tool-use-edit",
    ] {
        w.send(&format!("claude-code/{n}"), "old");
    }
    let offer = {
        let (mut s, repo, now) = w.store();
        let board = s
            .board(&repo, rules::actions::Surface::Command, now)
            .unwrap();
        let item = board.items[0].id.as_str().to_string();
        let old = s.open_sessions(&repo, now).unwrap()[0].id.clone();
        s.offer_takeover(&item, &old, rules::takeover::TakeoverReason::Person, now)
            .unwrap()
            .id
    };
    let var = checkpoint::handover::TAKEOVER_VAR;
    w.send_with("codex/session-start", "new", &[(var, &offer)]);
    let hint = checkpoint::handover::confirm_hint();

    // Its edits wait.
    let out = w.send("codex/pre-tool-use-apply-patch", "new");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(told(&out), hint);

    // The old conversation is refused (another edit: the same one again would be a repeat).
    let out = w.send("claude-code/pre-tool-use-write", "old");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["hookSpecificOutput"]["permissionDecision"], "deny",
        "{out}"
    );

    // Once the restatement reads, the takeover is confirmed and edits go on.
    let dir = w.repo.join(checkpoint::handover::DIR);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(checkpoint::handover::RESTATED),
        "## Goal\nShip it.\n## Done\nHalf.\n## Failed\nnothing\n## Next\nThe rest.\n## Tests\nPass.\n",
    )
    .unwrap();
    // The agent tries the edit again: a new tool call.
    let s = sample("codex/pre-tool-use-apply-patch");
    let (mut input, env) = w.moved(&s, "new");
    input["tool_use_id"] = json!("call_again");
    let (out, code, _) = w.hook(&s.agent_flag, &s.event_arg, &input, &env);
    assert_eq!(code, 0);
    assert_ne!(told(&out), hint, "{out}");
    let (mut s, _, now) = w.store();
    let t = s.takeover(&offer, now).unwrap();
    assert!(
        !rules::takeover::edits_wait_for_confirm(Some(t.state)),
        "{t:?}"
    );
}
