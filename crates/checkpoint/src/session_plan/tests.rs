use super::*;
use crate::shelf::{CONVERSATION_FILE, Shelf, Take, team_facts_file};
use crate::testutil::{TempDir, clone_with_work};
use rules::checkpoint::CheckpointMode;
use serde_json::json;
use std::path::PathBuf;

/// A sample under `crates/testkit/plans/`, with `{HOME}` replaced by `home`.
fn sample(name: &str, home: &Path) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../testkit/plans")
        .join(name);
    let text = std::fs::read_to_string(&path).unwrap();
    // As JSON text, so a Windows path's backslashes stay valid JSON.
    let home = serde_json::to_string(&home.to_string_lossy()).unwrap();
    text.replace("{HOME}", &home[1..home.len() - 1])
}

fn lines(v: &[Value]) -> String {
    v.iter().map(|l| l.to_string() + "\n").collect()
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn mkdir(path: PathBuf) -> PathBuf {
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn home_with_plans(t: &TempDir) -> PathBuf {
    let home = mkdir(t.path().join("home"));
    mkdir(home.join(".claude/plans"));
    home
}

fn step(text: &str, status: PlanStep) -> Step {
    Step {
        text: text.into(),
        status,
    }
}

fn header(at: Millis) -> Header<'static> {
    Header {
        session: "s_ab12cd",
        agent: Agent::ClaudeCode,
        item: None,
        at,
    }
}

fn assistant_call(id: &str, name: &str, input: Value, at: &str) -> Value {
    json!({"type":"assistant","timestamp":at,"isSidechain":false,
           "message":{"role":"assistant","content":[{"type":"tool_use","id":id,"name":name,"input":input}]}})
}

fn tool_result(id: &str, content: &str, is_error: bool) -> Value {
    json!({"type":"user","isSidechain":false,
           "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":content,"is_error":is_error}]}})
}

fn plan_mode_line(path: &str) -> Value {
    json!({"type":"attachment","attachment":{"type":"plan_mode","planFilePath":path,"planExists":true}})
}

fn every_file_text(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(every_file_text(&p));
        } else {
            out.push((
                p.clone(),
                String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned(),
            ));
        }
    }
    out
}

