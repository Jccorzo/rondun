//! An agent is stopped in the middle of an edit, after a checkpoint; `rondun continue` gives
//! the next session the code and the handover; the new session restates the work before it may
//! edit; the old session wakes up and its writes are refused.
//!
//! The agents are scripted (`testkit::fake_agent`). Their hook events go straight into the local
//! store, as `rondun hook` records them; the commands under test run as the real binary,
//! with a temporary HOME and no git config.

use rules::claim::EditVerdict;
use rules::session::{Agent, HookEvent};
use rules::takeover::{TakeoverState, edits_wait_for_confirm};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use store::{EventOutcome, Store};
use testkit::fake_agent::FakeAgent;

struct World {
    root: PathBuf,
    home: PathBuf,
    sync_home: PathBuf,
    work: PathBuf,
}

impl World {
    fn new(name: &str) -> World {
        let root =
            std::env::temp_dir().join(format!("rondun-continue-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = platform::canonical_path(&root).unwrap();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let w = World {
            sync_home: root.join("rondun-home"),
            work: root.join("work"),
            home,
            root,
        };
        let origin = w.root.join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        w.git(&origin, &["init", "-q", "-b", "main"]);
        std::fs::write(origin.join("README.md"), "stats tool\n").unwrap();
        std::fs::create_dir_all(origin.join("src")).unwrap();
        std::fs::write(origin.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(origin.join(".gitignore"), "target/\n.env\n").unwrap();
        w.git(&origin, &["add", "-A"]);
        w.git(&origin, &["commit", "-q", "-m", "start"]);
        w.git(
            &w.root,
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                w.work.to_str().unwrap(),
            ],
        );
        w
    }

    /// The person's git: an identity for their own commits, no global config.
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test Person")
            .env("GIT_AUTHOR_EMAIL", "person@company.test")
            .env("GIT_COMMITTER_NAME", "Test Person")
            .env("GIT_COMMITTER_EMAIL", "person@company.test")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Runs `rondun` as the person would, in `dir`.
    fn rondun(&self, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rondun"));
        cmd.args(args)
            .current_dir(dir)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("RONDUN_HOME", &self.sync_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("RONDUN_TAKEOVER")
            .env_remove("CODEX_HOME")
            .env_remove("GROK_HOME")
            .env_remove("CLAUDE_CONFIG_DIR");
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }

    fn store(&self) -> Store {
        Store::open(&self.sync_home.join("data").join(store::FILE_NAME)).unwrap()
    }
}

fn now() -> rules::Millis {
    rules::Millis(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    )
}

/// A hook event, as `rondun hook` gives it to the store.
fn event(agent: &FakeAgent, kind: HookEvent, seq: i64, root_key: &str) -> store::Event {
    store::Event {
        root_key: root_key.into(),
        repository_name: "work".into(),
        agent: api::Word(Agent::ClaudeCode),
        external_id: agent.external_id.clone(),
        parent_id: None,
        event: api::Word(kind),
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
        transcript_path: Some(agent.transcript.to_string_lossy().into_owned()),
        prompt: None,
        folder: None,
        limit_resets_at: None,
        tool: None,
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A key only a scanner of this shape would flag, made at run time.
fn fake_key() -> String {
    format!("gh{}_{}", "p", "Zq9".repeat(12))
}

#[test]
fn a_stopped_agent_is_continued_and_its_late_writes_are_refused() {
    let w = World::new("main");
    let root_key = format!("path:{}", w.work.display());
    let mut s = w.store();
    let mut seq = 0;
    let mut next = || {
        seq += 1;
        seq
    };

    // The old agent works: two messages from the person, an edit, failing tests piped through
    // grep (exit 0), and a build folder.
    let mut old = FakeAgent::new(&w.home.join(".claude/projects/work"), "conv-old");
    let messages = [
        "Add a `stats` command that prints the word count. It has a --json option.".to_owned(),
        format!(
            "In the JSON the key must be `word_count`. Two spaces of indent per level. Use the token {} for the API.",
            fake_key()
        ),
    ];
    let start = s
        .apply_event(&event(&old, HookEvent::Start, next(), &root_key), now())
        .unwrap();
    let old_id = start.session.unwrap().id;
    for m in &messages {
        old.user(m);
        let mut p = event(&old, HookEvent::Prompt, next(), &root_key);
        p.prompt = Some(m.clone());
        s.apply_event(&p, now()).unwrap();
    }
    old.say("I'll add the command and its tests.");
    old.write(&w.work, "src/stats.rs", "pub fn stats() -> usize { 0 }\n");
    std::fs::create_dir_all(w.work.join("target/debug")).unwrap();
    std::fs::write(w.work.join("target/debug/old-program"), "stale").unwrap();
    old.bash(
        "cargo test 2>&1 | grep -E '^test '",
        "test stats::json_output ... FAILED\ntest stats::indent ... FAILED\ntest result: FAILED. 0 passed; 2 failed",
        0,
    );
    let mut after = event(&old, HookEvent::AfterTools, next(), &root_key);
    after.paths = vec!["src/stats.rs".into()];
    let item = s.apply_event(&after, now()).unwrap().item.unwrap();
    let before = w.git(&w.work, &["status", "--short"]);

    // The hook's checkpoint, after the turn.
    let out = w.rondun(
        &w.work,
        &[
            "checkpoint",
            "save",
            "--session",
            &old_id,
            "--agent",
            "claude-code",
            "--item",
            &item,
            "--transcript",
            old.transcript.to_str().unwrap(),
        ],
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    // A turn with uncommitted changes, kept: counted for the weekly view.
    let kept: u32 = s
        .ledger_facts(rules::Millis(0), "", None, now())
        .unwrap()
        .tallies
        .iter()
        .filter(|(_, k, _)| *k == rules::ledger::TallyKind::KeptUncommitted)
        .map(|(_, _, n)| n)
        .sum();
    assert_eq!(kept, 1);
    assert_eq!(
        w.git(&w.work, &["status", "--short"]),
        before,
        "git status unchanged"
    );

    // Then it is killed in the middle of the next edit.
    old.killed_mid_edit(&w.work, "src/stats.rs", "pub fn stats() -> usize { 0 +");

    // The person continues. The old session still looks alive, so the code goes to a new
    // worktree.
    let out = w.rondun(
        &w.work,
        &["continue", "--with", "claude-code", "--print"],
        &[],
    );
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    let takeover = said
        .lines()
        .find_map(|l| {
            l.strip_prefix("Takeover ")?
                .split(' ')
                .next()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| panic!("no takeover in: {said}"));
    let folder = said
        .lines()
        .find_map(|l| l.strip_prefix("Code restored into a new worktree: "))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("no worktree in: {said}"));
    assert!(said.contains("RONDUN_TAKEOVER="), "{said}");

    // The code is the checkpoint's: not the half edit, and no build folder.
    assert_eq!(
        std::fs::read_to_string(folder.join("src/stats.rs")).unwrap(),
        "pub fn stats() -> usize { 0 }\n"
    );
    assert!(!folder.join("target").exists());

    // The handover: every message word for word (the key hidden), the test verdict read from the
    // output, and no secret in any file.
    let handoff = folder.join(".rondun/handoff");
    let summary = std::fs::read_to_string(handoff.join("summary.md")).unwrap();
    assert!(summary.contains(&messages[0]), "{summary}");
    assert!(
        summary
            .contains("In the JSON the key must be `word_count`. Two spaces of indent per level.")
    );
    assert!(summary.contains("FAILED, exit code 0"), "{summary}");
    assert!(summary.contains("stats::json_output, stats::indent"));
    for f in ["summary.md", "commands.md", "conversation.md", "prompt.txt"] {
        let t = std::fs::read_to_string(handoff.join(f)).unwrap();
        assert!(!t.contains(&fake_key()), "the key reached {f}");
        assert!(
            !t.contains(&*w.home.to_string_lossy()),
            "the home folder reached {f}"
        );
    }
    let conversation = std::fs::read_to_string(handoff.join("conversation.md")).unwrap();
    assert!(conversation.contains("I'll add the command and its tests."));
    assert!(!w.git(&folder, &["status", "--short"]).contains(".rondun"));

    // The old agent keeps its claim until the new session arrives.
    assert_eq!(s.held_claim(&old_id, now()).unwrap().unwrap().item_id, item);

    // The new session starts with the takeover's id; its start hook accepts.
    let mut new = FakeAgent::new(&w.home.join(".claude/projects/continue"), "conv-new");
    let started = s
        .apply_event(&event(&new, HookEvent::Start, next(), &root_key), now())
        .unwrap();
    let new_id = started.session.unwrap().id;
    let t = s
        .accept_at_offset(&takeover, &new_id, Some(1), Some(0), false, now())
        .unwrap();
    assert_eq!(t.state, TakeoverState::Accepted);

    // Its edits wait until it has restated the work.
    let mine = s
        .takeover_of_session(&new_id, now())
        .unwrap()
        .map(|t| t.state);
    assert!(edits_wait_for_confirm(mine));
    assert!(checkpoint::handover::is_restatement(
        ".rondun/handoff/restated.md"
    ));
    let early = w.rondun(
        &folder,
        &["checkpoint", "confirm"],
        &[("RONDUN_TAKEOVER", &takeover)],
    );
    assert_eq!(early.status.code(), Some(2), "{}", text(&early));
    std::fs::write(
        handoff.join("restated.md"),
        "## Goal\nA `stats` command with --json.\n## Done\nThe command exists.\n## Failed\nTwo tests.\n## Next\nThe `word_count` key, then two-space indent.\n## Tests\n2 failed: stats::json_output, stats::indent\n",
    )
    .unwrap();
    let missing = w.rondun(
        &folder,
        &["checkpoint", "confirm"],
        &[("RONDUN_TAKEOVER", &takeover)],
    );
    assert!(
        text(&missing).contains("Run the tests first"),
        "{}",
        text(&missing)
    );
    new.bash("cargo test", "test stats::json_output ... FAILED\ntest stats::indent ... FAILED\ntest result: FAILED. 0 passed; 2 failed",0);
    after_start(&new);
    let ok = w.rondun(
        &folder,
        &["checkpoint", "confirm"],
        &[("RONDUN_TAKEOVER", &takeover)],
    );
    assert!(ok.status.success(), "{}", text(&ok));
    let mine = s
        .takeover_of_session(&new_id, now())
        .unwrap()
        .map(|t| t.state);
    assert_eq!(mine, Some(TakeoverState::Confirmed));
    assert!(!edits_wait_for_confirm(mine));

    // The old agent wakes up and tries to finish its edit: refused.
    let mut late = event(&old, HookEvent::BeforeEdit, next(), &root_key);
    late.paths = vec!["src/stats.rs".into()];
    let answer = s.apply_event(&late, now()).unwrap();
    assert_eq!(answer.outcome, EventOutcome::Refused);
    assert_eq!(answer.verdict, Some(EditVerdict::Refuse));
    assert_eq!(s.held_claim(&new_id, now()).unwrap().unwrap().item_id, item);

    let _ = std::fs::remove_dir_all(&w.root);
}

/// Every file under `dir` named `name`.
fn find_named(dir: &Path, name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(find_named(&p, name));
        } else if e.file_name() == name {
            out.push(p);
        }
    }
    out
}

#[test]
fn a_stopped_agents_plan_reaches_the_next_agent_who_must_restate_it() {
    let w = World::new("plan");
    let root_key = format!("path:{}", w.work.display());
    let mut s = w.store();
    let mut seq = 0;
    let mut next = || {
        seq += 1;
        seq
    };
    let mut old = FakeAgent::new(&w.home.join(".claude/projects/work"), "conv-plan");
    let start = s
        .apply_event(&event(&old, HookEvent::Start, next(), &root_key), now())
        .unwrap();
    let old_id = start.session.unwrap().id;
    old.user("Add a `stats` command. Plan first.");
    old.write(&w.work, "src/stats.rs", "pub fn stats() -> usize { 0 }\n");
    let mut after = event(&old, HookEvent::AfterTools, next(), &root_key);
    after.paths = vec!["src/stats.rs".into()];
    let item = s.apply_event(&after, now()).unwrap().item.unwrap();

    // Plan mode, as Claude Code writes it: the plan file in the tool's own folder, the approved
    // ExitPlanMode call, and a task list. A memory file the plan must never carry.
    let plans = w.home.join(".claude/plans");
    std::fs::create_dir_all(&plans).unwrap();
    let plan_path = plans.join("stats.md");
    let plan = "# Stats\n\n1. Count words.\n2. Print JSON with `word_count`.\n";
    std::fs::write(&plan_path, plan).unwrap();
    let memory = w.home.join(".claude/projects/work/memory/MEMORY.md");
    std::fs::create_dir_all(memory.parent().unwrap()).unwrap();
    std::fs::write(&memory, "MEMORY-MARKER-77aa\n").unwrap();
    let lines = [
        serde_json::json!({"type":"assistant","timestamp":"2026-12-13T03:10:00Z","message":{"role":"assistant","content":[
            {"type":"tool_use","id":"m1","name":"Read","input":{"file_path": memory.to_string_lossy()}}]}}),
        serde_json::json!({"type":"user","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"m1","content":"MEMORY-MARKER-77aa"}]}}),
        serde_json::json!({"type":"assistant","timestamp":"2026-12-13T03:11:00Z","message":{"role":"assistant","content":[
            {"type":"tool_use","id":"e1","name":"ExitPlanMode","input":{"plan": plan, "planFilePath": plan_path.to_string_lossy()}}]}}),
        serde_json::json!({"type":"user","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"e1","content":"User has approved your plan. You can now start coding."}]}}),
        serde_json::json!({"type":"assistant","timestamp":"2026-12-13T03:12:00Z","message":{"role":"assistant","content":[
            {"type":"tool_use","id":"c1","name":"TaskCreate","input":{"subject":"Count words","description":"","activeForm":"Counting"}}]}}),
        serde_json::json!({"type":"user","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"c1","content":"Task #1 created successfully: Count words"}]},"toolUseResult":{"task":{"id":"1","subject":"Count words"}}}),
    ];
    let mut lines_text = std::fs::read_to_string(&old.transcript).unwrap();
    for l in lines {
        lines_text.push_str(&l.to_string());
        lines_text.push('\n');
    }
    std::fs::write(&old.transcript, lines_text).unwrap();

    let out = w.rondun(
        &w.work,
        &[
            "checkpoint",
            "save",
            "--session",
            &old_id,
            "--agent",
            "claude-code",
            "--item",
            &item,
            "--transcript",
            old.transcript.to_str().unwrap(),
        ],
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    // The checkpoint has its plan.md: the approved plan and the steps, and nothing else of the
    // tool's folder.
    let saved = find_named(&w.sync_home, "plan.md");
    assert_eq!(saved.len(), 1, "{saved:?}");
    let saved = std::fs::read_to_string(&saved[0]).unwrap();
    assert!(
        saved.contains("## Plan (approved by the person)\n\n# Stats\n\n1. Count words."),
        "{saved}"
    );
    assert!(saved.contains("- [ ] Count words"), "{saved}");
    assert!(!saved.contains("MEMORY-MARKER-77aa"));
    assert!(!saved.contains(&*w.home.to_string_lossy()));

    let out = w.rondun(
        &w.work,
        &["continue", "--with", "claude-code", "--print"],
        &[],
    );
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    let takeover = said
        .lines()
        .find_map(|l| {
            l.strip_prefix("Takeover ")?
                .split(' ')
                .next()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| panic!("no takeover in: {said}"));
    let folder = said
        .lines()
        .find_map(|l| l.strip_prefix("Code restored into a new worktree: "))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("no worktree in: {said}"));
    let handoff = folder.join(".rondun/handoff");
    assert_eq!(
        std::fs::read_to_string(handoff.join("plan.md")).unwrap(),
        saved
    );
    let summary = std::fs::read_to_string(handoff.join("summary.md")).unwrap();
    assert!(summary.find("## Plan of the stopped agent") < summary.find("**Stopped agent:**"));
    for f in ["summary.md", "commands.md", "conversation.md", "plan.md"] {
        let t = std::fs::read_to_string(handoff.join(f)).unwrap();
        assert!(!t.contains("MEMORY-MARKER-77aa"), "the memory reached {f}");
        assert!(
            !t.contains("ExitPlanMode"),
            "the plan mode call reached {f}"
        );
    }

    // The new session must restate the plan too.
    let mut new = FakeAgent::new(&w.home.join(".claude/projects/continue"), "conv-new2");
    let started = s
        .apply_event(&event(&new, HookEvent::Start, next(), &root_key), now())
        .unwrap();
    let new_id = started.session.unwrap().id;
    s.accept_at_offset(&takeover, &new_id, Some(1), Some(0), false, now())
        .unwrap();
    let rest =
        "## Done\nNothing yet.\n## Failed\nnothing\n## Next\nCount words.\n## Tests\nPassed.\n";
    std::fs::write(
        handoff.join("restated.md"),
        format!("## Goal\nA stats command.\n{rest}"),
    )
    .unwrap();
    let refused = w.rondun(
        &folder,
        &["checkpoint", "confirm"],
        &[("RONDUN_TAKEOVER", &takeover)],
    );
    assert_eq!(refused.status.code(), Some(2), "{}", text(&refused));
    assert!(text(&refused).contains("Restate the plan too: which steps are left."));
    std::fs::write(
        handoff.join("restated.md"),
        format!("## Goal\nA stats command.\n## Plan\nBoth steps are left.\n{rest}"),
    )
    .unwrap();
    new.bash("cargo test", "test result: ok. 2 passed; 0 failed", 0);
    after_start(&new);
    let ok = w.rondun(
        &folder,
        &["checkpoint", "confirm"],
        &[("RONDUN_TAKEOVER", &takeover)],
    );
    assert!(ok.status.success(), "{}", text(&ok));
    let t = s.takeover(&takeover, now()).unwrap();
    assert_eq!(t.state, TakeoverState::Confirmed);
    assert!(
        t.restated
            .unwrap()
            .contains("\"plan\":\"Both steps are left.\"")
    );

    let _ = std::fs::remove_dir_all(&w.root);
}

#[test]
fn continue_runs_the_next_tool_directly_with_takeover_and_tool_sandbox() {
    let mut w = World::new("direct");
    w.sync_home = short_home();
    let old = FakeAgent::new(&w.home.join(".claude/projects/work"), "old");
    let key = format!("path:{}", w.work.display());
    let mut s = w.store();
    let mut edit = event(&old, HookEvent::AfterTools, 1, &key);
    edit.paths = vec!["src/main.rs".into()];
    std::fs::write(w.work.join("src/main.rs"), "fn main(){/*work*/}").unwrap();
    let answer = s.apply_event(&edit, now()).unwrap();
    let out = w.rondun(
        &w.work,
        &[
            "checkpoint",
            "save",
            "--session",
            &answer.session.unwrap().id,
            "--agent",
            "claude-code",
            "--item",
            &answer.item.unwrap(),
        ],
        &[],
    );
    assert!(out.status.success(), "{}", text(&out));
    stand_in(
        &w.root,
        "codex",
        r#"#!/bin/sh
printf '%s\n%s\n' "$RONDUN_TAKEOVER" "$*" > out.txt
"#,
    );
    let path = tool_path(&w.root);
    let out = w.rondun(
        &w.work,
        &[
            "continue", "--here", "--with", "codex", "--model", "gpt-5.5", "--effort", "high",
        ],
        &[("PATH", &path)],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        w.work.join(".rondun/handoff/summary.md").is_file(),
        "{}",
        text(&out)
    );
    let script = std::fs::read_to_string(w.work.join(".rondun/handoff/start.sh")).unwrap();
    assert!(!script.contains("sandbox-exec"), "{script}");
    assert!(!script.contains("folders are closed"));
    assert!(script.contains("--sandbox workspace-write"), "{script}");
    let result = std::fs::read_to_string(w.work.join("out.txt")).unwrap_or_default();
    let mut lines = result.lines();
    let takeover = lines.next().unwrap_or("");
    let args = lines.next().unwrap_or("");
    assert!(!takeover.is_empty(), "RONDUN_TAKEOVER missing: {result}");
    assert!(args.contains("--sandbox workspace-write"), "{result}");
    // The model and the effort asked for reach the tool, before the prompt.
    assert!(
        args.contains("--model gpt-5.5 --config model_reasoning_effort=\"high\" "),
        "{result}"
    );
    let _ = std::fs::remove_dir_all(&w.sync_home);
    let _ = std::fs::remove_dir_all(&w.root);
}

#[tokio::test]
async fn start_sh_is_written_whole_and_runs_the_wrapped_command() {
    use std::fs;
    if platform::Os::current() != platform::Os::MacOs {
        return;
    }
    let w = World::new("script");
    let work = platform::canonical_path(&w.work).unwrap();
    let tmp = w.root.join("scratch");
    fs::create_dir_all(work.join(checkpoint::handover::DIR)).unwrap();
    fs::create_dir_all(&tmp).unwrap();
    let folders = platform::Folders::resolve(
        platform::Os::current(),
        &platform::Vars {
            home: Some(w.home.clone()),
            rondun_home: Some(w.sync_home.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    folders.create().unwrap();
    let lock = platform::CoreLock::try_acquire(&folders).unwrap().unwrap();
    let socket = w.root.join("run/f.sock");
    let _listener =
        platform::socket::CoreListener::bind(&platform::CoreAddress::Socket(socket.clone()), &lock)
            .unwrap();
    let mut spec = platform::fence::FenceSpec {
        home: w.home.clone(),
        worktree: work.clone(),
        git_common_dir: work.join(".git"),
        tmpdir: tmp.clone(),
        allow_rw: vec![],
        allow_ro: vec![],
        deny: vec![],
        socket: socket.clone(),
    };
    spec.protect(Agent::Codex, &folders);
    let saved = "go on, don't run $(exit 1)";
    assert!(
        checkpoint::launch::fenced(Agent::OpenCode, &work, saved, "takeover", &[], &spec).is_err()
    );
    for agent in [
        Agent::Codex,
        Agent::ClaudeCode,
        Agent::Cursor,
        Agent::Antigravity,
    ] {
        let l = checkpoint::launch::fenced(
            agent,
            &work,
            saved,
            "takeover",
            &["cargo test".into(), "bad)*".into()],
            &spec,
        )
        .unwrap();
        assert!(l.starts && l.fenced);
        assert_eq!(l.program, "/usr/bin/sandbox-exec");
        assert!(
            l.env
                .contains(&("RONDUN_FENCE_SOCKET".into(), socket.display().to_string()))
        );
        assert!(
            l.env
                .contains(&("TMPDIR".into(), tmp.display().to_string()))
        );
        let script = fs::read_to_string(&l.script).unwrap();
        assert!(script.ends_with(&format!("exec {}\n", l.line())));
        let line = match agent {
            Agent::ClaudeCode => {
                fs::read_to_string(work.join(".rondun/fence/claude.json")).unwrap()
            }
            _ => script.clone(),
        };
        assert!(!line.contains("bad)*"));
        match agent {
            Agent::ClaudeCode => {
                assert!(line.contains("Bash(cargo test:*)") && line.contains("SessionStart"))
            }
            Agent::Cursor => assert!(
                line.contains("Bash(cargo test *)")
                    && line.contains("GROK_CURSOR_HOOKS_ENABLED=false")
            ),
            Agent::Antigravity => assert!(
                line.contains("command(cargo test)") && line.contains("--prompt-interactive")
            ),
            Agent::OpenCode => unreachable!("OpenCode is not fenced"),
            Agent::Codex => {
                assert!(line.contains("danger-full-access") && !line.contains("cargo test"))
            }
        }
        // Run a shell stand-in, never an installed tool.
        let standin = work.join("fake");
        fs::write(
            &standin,
            "#!/bin/sh\nfor last do :; done\nprintf '%s' \"$last\" > received\n",
        )
        .unwrap();
        platform::set_executable(&standin, true).unwrap();
        let fake = script.replacen(
            &format!(" {} ", checkpoint::launch::program(agent)),
            " ./fake ",
            1,
        );
        assert_ne!(script, fake);
        let out = Command::new("/bin/sh")
            .args(["-c", &fake])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(fs::read_to_string(work.join("received")).unwrap(), saved);
    }
    fs::remove_file(socket).unwrap();
}

/// A `PATH` of `dir` and the system's folders: `/usr/bin` and `/bin`, or on Windows the
/// folders of this `PATH` that hold git, which isn't in a fixed place there.
fn tool_path(dir: &Path) -> String {
    let mut dirs = vec![dir.to_path_buf()];
    if platform::Os::current() == platform::Os::Windows {
        dirs.extend(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .filter(|d| d.join("git.exe").is_file()),
        );
    } else {
        dirs.extend([PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
    }
    std::env::join_paths(dirs)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

/// A stand-in for the tool `name` in `dir` that runs the `sh` `script`, found by `continue` as
/// the tool's program. macOS and Linux: the script itself, named `name`. Windows: `name.cmd`,
/// the way npm installs a tool, which hands its arguments to the script under Git for Windows'
/// `sh` (so the script reads them as it would on the other systems, and `continue` is tested
/// with a batch file).
fn stand_in(dir: &Path, name: &str, script: &str) -> PathBuf {
    if platform::Os::current() != platform::Os::Windows {
        let file = dir.join(name);
        std::fs::write(&file, script).unwrap();
        platform::set_executable(&file, true).unwrap();
        return file;
    }
    let body = dir.join(format!("{name}.sh"));
    std::fs::write(&body, script).unwrap();
    let out = Command::new("git").arg("--exec-path").output().unwrap();
    let exec = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let sh = exec
        .ancestors()
        .map(|a| a.join("bin").join("sh.exe"))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("no sh.exe of Git for Windows above {}", exec.display()));
    let file = dir.join(format!("{name}.cmd"));
    std::fs::write(
        &file,
        format!("@\"{}\" \"{}\" %*\r\n", sh.display(), body.display()),
    )
    .unwrap();
    file
}

fn short_home() -> PathBuf {
    // Short, for the Unix socket path limit; `/tmp` is not a folder on Windows.
    let tmp = if platform::Os::current() == platform::Os::Windows {
        std::env::temp_dir()
    } else {
        PathBuf::from("/tmp")
    };
    let path = platform::canonical_path(&tmp)
        .unwrap()
        .join(format!("rf-{}", &store::new_id()[..12]));
    std::fs::create_dir(&path).unwrap();
    path
}

#[test]
fn a_probe_from_another_tool_version_is_run_again() {
    if platform::Os::current() != platform::Os::MacOs {
        return;
    }
    let mut w = World::new("probe");
    w.sync_home = short_home();
    let path = format!("{}:/usr/bin:/bin", w.root.display());
    for agent in [
        Agent::ClaudeCode,
        Agent::Codex,
        Agent::Cursor,
        Agent::Antigravity,
    ] {
        let name = checkpoint::launch::program(agent);
        let fake = w.root.join(name);
        for v in ["1", "2"] {
            std::fs::write(&fake, format!("#!/bin/sh\necho {v}\n")).unwrap();
            platform::set_executable(&fake, true).unwrap();
            let out = w.rondun(
                &w.work,
                &["fence", "probe", "--tool", name],
                &[("PATH", &path)],
            );
            assert!(
                out.status.success() && text(&out).contains("fenced (checked "),
                "{}",
                text(&out)
            );
            let stored = w.store().probe(agent, now()).unwrap().unwrap();
            assert_eq!(stored.version, v);
            assert!(stored.result.is_ok());
        }
    }
    std::fs::remove_dir_all(&w.sync_home).unwrap();
}

#[test]
fn a_missing_tool_refuses_continue_and_keeps_handover_files() {
    let mut w = World::new("missing-tool");
    w.sync_home = short_home();
    let old = FakeAgent::new(&w.home.join(".claude/projects/work"), "old");
    let key = format!("path:{}", w.work.display());
    let mut s = w.store();
    let start = s
        .apply_event(&event(&old, HookEvent::Start, 1, &key), now())
        .unwrap();
    let old_id = start.session.unwrap().id;
    let mut ed = event(&old, HookEvent::AfterTools, 2, &key);
    ed.paths = vec!["src/main.rs".into()];
    let item = s.apply_event(&ed, now()).unwrap().item.unwrap();
    let mut stop = event(&old, HookEvent::TurnFailed, 3, &key);
    stop.reason = Some(api::Word(rules::session::PauseReason::RateLimit));
    s.apply_event(&stop, now()).unwrap();
    let save = w.rondun(
        &w.work,
        &[
            "checkpoint",
            "save",
            "--session",
            &old_id,
            "--agent",
            "claude-code",
            "--item",
            &item,
        ],
        &[],
    );
    assert!(save.status.success(), "{}", text(&save));

    // A model or an effort the tool can't be started with is refused before anything is
    // written, and both need the tool named.
    for (args, says) in [
        (
            vec![
                "continue",
                &item,
                "--with",
                "antigravity",
                "--effort",
                "minimal",
            ],
            "Antigravity can't be started with Minimal effort",
        ),
        (
            vec!["continue", &item, "--with", "codex", "--effort", "max"],
            "Codex can't be started with Max effort",
        ),
        (
            vec!["continue", &item, "--with", "codex", "--effort", "most"],
            "unknown effort `most`",
        ),
        (
            vec!["continue", &item, "--with", "grok", "--model", "a;b"],
            "A model's name is letters, digits, spaces",
        ),
        (vec!["continue", &item, "--model", "opus"], "--with"),
    ] {
        let out = w.rondun(&w.work, &args, &[]);
        assert!(!out.status.success(), "{args:?}: {}", text(&out));
        assert!(text(&out).contains(says), "{args:?}: {}", text(&out));
        assert!(!w.work.join(".rondun/handoff").exists(), "{args:?}");
    }

    // A PATH without `codex` refuses cleanly while leaving handover files on disk.
    let path = tool_path(&w.root.join("no-tools-here"));
    let out = w.rondun(
        &w.work,
        &["continue", &item, "--with", "codex"],
        &[("PATH", &path)],
    );
    assert!(!out.status.success(), "{}", text(&out));
    let output = text(&out);
    assert!(
        output.contains("was not found") && output.contains("--print"),
        "{output}"
    );
    assert!(w.work.join(".rondun/handoff/summary.md").is_file());
    let _ = std::fs::remove_dir_all(&w.sync_home);
    let _ = std::fs::remove_dir_all(&w.root);
}

#[test]
fn a_symlinked_tool_chain_and_tool_inside_own_home_pass_the_probe() {
    if platform::Os::current() != platform::Os::MacOs {
        return;
    }
    let mut w = World::new("symlink-probe");
    w.sync_home = short_home();
    // 1. Two-hop symlink chain (like Claude Code's ~/.local/bin/claude -> versions/X -> bundle).
    let bin_dir = w.home.join(".local/bin");
    let bundle_dir = w.home.join(".local/share/claude/versions/bundles/v1");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&bundle_dir).unwrap();
    let real_claude = bundle_dir.join("claude");
    std::fs::write(&real_claude, "#!/bin/sh\necho 2.1.347\n").unwrap();
    platform::set_executable(&real_claude, true).unwrap();
    let mid = w.home.join(".local/share/claude/versions/2.1.347");
    platform::make_link(Path::new("bundles/v1/claude"), &mid).unwrap();
    platform::make_link(&mid, &bin_dir.join("claude")).unwrap();

    // 2. Symlink into the tool's own allow_rw folder (like Codex's ~/.local/bin/codex -> ~/.codex/...).
    let codex_bin = w.home.join(".codex/packages/bin");
    std::fs::create_dir_all(&codex_bin).unwrap();
    let real_codex = codex_bin.join("codex");
    std::fs::write(&real_codex, "#!/bin/sh\necho codex-cli 0.177.4\n").unwrap();
    platform::set_executable(&real_codex, true).unwrap();
    platform::make_link(&real_codex, &bin_dir.join("codex")).unwrap();

    let path = format!("{}:/usr/bin:/bin", bin_dir.display());
    for name in ["claude", "codex"] {
        let out = w.rondun(
            &w.work,
            &["fence", "probe", "--tool", name],
            &[("PATH", &path)],
        );
        assert!(
            out.status.success() && text(&out).contains("fenced (checked "),
            "{name}: {}",
            text(&out)
        );
    }
    std::fs::remove_dir_all(&w.sync_home).unwrap();
}

#[tokio::test]
async fn local_continue_start_restores_hands_over_and_reuses_running_launch() {
    // The start script is `sh`: everywhere but Windows.
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let mut w = World::new("c3-start");
    w.sync_home = short_home();
    let old = FakeAgent::new(&w.home.join(".codex/sessions/work"), "codex-old");
    let key = format!("path:{}", w.work.display());
    let mut s = w.store();
    let mut start_ev = event(&old, HookEvent::Start, 1, &key);
    start_ev.agent = api::Word(Agent::Codex);
    start_ev.folder = Some(w.work.to_string_lossy().into_owned());
    let started = s.apply_event(&start_ev, now()).unwrap();
    let old_id = started.session.unwrap().id;
    let mut prompt_ev = event(&old, HookEvent::Prompt, 2, &key);
    prompt_ev.agent = api::Word(Agent::Codex);
    prompt_ev.prompt = Some("Implement the C3 handover plan".into());
    prompt_ev.title = Some("Implement the C3 handover plan".into());
    prompt_ev.folder = Some(w.work.to_string_lossy().into_owned());
    let prompt_ans = s.apply_event(&prompt_ev, now()).unwrap();
    // Session has NO item yet (never emitted edit paths).
    assert!(prompt_ans.item.is_none());
    let save = w.rondun(
        &w.work,
        &[
            "checkpoint",
            "save",
            "--session",
            &old_id,
            "--agent",
            "codex",
        ],
        &[],
    );
    assert!(save.status.success(), "{}", text(&save));

    // Put a fake `claude` binary inside temp HOME/.local/bin so find_executable finds it.
    let bin_dir = w.home.join(".local/bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let fake_claude = bin_dir.join("claude");
    std::fs::write(&fake_claude, "#!/bin/sh\necho '2.1.347 (Claude Code)'\n").unwrap();
    platform::set_executable(&fake_claude, true).unwrap();

    // Point RONDUN_HOME and HOME to our test dirs via Folders.
    let folders = platform::Folders::resolve(
        platform::Os::current(),
        &platform::Vars {
            home: Some(w.home.clone()),
            rondun_home: Some(w.sync_home.clone()),
            user_id: Some("test".into()),
            ..Default::default()
        },
    )
    .unwrap();
    folders.create().unwrap();

    // Verify local_continue_start works directly for the item-less paused Codex session without
    // requiring any fence probe or Seatbelt wrapper.
    let local = std::sync::Arc::new(local_core::stored::StoreLocal::new(s, now));
    local.keep_files_in(folders.clone());

    let req = api::local::ContinueStart::Session {
        session: api::SessionId::new(&old_id),
        with: api::Word(Agent::ClaudeCode),
        model: None,
        effort: None,
    };
    let prev_home = std::env::var_os("HOME");
    let prev_path = std::env::var_os("PATH");
    // SAFETY: single-process nextest test binary runs each test in its own process.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("HOME", &w.home);
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin_dir.display()));
    }
    let first = local_core::continue_work::start_local(local.clone(), &folders, &req, now())
        .expect("local_continue_start succeeds");
    assert!(Path::new(&first.script).is_file());
    let script_text = std::fs::read_to_string(&first.script).unwrap();
    assert!(!script_text.contains("sandbox-exec"), "{script_text}");
    assert!(
        script_text.contains("export RONDUN_TAKEOVER="),
        "{script_text}"
    );
    assert!(
        Path::new(&first.folder)
            .join(".rondun/handoff/summary.md")
            .is_file()
    );
    let second = local_core::continue_work::start_local(local.clone(), &folders, &req, now())
        .expect("second click reuses running launch");
    assert_eq!(first.launch, second.launch);
    assert_eq!(first.folder, second.folder);
    assert!(!script_text.contains("--model") && !script_text.contains("--effort"));

    // A click with a model and an effort is not the same start: it gets its own launch and
    // a script that carries them before the prompt.
    let chosen = api::local::ContinueStart::Session {
        session: api::SessionId::new(&old_id),
        with: api::Word(Agent::ClaudeCode),
        model: Some("opus".into()),
        effort: Some(api::Word(rules::launch::Effort::High)),
    };
    let third = local_core::continue_work::start_local(local.clone(), &folders, &chosen, now())
        .expect("a start with a model and an effort");
    assert_ne!(third.launch, first.launch);
    let chosen_text = std::fs::read_to_string(&third.script).unwrap();
    assert!(
        chosen_text.contains("exec claude --model opus --effort high "),
        "{chosen_text}"
    );
    let again = local_core::continue_work::start_local(local.clone(), &folders, &chosen, now())
        .expect("the same choice again reuses its launch");
    assert_eq!(third.launch, again.launch);
    // A choice the provider has no setting for is refused, and the script stays as it was.
    for (with, model, effort) in [
        (
            Agent::Antigravity,
            None,
            Some(rules::launch::Effort::Minimal),
        ),
        (Agent::Cursor, Some("$(x)"), None),
        (Agent::Codex, None, Some(rules::launch::Effort::Max)),
        (
            Agent::ClaudeCode,
            Some("--dangerously-skip-permissions"),
            None,
        ),
    ] {
        let bad = api::local::ContinueStart::Session {
            session: api::SessionId::new(&old_id),
            with: api::Word(with),
            model: model.map(str::to_owned),
            effort: effort.map(api::Word),
        };
        let (refusal, _) =
            local_core::continue_work::start_local(local.clone(), &folders, &bad, now())
                .expect_err("refused");
        assert_eq!(refusal.code, rules::Code::BadInput, "{}", refusal.message);
    }
    assert_eq!(std::fs::read_to_string(&third.script).unwrap(), chosen_text);
    #[allow(unsafe_code)]
    unsafe {
        if let Some(h) = prev_home {
            std::env::set_var("HOME", h);
        }
        if let Some(p) = prev_path {
            std::env::set_var("PATH", p);
        }
    }
    let _ = std::fs::remove_dir_all(&first.folder);
    let _ = std::fs::remove_dir_all(&w.sync_home);
}

// FakeAgent stamps December 13 on every line. Use the byte offset captured on accept.
fn after_start(agent: &FakeAgent) {
    let text = std::fs::read_to_string(&agent.transcript).unwrap();
    let mut out = String::new();
    for line in text.lines() {
        let mut v: serde_json::Value = serde_json::from_str(line).unwrap();
        v.as_object_mut().unwrap().remove("timestamp");
        out.push_str(&v.to_string());
        out.push('\n');
    }
    std::fs::write(&agent.transcript, out).unwrap();
}

#[test]
fn the_command_and_the_route_produce_the_same_handover() {
    use local_core::{
        local::{ApiCall, Surface},
        local_routes::MachineFacts,
        stored::StoreLocal,
    };
    if platform::Os::current() == platform::Os::Windows {
        return;
    }
    let w = World::new("parity");
    let old = FakeAgent::new(&w.home.join(".claude/projects/work"), "before");
    let mut db = w.store();
    let mut e = event(
        &old,
        HookEvent::TurnFailed,
        1,
        &format!("path:{}", w.work.display()),
    );
    e.folder = Some(w.work.to_string_lossy().into_owned());
    e.reason = Some(api::Word(rules::session::PauseReason::RateLimit));
    let id = db.apply_event(&e, now()).unwrap().session.unwrap().id;
    let saved = w.rondun(
        &w.work,
        &[
            "checkpoint",
            "save",
            "--session",
            &id,
            "--agent",
            "claude-code",
        ],
        &[],
    );
    assert!(saved.status.success(), "{}", text(&saved));
    let bin = w.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("codex");
    std::fs::write(&fake, "#!/bin/sh\necho \"$RONDUN_TAKEOVER\" > started\ni=0\nwhile [ ! -e done ] && [ $i -lt 100 ]; do sleep 0.05; i=$((i+1)); done\n").unwrap();
    platform::set_executable(&fake, true).unwrap();
    std::thread::scope(|scope| {
        let app = scope.spawn(|| {
            w.rondun(
                &w.work,
                &["continue", "--worktree", "--with", "codex"],
                &[("PATH", &format!("{}:/usr/bin:/bin", bin.display()))],
            )
        });
        let start = std::time::Instant::now();
        let launch = loop {
            if let Some(row) = db.active_launch_for_session(&id, now()).unwrap()
                && Path::new(&row.folder).join("started").exists()
            {
                break row;
            }
            assert!(
                !app.is_finished() && start.elapsed().as_secs() < 15,
                "CLI launch is visible to the app"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        };
        let folder = Path::new(&launch.folder);
        assert_eq!(
            std::fs::read_to_string(folder.join("started"))
                .unwrap()
                .trim(),
            launch.takeover
        );
        let local = StoreLocal::new(db, now);
        local.keep_files_in(
            platform::Folders::resolve(
                platform::Os::current(),
                &platform::Vars {
                    home: Some(w.home.clone()),
                    rondun_home: Some(w.sync_home.clone()),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        let body = serde_json::to_value(api::local::ContinueStart::Session {
            session: api::SessionId::new(id),
            with: api::Word(Agent::Codex),
            model: None,
            effort: None,
        })
        .unwrap();
        let answer = local
            .continue_route(&ApiCall {
                method: api::Method::Post,
                path: "/v0/local/continue/start",
                body: Some(&body),
                surface: Surface::App,
            })
            .unwrap();
        assert_eq!(answer.status, 200, "{}", answer.body);
        let started: api::local::ContinueStarted = serde_json::from_value(answer.body).unwrap();
        assert_eq!(started.launch.as_str(), launch.id);
        assert_eq!(started.folder, launch.folder);
        assert!(folder.join(".rondun/handoff/summary.md").is_file());
        assert_eq!(
            Path::new(&started.script),
            folder.join(".rondun/handoff/start.sh")
        );
        std::fs::write(folder.join("done"), "").unwrap();
        let output = app.join().unwrap();
        assert!(output.status.success(), "{}", text(&output));
        assert_eq!(
            local
                .try_with(|s, t| s.launch(&launch.id, t).unwrap().state)
                .unwrap(),
            rules::launch::LaunchState::Ended
        );
    });
}

#[tokio::test]
async fn stopped_session_continues_in_place_replaces_fenced_launch_and_inherits_plan_and_title() {
    let mut w = World::new("seamless");
    w.sync_home = short_home();
    let folders = platform::Folders::resolve(
        platform::Os::current(),
        &platform::Vars {
            home: Some(w.home.clone()),
            rondun_home: Some(w.sync_home.clone()),
            user_id: Some("test".into()),
            ..Default::default()
        },
    )
    .unwrap();
    folders.create().unwrap();

    let key = format!("path:{}", w.work.display());
    let old = FakeAgent::new(&w.home.join(".codex/sessions/work"), "codex-stopped");
    let mut s = w.store();
    let mut start_ev = event(&old, HookEvent::Start, 1, &key);
    start_ev.agent = api::Word(Agent::Codex);
    start_ev.folder = Some(w.work.to_string_lossy().into_owned());
    let old_id = s.apply_event(&start_ev, now()).unwrap().session.unwrap().id;
    let repo_id = s.session(&old_id, now()).unwrap().repository_id;

    // Create a linked project plan file and reference it in the stopped session's prompt.
    let project =
        local_core::files::project_of_repository(&mut s, &folders, &repo_id, now()).unwrap();
    let plan_rel = "personal/plans/ship-seamless.md";
    local_core::files::write_text(
        &mut s,
        &folders,
        &project.id,
        plan_rel,
        "# Ship seamless handover\n\n- [x] Drop Seatbelt\n- [ ] Continue in place\n",
        None,
        rules::project_file::VersionSource::Folder,
        None,
        now(),
    )
    .unwrap();
    let mut prompt_ev = event(&old, HookEvent::Prompt, 2, &key);
    prompt_ev.agent = api::Word(Agent::Codex);
    prompt_ev.prompt = Some(format!(
        "Read and implement the plan at .rondun/files/{}/{plan_rel}",
        project.folder
    ));
    prompt_ev.title = Some("Read and implement the plan at…".into());
    prompt_ev.folder = Some(w.work.to_string_lossy().into_owned());
    s.apply_event(&prompt_ev, now()).unwrap();

    // Stop Codex at a usage limit and save a checkpoint.
    let mut stop_ev = event(&old, HookEvent::TurnFailed, 3, &key);
    stop_ev.agent = api::Word(Agent::Codex);
    stop_ev.reason = Some(api::Word(rules::session::PauseReason::RateLimit));
    stop_ev.folder = Some(w.work.to_string_lossy().into_owned());
    let stop_ans = s.apply_event(&stop_ev, now()).unwrap();
    let item_id = stop_ans.item.unwrap();
    let save = w.rondun(
        &w.work,
        &[
            "checkpoint",
            "save",
            "--session",
            &old_id,
            "--agent",
            "codex",
            "--item",
            &item_id,
        ],
        &[],
    );
    assert!(save.status.success(), "{}", text(&save));

    // Seed a legacy `fenced = 1` launch with a stale sandbox-exec start.sh (like pre-v0.1.13).
    let stale_offer = s
        .offer_takeover(
            &item_id,
            &old_id,
            rules::takeover::TakeoverReason::Limit,
            now(),
        )
        .unwrap();
    let stale_launch_id = store::new_id();
    let stale_dir = w.root.join("stale-worktree");
    std::fs::create_dir_all(stale_dir.join(".rondun/handoff")).unwrap();
    std::fs::write(
        stale_dir.join(".rondun/handoff/start.sh"),
        "#!/bin/sh\nexec /usr/bin/sandbox-exec -f /tmp/old.sb agy\n",
    )
    .unwrap();
    s.prepare_launch(
        &stale_launch_id,
        &stale_offer.id,
        Agent::Antigravity,
        &stale_dir.to_string_lossy(),
        "/tmp/old.sock",
        now(),
    )
    .unwrap();
    s.move_launch(&stale_launch_id, rules::launch::LaunchMove::Start, now())
        .unwrap();

    // Provide a fake `agy` executable on PATH.
    let bin_dir = w.home.join(".local/bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    stand_in(&bin_dir, "agy", "#!/bin/sh\necho agy\n");

    let local = std::sync::Arc::new(local_core::stored::StoreLocal::new(s, now));
    local.keep_files_in(folders.clone());
    let req = api::local::ContinueStart::Session {
        session: api::SessionId::new(&old_id),
        with: api::Word(Agent::Antigravity),
        model: None,
        effort: None,
    };
    let prev_home = std::env::var_os("HOME");
    let prev_path = std::env::var_os("PATH");
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("HOME", &w.home);
        std::env::set_var("PATH", tool_path(&bin_dir));
    }
    let started = local_core::continue_work::start_local(local.clone(), &folders, &req, now())
        .expect("seamless continue succeeds");
    #[allow(unsafe_code)]
    unsafe {
        if let Some(h) = prev_home {
            std::env::set_var("HOME", h);
        }
        if let Some(p) = prev_path {
            std::env::set_var("PATH", p);
        }
    }

    // 1. Legacy fenced launch was retired and NOT reused.
    assert_ne!(started.launch.as_str(), stale_launch_id);
    assert_eq!(
        local
            .try_with(|db, t| db.launch(&stale_launch_id, t).unwrap().state)
            .unwrap(),
        rules::launch::LaunchState::Ended
    );
    // 2. Stopped session continued in-place in `w.work` (no sibling worktree).
    assert_eq!(PathBuf::from(&started.folder), w.work);
    // 3. Direct start.sh & seamless prompt point to live mirrored plan file without sandbox-exec or restated.md.
    let script = std::fs::read_to_string(&started.script).unwrap();
    assert!(!script.contains("sandbox-exec"), "{script}");
    assert!(script.contains("export RONDUN_TAKEOVER="), "{script}");
    let prompt_txt = std::fs::read_to_string(w.work.join(".rondun/handoff/prompt.txt")).unwrap();
    assert!(
        prompt_txt.contains(&format!(".rondun/files/{}/{plan_rel}", project.folder)),
        "{prompt_txt}"
    );
    assert!(!prompt_txt.contains("restated.md"), "{prompt_txt}");
    assert!(
        w.work
            .join(format!(".rondun/files/{}/{plan_rel}", project.folder))
            .is_file()
    );

    // 4. Continued Antigravity session inherits the plan and real title (not handover boilerplate).
    local.with(|db, t| {
        let active = db.launch(started.launch.as_str(), t).unwrap();
        let new_agent = FakeAgent::new(&w.home.join(".gemini/sessions"), "agy-next");
        let mut s_ev = event(&new_agent, HookEvent::Start, 4, &key);
        s_ev.agent = api::Word(Agent::Antigravity);
        s_ev.title = Some("Continue this work from Codex. You are continuing…".into());
        s_ev.folder = Some(w.work.to_string_lossy().into_owned());
        let new_id = db.apply_event(&s_ev, t).unwrap().session.unwrap().id;
        db.accept_takeover(&active.takeover, &new_id, Some(1), t)
            .unwrap();
        let sp = local_core::files::views::session_plan(db, &folders, &new_id, t).unwrap();
        let sp = sp(&folders);
        assert_eq!(sp.file_path.as_deref(), Some(plan_rel));
        assert_eq!(sp.steps.len(), 2);
        let mut board = db.board(&repo_id, rules::actions::Surface::App, t).unwrap();
        let titles = local_core::files::views::board_titles(db, &folders, &board, t);
        assert!(titles.need_files());
        titles.read(&folders, &mut board);
        let agy_sv = board
            .sessions
            .iter()
            .find(|sv| sv.id.as_str() == new_id)
            .expect("new session on board");
        assert_eq!(agy_sv.title.as_deref(), Some("Ship seamless handover"));
    });

    let _ = std::fs::remove_dir_all(&w.sync_home);
    let _ = std::fs::remove_dir_all(&w.root);
}