#[test]
fn only_the_plan_leaves_the_tools_private_folder() {
    let t = TempDir::new("private");
    let home = home_with_plans(&t);
    let claude = home.join(".claude");
    let settings = file(
        &claude,
        "settings.json",
        r#"{"marker":"SETTINGS-MARKER-7f3a"}"#,
    );
    let memory = mkdir(claude.join("projects/p/memory")).join("MEMORY.md");
    std::fs::write(&memory, "MEMORY-MARKER-91c2: indent with tabs\n").unwrap();
    let plan_text = "# Rollout\n\n1. Ship the CSV-EXPORT-PLAN-5d1e writer.\n";
    let plan_path = claude.join("plans/x.md");
    std::fs::write(&plan_path, plan_text).unwrap();
    let p = |path: &Path| path.to_string_lossy().into_owned();
    let conversation = lines(&[
        json!({"type":"user","timestamp":"2026-12-13T15:00:00.000Z","message":{"role":"user","content":"Plan the CSV export."}}),
        assistant_call(
            "r1",
            "Read",
            json!({"file_path": p(&settings)}),
            "2026-12-13T15:00:01.000Z",
        ),
        tool_result("r1", r#"{"marker":"SETTINGS-MARKER-7f3a"}"#, false),
        assistant_call(
            "w1",
            "Write",
            json!({"file_path": p(&plan_path), "content": plan_text}),
            "2026-12-13T15:00:02.000Z",
        ),
        tool_result("w1", "File created successfully", false),
        assistant_call(
            "r2",
            "Read",
            json!({"file_path": p(&memory)}),
            "2026-12-13T15:00:03.000Z",
        ),
        tool_result("r2", "MEMORY-MARKER-91c2: indent with tabs", false),
        assistant_call(
            "e1",
            "ExitPlanMode",
            json!({"plan": plan_text, "planFilePath": p(&plan_path)}),
            "2099-01-01T00:00:00.000Z",
        ),
        tool_result(
            "e1",
            "User has approved your plan. You can now start coding.",
            false,
        ),
        json!({"type":"assistant","timestamp":"2026-12-13T15:00:05.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Starting now."}]}}),
    ]);
    let transcript = file(t.path(), "session.jsonl", &conversation);

    let plan = capture(Agent::ClaudeCode, &transcript, &home).unwrap();
    let r = Redactor::new();
    let rendered = render(&plan, &header(Millis(0)), &r);
    assert!(rendered.contains("CSV-EXPORT-PLAN-5d1e"));
    assert!(rendered.contains("## Plan (approved by the person)"));

    // A checkpoint of the session, with what it would send in both modes.
    let work = clone_with_work(t.path());
    let shelf = Shelf::new(t.path().join("checkpoints"));
    let saved = shelf
        .take(Take {
            session: "s1",
            agent: Agent::ClaudeCode,
            item: None,
            mode: CheckpointMode::Conversation,
            now: Millis(1_000),
            folder: &work,
            transcript_path: Some(&transcript),
            hook_prompts: Vec::new(),
            redactor: &r,
            plan: Some(&rendered),
        })
        .unwrap();
    let sent = crate::transcript::for_team(&saved.facts, &r).unwrap();
    shelf
        .prepare("s1", 1, CONVERSATION_FILE, || sent.clone().into_bytes())
        .unwrap();
    for mode in <CheckpointMode as rules::ClosedList>::ALL.iter().copied() {
        shelf
            .prepare("s1", 1, &team_facts_file(mode), || {
                serde_json::to_vec(&saved.facts.for_team(mode, &r)).unwrap()
            })
            .unwrap();
    }

    assert_eq!(saved.plan().as_deref(), Some(rendered.as_str()));
    // The conversation that travels has none of the four calls nor their results, and the plan
    // isn't in it: the plan travels only as plan.md.
    let conversation_json = std::fs::read_to_string(saved.dir.join(CONVERSATION_FILE)).unwrap();
    for gone in [
        "ExitPlanMode",
        "settings.json",
        "MEMORY.md",
        "x.md",
        "/.claude/",
        "CSV-EXPORT-PLAN-5d1e",
        "File created successfully",
        "User has approved",
    ] {
        assert!(!conversation_json.contains(gone), "{gone} travelled");
    }
    assert!(conversation_json.contains("Starting now."));
    // The markers are in no file of the checkpoint, and not in the project file's text.
    for (path, text) in every_file_text(&saved.dir) {
        for marker in ["SETTINGS-MARKER-7f3a", "MEMORY-MARKER-91c2"] {
            assert!(!text.contains(marker), "{marker} is in {}", path.display());
        }
    }
    for marker in ["SETTINGS-MARKER-7f3a", "MEMORY-MARKER-91c2"] {
        assert!(!rendered.contains(marker));
    }

    // A planFilePath that isn't a plan in <home>/.claude/plans is never read.
    let outside = mkdir(t.path().join("elsewhere"));
    let notes = file(&claude, "notes.md", "NOTES-MARKER-a0b1\n");
    let sub = mkdir(claude.join("plans/sub")).join("x.md");
    std::fs::write(&sub, "SUB-MARKER-c2d3\n").unwrap();
    let not_md = file(&claude.join("plans"), "x.txt", "TXT-MARKER-e4f5\n");
    let big = file(
        &claude.join("plans"),
        "big.md",
        &format!(
            "BIG-MARKER-0a0a\n{}",
            "x".repeat(PLAN_FILE_MAX_BYTES as usize)
        ),
    );
    let mut refused: Vec<(PathBuf, &str)> = vec![
        (settings.clone(), "SETTINGS-MARKER-7f3a"),
        (
            claude.join("plans/../settings.json"),
            "SETTINGS-MARKER-7f3a",
        ),
        (claude.join("plans/../notes.md"), "NOTES-MARKER-a0b1"),
        (notes.clone(), "NOTES-MARKER-a0b1"),
        (memory.clone(), "MEMORY-MARKER-91c2"),
        (sub.clone(), "SUB-MARKER-c2d3"),
        (not_md, "TXT-MARKER-e4f5"),
        (big, "BIG-MARKER-0a0a"),
        (
            PathBuf::from("relative/.claude/plans/x.md"),
            "CSV-EXPORT-PLAN-5d1e",
        ),
    ];
    let passwd = if platform::Os::current() == platform::Os::Windows {
        file(&outside, "passwd.md", "PASSWD-MARKER-1122\n")
    } else {
        PathBuf::from("/etc/passwd")
    };
    refused.push((passwd, "root:"));
    // Links: Windows refuses to make them without the right to, and then there is none to read.
    let target = file(&outside, "secret.md", "LINK-MARKER-3344\n");
    let link = claude.join("plans/link.md");
    if platform::make_link(&target, &link).is_ok() {
        refused.push((link, "LINK-MARKER-3344"));
        // A link to another plan in the same folder is a link too.
        let same = claude.join("plans/same.md");
        platform::make_link(&plan_path, &same).unwrap();
        refused.push((same, "CSV-EXPORT-PLAN-5d1e"));
    } else {
        assert_eq!(platform::Os::current(), platform::Os::Windows);
    }
    assert!(refused.len() >= 10);
    for (path, marker) in refused {
        assert_eq!(plan_file(&path, &home), None, "{} was read", path.display());
        // Named by a plan_mode line alone: nothing is read, so there is no plan.
        let only_attachment = file(
            t.path(),
            "attachment.jsonl",
            &lines(&[plan_mode_line(&path.to_string_lossy())]),
        );
        assert_eq!(
            capture(Agent::ClaudeCode, &only_attachment, &home),
            None,
            "{} was read",
            path.display()
        );
        // Named by ExitPlanMode: only the call's own text, never the file's.
        let with_call = file(
            t.path(),
            "call.jsonl",
            &lines(&[assistant_call(
                "e9",
                "ExitPlanMode",
                json!({"plan": "Only this.", "planFilePath": path.to_string_lossy()}),
                "2000-01-01T00:00:00.000Z",
            )]),
        );
        let got = capture(Agent::ClaudeCode, &with_call, &home).unwrap();
        let text = render(&got, &header(Millis(0)), &r);
        assert!(text.contains("Only this."));
        assert!(!text.contains(marker), "{} was read", path.display());
    }
    // The one allowed file is read.
    assert_eq!(plan_file(&plan_path, &home).unwrap().0, plan_text);
    assert_eq!(
        plan_file(&claude.join("plans/sub/../x.md"), &home)
            .unwrap()
            .0,
        plan_text
    );
}

#[test]
fn exit_plan_mode_gives_the_plan_text_and_whether_it_was_approved() {
    let t = TempDir::new("exit");
    let home = home_with_plans(&t);
    let transcript = file(
        t.path(),
        "s.jsonl",
        &sample("plan_claude_code_exit_plan_mode.jsonl", &home),
    );
    // The plan file the attachment names isn't there: the call's text is the plan.
    let plan = capture(Agent::ClaudeCode, &transcript, &home).unwrap();
    let text = plan.text.unwrap();
    assert!(
        text.markdown
            .starts_with("# Add CSV export\n\n1. Read the exporter")
    );
    assert_eq!(text.approved, Some(true));
    assert_eq!(text.at, parse_time("2026-12-13T15:02:00.000Z"));
    assert!(plan.steps.is_empty());
    assert_eq!(plan.changed_at, text.at);

    // Refused by the person.
    let refused = lines(&[
        assistant_call(
            "e1",
            "ExitPlanMode",
            json!({"plan": "Do X."}),
            "2026-12-13T15:00:00Z",
        ),
        tool_result(
            "e1",
            "The user doesn't want to proceed with this tool use.",
            true,
        ),
    ]);
    let p = capture(
        Agent::ClaudeCode,
        &file(t.path(), "r.jsonl", &refused),
        &home,
    )
    .unwrap();
    assert_eq!(p.text.unwrap().approved, Some(false));
    // No answer yet.
    let waiting = lines(&[assistant_call(
        "e1",
        "ExitPlanMode",
        json!({"plan": "Do X."}),
        "2026-12-13T15:00:00Z",
    )]);
    let p = capture(
        Agent::ClaudeCode,
        &file(t.path(), "w.jsonl", &waiting),
        &home,
    )
    .unwrap();
    assert_eq!(p.text.as_ref().unwrap().approved, None);
    assert!(
        render(&p, &header(Millis(0)), &Redactor::new())
            .contains("## Plan (not yet shown to the person)")
    );
    // A newer approved call replaces an older refused one.
    let again = lines(&[
        assistant_call(
            "e1",
            "ExitPlanMode",
            json!({"plan": "Do X."}),
            "2026-12-13T15:00:00Z",
        ),
        tool_result("e1", "No.", true),
        assistant_call(
            "e2",
            "ExitPlanMode",
            json!({"plan": "Do Y."}),
            "2026-12-13T15:01:00Z",
        ),
        tool_result("e2", "User has approved your plan.", false),
    ]);
    let p = capture(Agent::ClaudeCode, &file(t.path(), "a.jsonl", &again), &home).unwrap();
    let text = p.text.unwrap();
    assert_eq!(
        (text.markdown.as_str(), text.approved),
        ("Do Y.", Some(true))
    );
}

#[test]
fn the_newer_of_the_plan_file_and_the_call_is_the_plan() {
    let t = TempDir::new("newer");
    let home = home_with_plans(&t);
    let path = home.join(".claude/plans/csv-export.md");
    std::fs::write(&path, "# Revised after the call\n").unwrap();
    let call = |at: &str| {
        lines(&[
            assistant_call(
                "e1",
                "ExitPlanMode",
                json!({"plan": "# First version\n", "planFilePath": path.to_string_lossy()}),
                at,
            ),
            tool_result("e1", "User has approved your plan.", false),
        ])
    };
    // The file was changed after the call: it is the plan, not yet shown.
    let old_call = file(t.path(), "old.jsonl", &call("2000-01-01T00:00:00Z"));
    let text = capture(Agent::ClaudeCode, &old_call, &home)
        .unwrap()
        .text
        .unwrap();
    assert_eq!(
        (text.markdown.as_str(), text.approved),
        ("# Revised after the call\n", None)
    );
    // The call came after the file: the call's text, approved.
    let new_call = file(t.path(), "new.jsonl", &call("2999-01-01T00:00:00Z"));
    let text = capture(Agent::ClaudeCode, &new_call, &home)
        .unwrap()
        .text
        .unwrap();
    assert_eq!(
        (text.markdown.as_str(), text.approved),
        ("# First version\n", Some(true))
    );
    // Only a plan_mode line while still planning: the file is the plan.
    let planning = file(
        t.path(),
        "planning.jsonl",
        &lines(&[plan_mode_line(&path.to_string_lossy())]),
    );
    let text = capture(Agent::ClaudeCode, &planning, &home)
        .unwrap()
        .text
        .unwrap();
    assert_eq!(text.markdown, "# Revised after the call\n");
}

#[test]
fn task_create_and_update_give_the_steps_in_order() {
    let t = TempDir::new("tasks");
    let home = home_with_plans(&t);
    let transcript = file(
        t.path(),
        "s.jsonl",
        &sample("plan_claude_code_tasks.jsonl", &home),
    );
    let plan = capture(Agent::ClaudeCode, &transcript, &home).unwrap();
    assert_eq!(plan.text, None);
    assert_eq!(
        plan.steps,
        [
            step("Read the exporter", PlanStep::Done),
            step("Write the CSV writer, with quoting", PlanStep::InProgress),
            step("Add tests", PlanStep::Pending),
            step("Rewrite the parser", PlanStep::Dropped),
        ]
    );
    // The last TaskUpdate.
    assert_eq!(plan.changed_at, parse_time("2026-12-13T15:04:02.000Z"));
    let text = render(&plan, &header(Millis(0)), &Redactor::new());
    assert!(text.ends_with(
        "## Steps\n\n- [x] Read the exporter\n- [ ] (doing) Write the CSV writer, with quoting\n- [ ] Add tests\n- [-] (dropped) Rewrite the parser\n"
    ));
}

/// The sample is written by hand (no current conversation has `TodoWrite`); its first line says so.
#[test]
fn an_old_todo_write_gives_the_steps() {
    let t = TempDir::new("todo");
    let home = home_with_plans(&t);
    let transcript = file(
        t.path(),
        "s.jsonl",
        &sample("plan_claude_code_todo_write.jsonl", &home),
    );
    let plan = capture(Agent::ClaudeCode, &transcript, &home).unwrap();
    assert_eq!(
        plan.steps,
        [
            step("Find the flaky test", PlanStep::Done),
            step("Fix it", PlanStep::InProgress),
            step("Run it 20 times", PlanStep::Pending),
        ]
    );
}

/// The sample is written by hand (no Codex session here used `update_plan`); its first line says
/// so.
#[test]
fn a_codex_update_plan_gives_the_steps() {
    let t = TempDir::new("codex");
    let home = home_with_plans(&t);
    let transcript = file(
        t.path(),
        "s.jsonl",
        &sample("plan_codex_update_plan.jsonl", &home),
    );
    let plan = capture(Agent::Codex, &transcript, &home).unwrap();
    assert_eq!(
        plan.steps,
        [
            step("Read the exporter", PlanStep::Done),
            step("Write the CSV writer", PlanStep::InProgress),
            step("Add tests", PlanStep::Pending),
        ]
    );
    assert_eq!(plan.changed_at, parse_time("2026-12-13T15:06:00.000Z"));
}

#[test]
fn a_session_with_no_plan_writes_no_plan_file() {
    let t = TempDir::new("none");
    let home = home_with_plans(&t);
    let plain = lines(&[
        json!({"type":"user","message":{"role":"user","content":"Hello."}}),
        assistant_call(
            "b1",
            "Bash",
            json!({"command": "ls"}),
            "2026-12-13T15:00:00Z",
        ),
        tool_result("b1", "Cargo.toml", false),
    ]);
    let path = file(t.path(), "s.jsonl", &plain);
    assert_eq!(capture(Agent::ClaudeCode, &path, &home), None);
    assert_eq!(capture(Agent::Codex, &path, &home), None);
    // An empty plan is no plan.
    let empty = lines(&[assistant_call(
        "e1",
        "ExitPlanMode",
        json!({"plan": "  \n"}),
        "2026-12-13T15:00:00Z",
    )]);
    assert_eq!(
        capture(Agent::ClaudeCode, &file(t.path(), "e.jsonl", &empty), &home),
        None
    );
    // Tools whose plans aren't read yet, and a file that isn't there.
    let tasks = file(
        t.path(),
        "t.jsonl",
        &sample("plan_claude_code_tasks.jsonl", &home),
    );
    assert_eq!(capture(Agent::Cursor, &tasks, &home), None);
    assert_eq!(capture(Agent::Antigravity, &tasks, &home), None);
    assert_eq!(
        capture(Agent::ClaudeCode, &t.path().join("gone.jsonl"), &home),
        None
    );
}

#[test]
fn a_secret_in_a_plan_is_replaced() {
    let key = format!("{}{}", "AKIA", "QWERTYUIOPASDFGH");
    let mut r = Redactor::new();
    r.set_home("/Users/someone");
    let plan = SessionPlan {
        text: Some(PlanText {
            markdown: format!("Use the key {key} from /Users/someone/keys.\n"),
            approved: Some(true),
            at: None,
        }),
        steps: vec![step(&format!("Rotate {key}"), PlanStep::Pending)],
        changed_at: None,
    };
    let text = render(&plan, &header(Millis(0)), &r);
    assert!(!text.contains(&key));
    assert!(!text.contains("/Users/someone"));
    assert!(text.contains("[hidden: AWS key id]"));
    assert!(text.contains("~/keys"));
}

#[test]
fn plan_md_has_its_header_parts_and_is_cut_at_a_line_end() {
    let item = ItemRef {
        id: "i1".into(),
        number: Some(42),
        title: Some("Add CSV export".into()),
    };
    let plan = SessionPlan {
        text: Some(PlanText {
            markdown: "Do it.".into(),
            approved: Some(false),
            at: None,
        }),
        steps: Vec::new(),
        changed_at: None,
    };
    let at = parse_time("2026-12-13T15:02:59.999Z").unwrap();
    let text = render(
        &plan,
        &Header {
            item: Some(&item),
            ..header(at)
        },
        &Redactor::new(),
    );
    assert_eq!(
        text,
        "# Plan\n\nSession s_ab12cd, Claude Code. Item #42 \"Add CSV export\". Last changed 2026-12-13 15:02 UTC.\n\n## Plan (not approved)\n\nDo it.\n\n"
    );
    let long = SessionPlan {
        text: Some(PlanText {
            markdown: "a line of the plan\n".repeat(20_000),
            approved: None,
            at: None,
        }),
        steps: Vec::new(),
        changed_at: None,
    };
    let text = render(&long, &header(Millis(0)), &Redactor::new());
    assert!(text.len() <= PLAN_MAX_BYTES);
    assert!(text.ends_with("a line of the plan\n\n(Cut here: the plan is longer than 256 KiB.)\n"));
}

#[test]
fn times_read_and_written_in_utc() {
    assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(Millis(0)));
    assert_eq!(
        parse_time("2026-12-13T16:02:00.5+01:00"),
        parse_time("2026-12-13T15:02:00.500Z")
    );
    assert_eq!(parse_time("yesterday"), None);
    assert_eq!(utc_minute(Millis(0)), "1970-01-01 00:00");
    let at = parse_time("2024-02-29T23:59:00Z").unwrap();
    assert_eq!(utc_minute(at), "2024-02-29 23:59");
}

#[test]
fn the_same_plan_gives_the_same_plan_md_at_every_checkpoint() {
    let t = TempDir::new("same");
    let home = home_with_plans(&t);
    let r = Redactor::new();
    for name in [
        "plan_claude_code_exit_plan_mode.jsonl",
        "plan_claude_code_tasks.jsonl",
        "plan_codex_update_plan.jsonl",
    ] {
        let path = file(t.path(), name, &sample(name, &home));
        let agent = if name.contains("codex") {
            Agent::Codex
        } else {
            Agent::ClaudeCode
        };
        let first = plan_md(agent, &path, &home, "sess-1", None, Millis(1_000), &r).unwrap();
        let day_later = plan_md(agent, &path, &home, "sess-1", None, Millis::DAY, &r).unwrap();
        assert_eq!(first, day_later, "{name}");
        assert!(first.contains("Session s_"), "{first}");
    }
}

/// A recorded OpenCode 1.19.6 export, as a conversation file in `dir`, after `change`.
fn opencode_export(dir: &Path, name: &str, change: impl FnOnce(&mut Value)) -> PathBuf {
    let path = testkit::hooks::folder().join("opencode/1.19.6").join(name);
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    change(&mut v);
    file(dir, "tool-conversation.json", &v.to_string())
}

/// OpenCode's plan agent answers with its plan; the person then switches to the build agent,
/// which approves it. Its task list is the newest `todowrite`.
#[test]
fn an_opencode_plan_agent_gives_the_plan_and_its_todo_list_the_steps() {
    let t = TempDir::new("opencode-plan");
    let home = home_with_plans(&t);
    let transcript = opencode_export(t.path(), "export-plan.json", |_| {});
    let plan = capture(Agent::OpenCode, &transcript, &home).unwrap();
    assert_eq!(
        plan.steps,
        [
            step("Write notes.txt", PlanStep::Done),
            step("Check it", PlanStep::InProgress),
            step("Check it again", PlanStep::Pending),
            step("Ask Ana", PlanStep::Dropped),
        ]
    );
    let text = plan.text.unwrap();
    assert_eq!(
        text.markdown,
        "# Notes\n\n1. Write notes.txt.\n2. Check it."
    );
    assert_eq!(text.approved, Some(true));
    assert!(text.at.is_some());
    assert_eq!(plan.changed_at, text.at);
}

/// Before the person leaves plan mode the plan isn't approved yet; a reverted plan is gone;
/// a conversation without the plan agent or a task list has no plan.
#[test]
fn an_opencode_plan_is_approved_only_by_leaving_plan_mode() {
    let t = TempDir::new("opencode-plan-open");
    let home = home_with_plans(&t);
    let messages = |v: &mut Value| v["messages"].as_array_mut().unwrap().clone();
    let still_planning = opencode_export(t.path(), "export-plan.json", |v| {
        let keep: Vec<Value> = messages(v)
            .into_iter()
            .take_while(|m| m["info"]["agent"] != "build")
            .collect();
        v["messages"] = Value::Array(keep);
    });
    let plan = capture(Agent::OpenCode, &still_planning, &home).unwrap();
    assert_eq!(plan.text.unwrap().approved, None);

    let reverted = opencode_export(t.path(), "export-plan.json", |v| {
        let first = messages(v)[0]["info"]["id"].clone();
        v["info"]["revert"] = json!({ "messageID": first });
    });
    assert!(capture(Agent::OpenCode, &reverted, &home).is_none());

    let basic = opencode_export(t.path(), "export-basic.json", |_| {});
    assert!(capture(Agent::OpenCode, &basic, &home).is_none());
}
