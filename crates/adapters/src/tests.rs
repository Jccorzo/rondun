use super::*;
use rules::ClosedList;
use rules::claim::EditVerdict;
use serde_json::{Value, json};
use testkit::hooks::{Sample, sample, samples};

fn parse_sample(s: &Sample) -> Parsed {
    let flag = Agent::parse(&s.agent_flag).expect("a known agent flag");
    parse(flag, &s.event_arg, &s.input, Env(&s.env))
}

/// Every saved event gives what its file expects.
#[test]
fn every_sample_parses_as_it_expects() {
    let all = samples();
    for s in &all {
        let parsed = parse_sample(s);
        let want = &s.expect;
        if want["ignored"] == json!(true) {
            assert!(
                matches!(parsed, Parsed::Ignored(_)),
                "{}: {parsed:?}",
                s.name
            );
            continue;
        }
        let Parsed::Event(ev) = parsed else {
            panic!("{}: {parsed:?}", s.name)
        };
        let name = &s.name;
        assert_eq!(ev.agent.as_str(), want["agent"], "{name}");
        assert_eq!(ev.event.as_str(), want["event"], "{name}");
        assert_eq!(ev.session, want["session"].as_str().unwrap(), "{name}");
        let root = ToolPath::new(want["root"].as_str().unwrap());
        assert_eq!(ev.workspace.as_ref(), Some(&root), "{name}: workspace");
        if let Some(paths) = want.get("paths") {
            assert_eq!(json!(ev.repo_paths(&root)), *paths, "{name}: paths");
        } else {
            assert!(ev.paths.is_empty(), "{name}: {:?}", ev.paths);
        }
        let opt = |key: &str, got: Option<&str>| {
            assert_eq!(
                got.map(Value::from).unwrap_or(Value::Null),
                want.get(key).cloned().unwrap_or(Value::Null),
                "{name}: {key}"
            );
        };
        opt(
            "tool_call",
            ev.tool_call
                .as_deref()
                .filter(|_| want.get("tool_call").is_some()),
        );
        opt("title", ev.title.as_deref());
        opt(
            "turn",
            ev.turn.as_deref().filter(|_| want.get("turn").is_some()),
        );
        opt("pause", ev.pause.map(|p| p.as_str()));
        opt("limit_phrase", ev.limit_phrase.as_deref());
        if let Some(a) = want.get("attended") {
            assert_eq!(
                ev.attended.map(Value::from).unwrap_or(Value::Null),
                *a,
                "{name}: attended"
            );
        }
        assert_eq!(
            ev.ran_shell,
            want.get("shell") == Some(&json!(true)),
            "{name}: shell"
        );
        let sent = want.get("sent_to_everyone").cloned();
        assert_eq!(
            json!(ev.sent_to_everyone),
            sent.unwrap_or(json!([])),
            "{name}: sent_to_everyone"
        );
        use rules::session::Thread;
        let thread = match ev.thread {
            Thread::Main => "main",
            Thread::Subagent => "subagent",
            Thread::SubagentSession => "subagent_session",
            Thread::Unknown => "unknown",
        };
        assert_eq!(
            thread,
            want.get("thread")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
            "{name}: thread"
        );
    }
}

/// `name`'s event with `change` made to its input.
fn changed(name: &str, change: impl FnOnce(&mut Value)) -> Box<Event> {
    let mut s = sample(name);
    let mut input = s.json();
    change(&mut input);
    s.input = serde_json::to_vec(&input).unwrap();
    match parse_sample(&s) {
        Parsed::Event(ev) => ev,
        other => panic!("{name}: {other:?}"),
    }
}

/// Only the connector's own answer, with the text the call sent, makes a notice the session's own.
/// Anything else would hide a message of others from the agent.
#[test]
fn only_a_notice_the_connector_took_from_this_session_is_its_own() {
    const BATCH: &str = "claude-code/post-tool-batch-sync-message";
    let sent = |change: &dyn Fn(&mut Value)| {
        changed(BATCH, |v| change(&mut v["tool_calls"][0])).sent_to_everyone
    };
    let answer = |call: &mut Value, change: &dyn Fn(&mut Value)| {
        let text = call["tool_response"].as_str().unwrap();
        let mut view: Value = serde_json::from_str(text).unwrap();
        change(&mut view);
        call["tool_response"] = json!(view.to_string());
    };
    assert_eq!(sent(&|_| {}).len(), 1);
    // The answer as MCP's parts, alone or in its result.
    let part = |call: &Value| json!([{"type": "text", "text": call["tool_response"]}]);
    assert_eq!(sent(&|call| call["tool_response"] = part(call)).len(), 1);
    assert_eq!(
        sent(&|call| call["tool_response"] = json!({"content": part(call)})).len(),
        1
    );
    let none: [&dyn Fn(&mut Value); 9] = [
        // Another tool, whose answer shows a message of others.
        &|call| call["tool_name"] = json!("mcp__rondun__sync_answer"),
        &|call| call["tool_name"] = json!("sync_message"),
        &|call| call["tool_input"]["body"] = json!("Something else."),
        &|call| call["tool_response"] = json!("The message was refused."),
        &|call| call["tool_response"] = Value::Null,
        &|call| answer(call, &|m| m["kind"] = json!("question")),
        &|call| {
            answer(call, &|m| {
                m["to_session"] = json!("5f0c0000-0000-4000-8000-000000000001")
            })
        },
        &|call| {
            answer(call, &|m| {
                m["to_item"] = json!("5f0c0000-0000-4000-8000-000000000002")
            })
        },
        &|call| {
            answer(call, &|m| {
                m["from_session"] = json!("5f0c0000-0000-4000-8000-000000000003")
            })
        },
    ];
    for (i, change) in none.iter().enumerate() {
        assert!(sent(change).is_empty(), "{i}");
    }
}

/// After a tool, messages are given only where the input itself proves the main thread. A
/// missing field is no proof at an event that versions without the field send too.
#[test]
fn only_an_input_that_proves_the_main_thread_gives_messages_after_a_tool() {
    use rules::session::Thread::{Main, Subagent, SubagentSession, Unknown};
    let set = |key: &'static str, value: Value| move |v: &mut Value| v[key] = value;
    let without = |key: &'static str| {
        move |v: &mut Value| {
            v.as_object_mut().unwrap().remove(key);
        }
    };
    let batch = "claude-code/post-tool-batch-write";
    let later = "antigravity/pre-invocation-later";
    for (what, ev, thread) in [
        ("a batch", changed(batch, |_| {}), Main),
        (
            "with --agent",
            changed("claude-code/post-tool-batch-named-agent", |_| {}),
            Main,
        ),
        (
            "a subagent's batch",
            changed("claude-code/post-tool-batch-subagent", |_| {}),
            Subagent,
        ),
        (
            "an empty agent_id",
            changed(batch, set("agent_id", json!(""))),
            Unknown,
        ),
        (
            "an agent_id of another type",
            changed(batch, set("agent_id", Value::Null)),
            Unknown,
        ),
        (
            "a batch only the hook line names",
            changed(batch, without("hook_event_name")),
            Unknown,
        ),
        // Versions before `agent_id` send this event too.
        (
            "one tool",
            changed("claude-code/post-tool-use-edit", |_| {}),
            Unknown,
        ),
        // Grok Build runs the hooks of Claude Code's settings, and Codex has another format.
        (
            "Grok Build's input",
            changed(batch, set("hookEventName", json!("post_tool_batch"))),
            Unknown,
        ),
        (
            "a turn_id",
            changed(batch, set("turn_id", json!("t-1"))),
            Unknown,
        ),
        (
            "Codex",
            changed("codex/post-tool-use-bash", |_| {}),
            Unknown,
        ),
        (
            "Grok Build's app",
            changed("cursor/post-tool-use-write", |_| {}),
            Unknown,
        ),
        (
            "Grok Build's terminal",
            changed("grok/post-tool-use-search-replace", |_| {}),
            Unknown,
        ),
        ("Antigravity", changed(later, |_| {}), Main),
        (
            "Antigravity's subagent",
            changed("antigravity/pre-invocation-later-subagent", |_| {}),
            SubagentSession,
        ),
        (
            "an Antigravity before the field",
            changed(later, without("rootConversationId")),
            Unknown,
        ),
    ] {
        assert_eq!(ev.event, HookEvent::AfterTools, "{what}");
        assert_eq!(ev.thread, thread, "{what}");
        assert_eq!(ev.gives_messages(), thread == Main, "{what}");
    }
    // The main thread, at an event whose answer doesn't reach the agent.
    let ev = changed("antigravity/post-tool-use-edit-file", |_| {});
    assert_eq!((ev.thread, ev.gives_messages()), (Main, false));
}

/// At a start and a prompt, messages are kept only from an input that proves a subagent under the
/// session's own id: `agent_id` in Claude Code and Codex. A subagent with a session of its own
/// gets that session's messages. What a file says about a Codex thread has a test of its own.
#[test]
fn a_start_or_a_prompt_inside_a_subagent_of_the_session_gives_no_messages() {
    use rules::session::Thread::{Main, Subagent, SubagentSession, Unknown};
    let named = |v: &mut Value| v["agent_id"] = json!("a0b1c2d3e4f5a6b7c");
    let below = |v: &mut Value| v["rootConversationId"] = json!("another");
    let start = "claude-code/session-start";
    let prompt = "claude-code/user-prompt-submit";
    let compact = "claude-code/session-start-subagent-compact";
    let agy = "antigravity/session-start";
    let first = "antigravity/pre-invocation-first";
    let codex = "codex/user-prompt-submit";
    let spawned = "codex/user-prompt-submit-subagent";
    let unnamed = |v: &mut Value| v["agent_id"] = json!("");
    for (what, ev, thread) in [
        ("a start", changed(start, |_| {}), Unknown),
        ("a prompt", changed(prompt, |_| {}), Unknown),
        ("a compacting subagent", changed(compact, |_| {}), Subagent),
        ("a subagent's start", changed(start, named), Subagent),
        ("a subagent's prompt", changed(prompt, named), Subagent),
        ("Antigravity", changed(agy, |_| {}), Main),
        ("its subagent's start", changed(agy, below), SubagentSession),
        (
            "its subagent's prompt",
            changed(first, below),
            SubagentSession,
        ),
        // Codex runs both under the id of the root thread's session.
        ("Codex", changed(codex, |_| {}), Unknown),
        ("Codex, no name", changed(codex, unnamed), Unknown),
        ("an agent Codex started", changed(codex, named), Subagent),
        ("the same as a sample", changed(spawned, |_| {}), Subagent),
    ] {
        assert_eq!(ev.thread, thread, "{what}");
        assert_eq!(ev.gives_messages(), thread != Subagent, "{what}");
    }
}

/// Codex runs the prompt of a review in a thread of its own, under the session's id and without
/// `agent_id`. Only a file that is clearly another thread's keeps the messages from it: a prompt
/// without a file, or with one whose name says nothing, still gives them.
#[test]
fn a_prompt_in_codex_with_the_file_of_another_thread_gives_no_messages() {
    use rules::session::Thread::{Subagent, Unknown};
    const OWN: &str = "01a271fd-0bf1-7db3-bb52-bfcb97d05601";
    const OTHER: &str = "01a271fd-0bf1-7db3-bb52-bfcb97d05602";
    let own = "codex/user-prompt-submit";
    let named = |name: String| {
        let ev = changed(own, |v| v["transcript_path"] = json!(name));
        assert_eq!(ev.session, OWN);
        ev
    };
    let at = "rollout-2026-12-13T19-38-58";
    for (what, ev, thread) in [
        ("the session's own file", changed(own, |_| {}), Unknown),
        (
            "a review",
            changed("codex/user-prompt-submit-review", |_| {}),
            Subagent,
        ),
        (
            "no file",
            changed("codex/user-prompt-submit-ephemeral", |_| {}),
            Unknown,
        ),
        // Windows, and a file that Codex packed.
        (
            "own, Windows",
            named(format!(r"C:\codex\{at}-{OWN}.jsonl")),
            Unknown,
        ),
        (
            "other, Windows",
            named(format!(r"C:\codex\{at}-{OTHER}.jsonl")),
            Subagent,
        ),
        (
            "other, packed",
            named(format!("/codex/{at}-{OTHER}.jsonl.zst")),
            Subagent,
        ),
        // After a revert the name has the thread, then the new file.
        (
            "own, after a revert",
            named(format!("/codex/{at}-{OWN}_{OTHER}.jsonl")),
            Unknown,
        ),
        (
            "other, after a revert",
            named(format!("/codex/{at}-{OTHER}_{OWN}.jsonl")),
            Subagent,
        ),
        // Names that no thread's id can be read from.
        ("no id", named(format!("/codex/{at}.jsonl")), Unknown),
        (
            "a word",
            named(format!("/codex/{at}-monday.jsonl")),
            Unknown,
        ),
        (
            "a cut id",
            named(format!("/codex/{at}-{}.jsonl", &OTHER[1..])),
            Unknown,
        ),
        (
            "not hexadecimal",
            named(format!("/codex/{at}-{}.jsonl", OTHER.replace('b', "x"))),
            Unknown,
        ),
        (
            "another name around the id",
            named(format!("/codex/thread-{OTHER}.json")),
            Unknown,
        ),
        (
            "not ASCII",
            named("/codex/rollout-é–ü.jsonl".into()),
            Unknown,
        ),
        ("a folder", named("/codex/".into()), Unknown),
        ("empty", named(String::new()), Unknown),
    ] {
        assert_eq!(ev.thread, thread, "{what}");
        assert_eq!(ev.gives_messages(), thread != Subagent, "{what}");
    }
}

/// Every tool has recorded or documented samples of each event it sends.
#[test]
fn each_tool_has_samples_of_every_common_event_it_sends() {
    use rules::session::HookEvent as E;
    let all = samples();
    for (dir, events) in [
        (
            "claude-code",
            &[
                E::Start,
                E::Prompt,
                E::BeforeEdit,
                E::AfterTools,
                E::TurnDone,
                E::TurnFailed,
                E::End,
            ][..],
        ),
        (
            "antigravity",
            &[
                E::Start,
                E::Prompt,
                E::BeforeEdit,
                E::AfterTools,
                E::TurnDone,
                E::TurnFailed,
            ][..],
        ),
        (
            "codex",
            &[
                E::Start,
                E::Prompt,
                E::BeforeEdit,
                E::AfterTools,
                E::TurnDone,
                E::TurnFailed,
                E::End,
            ][..],
        ),
        (
            "cursor",
            &[
                E::Start,
                E::Prompt,
                E::BeforeEdit,
                E::AfterTools,
                E::TurnDone,
                E::TurnFailed,
                E::End,
            ][..],
        ),
        (
            "grok",
            &[
                E::Start,
                E::Prompt,
                E::BeforeEdit,
                E::AfterTools,
                E::TurnDone,
                E::TurnFailed,
                E::End,
            ][..],
        ),
    ] {
        for e in events {
            assert!(
                all.iter()
                    .any(|s| s.name.starts_with(&format!("{dir}/"))
                        && s.expect["event"] == e.as_str()),
                "{dir} has no sample of {e}"
            );
        }
    }
    // Antigravity has no session end event (plan 01, section 5).
    assert!(
        !all.iter()
            .any(|s| s.name.starts_with("antigravity/") && s.expect["event"] == "end")
    );
}

/// Grok Build's terminal runs our hook from its own file, Claude Code's and Cursor's for one
/// edit: all three are one event, so the store can drop the repeats.
#[test]
fn grok_runs_one_edit_three_ways_and_they_are_one_event() {
    let keys: Vec<Option<String>> = [
        "grok/pre-tool-use-search-replace",
        "grok/pre-tool-use-via-claude-settings",
        "grok/pre-tool-use-via-cursor-hooks",
    ]
    .iter()
    .map(|n| match parse_sample(&sample(n)) {
        Parsed::Event(ev) => {
            assert_eq!(ev.agent, Agent::Cursor, "{n}");
            ev.repeat_key()
        }
        other => panic!("{n}: {other:?}"),
    })
    .collect();
    assert!(keys[0].is_some());
    assert!(keys.iter().all(|k| *k == keys[0]), "{keys:?}");
    // A later event of the same call is another event.
    let Parsed::Event(post) = parse_sample(&sample("grok/post-tool-use-search-replace")) else {
        panic!()
    };
    assert_ne!(post.repeat_key(), keys[0]);
}

/// A turn can end more than once (a stop hook sends the agent back to work) and can edit many
/// files: only the prompt is told apart by the turn's id. With the turn's id as every event's
/// key, the second stop of a turn was dropped as a repeat and the session stayed "working".
#[test]
fn only_a_prompt_is_one_event_per_turn() {
    for n in [
        "claude-code/stop",
        "claude-code/session-end",
        "codex/stop",
        "codex/post-model-request-rate-limited",
        "cursor/after-file-edit",
        "cursor/stop-completed",
        "cursor/stop-error",
        "cursor/session-end",
    ] {
        let Parsed::Event(ev) = parse_sample(&sample(n)) else {
            panic!("{n}")
        };
        assert!(ev.turn.is_some(), "{n} names its turn");
        assert_eq!(ev.repeat_key(), None, "{n}");
    }
    for n in [
        "claude-code/user-prompt-submit",
        "codex/user-prompt-submit",
        "cursor/before-submit-prompt",
    ] {
        let Parsed::Event(ev) = parse_sample(&sample(n)) else {
            panic!("{n}")
        };
        assert!(ev.repeat_key().is_some(), "{n}");
    }
}

/// `CLAUDECODE` leaks from a Claude Code session into every program it starts: an agy started
/// from one is still agy.
#[test]
fn a_leaked_variable_doesnt_change_the_agent() {
    let s = sample("antigravity/pre-tool-use-edit-file");
    assert_eq!(s.var("CLAUDECODE").as_deref(), Some("1"));
    let Parsed::Event(ev) = parse_sample(&s) else {
        panic!()
    };
    assert_eq!(ev.agent, Agent::Antigravity);
    assert_eq!(ev.dialect, Dialect::Antigravity);
}

#[test]
fn inputs_that_dont_read_are_ignored() {
    let env = Env(&[]);
    for bad in [
        &b""[..],
        b"[]",
        b"not json",
        b"{}",
        br#"{"hook_event_name":"Stop"}"#,
    ] {
        assert!(
            matches!(
                parse(Agent::ClaudeCode, "Stop", bad, env),
                Parsed::Ignored(_)
            ),
            "{bad:?}"
        );
    }
    let unknown = br#"{"session_id":"s","hook_event_name":"Notification","cwd":"/r"}"#;
    assert!(matches!(
        parse(Agent::ClaudeCode, "Notification", unknown, env),
        Parsed::Ignored(_)
    ));
}

#[test]
fn a_prompt_keeps_its_text_and_a_title_with_secrets_hidden() {
    let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
    let password = "correct-horse-battery";
    let input = json!({
        "session_id": "s", "cwd": "/r", "hook_event_name": "UserPromptSubmit",
        "prompt": format!("Deploy with {token} and {password}\nsecond line"),
    });
    let env = [("DB_PASSWORD".to_string(), password.to_string())];
    let Parsed::Event(ev) = parse(
        Agent::ClaudeCode,
        "UserPromptSubmit",
        input.to_string().as_bytes(),
        Env(&env),
    ) else {
        panic!()
    };
    assert_eq!(
        ev.title.as_deref(),
        Some("Deploy with [redacted] and [redacted]")
    );
    // The handover carries the prompt word for word; screens show only the title.
    assert_eq!(
        ev.prompt,
        Some(format!("Deploy with {token} and {password}\nsecond line"))
    );
}

#[test]
fn codex_patches_name_every_file_they_touch() {
    let patch = "*** Begin Patch\r\n*** Add File: a.rs\r\n+x\r\n*** Update File: b.rs\r\n*** Move to: c.rs\r\n*** Delete File: a.rs\r\n*** End Patch";
    assert_eq!(parse::patch_paths(patch), ["a.rs", "b.rs", "c.rs"]);
    assert!(parse::patch_paths("no patch here").is_empty());
}

#[test]
fn limits_and_billing_are_told_apart_from_other_errors() {
    use rules::session::PauseReason as P;
    assert_eq!(parse::classify("429 Too Many Requests"), P::RateLimit);
    assert_eq!(parse::classify("HTTP 429"), P::RateLimit);
    assert_eq!(parse::classify("status=429, retry later"), P::RateLimit);
    assert_eq!(parse::classify("unexpected status (429)"), P::RateLimit);
    // The digits inside a longer number or an id are not the status.
    assert_eq!(parse::classify("timed out after 4290 ms"), P::Error);
    assert_eq!(
        parse::classify("stream closed (request req_0a429f1c)"),
        P::Error
    );
    assert_eq!(parse::classify("read 14291 bytes, then EOF"), P::Error);
    assert_eq!(parse::classify("RESOURCE_EXHAUSTED: quota"), P::RateLimit);
    assert_eq!(parse::classify("Credit balance is too low"), P::Billing);
    assert_eq!(parse::classify("insufficient_quota"), P::Billing);
    assert_eq!(parse::classify("stream closed"), P::Error);
    assert_eq!(parse::classify(""), P::Error);
}

fn out(agent: Agent, dialect: Dialect, event: &str, reply: &Reply) -> Value {
    let o = answer(agent, dialect, event, reply);
    assert_eq!(o.exit, 0);
    if o.stdout.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&o.stdout).expect("answers are JSON")
    }
}

fn verdict(v: EditVerdict, reason: &str) -> Reply {
    Reply {
        verdict: v,
        reason: Some(reason.into()),
        context: None,
    }
}

#[test]
fn a_refused_edit_is_denied_with_its_reason_in_each_format() {
    let r = verdict(EditVerdict::Refuse, "Bob's agent holds src/a.rs");
    let claude = out(Agent::ClaudeCode, Dialect::Claude, "PreToolUse", &r);
    assert_eq!(claude["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(
        claude["hookSpecificOutput"]["permissionDecisionReason"],
        "Bob's agent holds src/a.rs"
    );
    assert_eq!(out(Agent::Codex, Dialect::Codex, "PreToolUse", &r), claude);
    assert_eq!(
        out(Agent::Cursor, Dialect::Claude, "PreToolUse", &r),
        claude
    );
    let agy = out(Agent::Antigravity, Dialect::Antigravity, "PreToolUse", &r);
    assert_eq!(
        agy,
        json!({"decision": "deny", "reason": "Bob's agent holds src/a.rs"})
    );
    let app = out(Agent::Cursor, Dialect::Cursor, "preToolUse", &r);
    assert_eq!(app["permission"], "deny");
    assert_eq!(app["agent_message"], "Bob's agent holds src/a.rs");
}

#[test]
fn a_warning_lets_the_edit_go_ahead() {
    let r = verdict(EditVerdict::Warn, "Another session edits src/a.rs");
    let claude = out(Agent::ClaudeCode, Dialect::Claude, "PreToolUse", &r);
    assert!(
        claude["hookSpecificOutput"]
            .get("permissionDecision")
            .is_none()
    );
    assert_eq!(
        claude["hookSpecificOutput"]["additionalContext"],
        "Another session edits src/a.rs"
    );
    assert_eq!(
        out(Agent::Antigravity, Dialect::Antigravity, "PreToolUse", &r)["decision"],
        "allow"
    );
    assert_eq!(
        out(Agent::Cursor, Dialect::Cursor, "preToolUse", &r)["permission"],
        "allow"
    );
}

/// With nothing to say, or after a failure, each tool goes on as if no hook ran. Grok Build's
/// desktop app needs valid JSON from a `preToolUse`, even then.
#[test]
fn the_quiet_answer_lets_every_tool_go_on() {
    for s in samples() {
        let flag = Agent::parse(&s.agent_flag).unwrap();
        let dialect = Dialect::of(flag, &s.event_arg);
        let o = quiet(dialect, &s.event_arg);
        assert_eq!(o.exit, 0, "{}", s.name);
        match (dialect, s.event_arg.as_str()) {
            (Dialect::Claude | Dialect::Codex, _) => assert_eq!(o.stdout, "", "{}", s.name),
            (Dialect::Cursor, "preToolUse") => assert_eq!(o.stdout, r#"{"permission":"allow"}"#),
            (Dialect::Antigravity, "PreToolUse") => assert_eq!(o.stdout, r#"{"decision":"allow"}"#),
            (_, ev) => {
                let v: Value = serde_json::from_str(&o.stdout).unwrap();
                assert!(
                    v.get("permission").is_none() && v.get("decision").is_none(),
                    "{ev}"
                );
            }
        }
    }
}

#[test]
fn context_goes_only_where_it_reaches_the_model() {
    let r = Reply {
        context: Some("Briefing".into()),
        ..Reply::default()
    };
    let start = out(Agent::ClaudeCode, Dialect::Claude, "SessionStart", &r);
    assert_eq!(start["hookSpecificOutput"]["additionalContext"], "Briefing");
    assert_eq!(start["hookSpecificOutput"]["hookEventName"], "SessionStart");
    // Stop must print nothing Claude Code or Codex would read as a decision.
    assert_eq!(
        out(Agent::ClaudeCode, Dialect::Claude, "Stop", &r),
        Value::Null
    );
    assert_eq!(out(Agent::Codex, Dialect::Codex, "Stop", &r), Value::Null);
    let batch = out(Agent::ClaudeCode, Dialect::Claude, "PostToolBatch", &r);
    assert_eq!(
        batch,
        json!({"hookSpecificOutput": {
            "hookEventName": "PostToolBatch", "additionalContext": "Briefing"}})
    );
    // Grok Build's terminal ignores a session start's output.
    assert!(!carries_context(
        Agent::Cursor,
        Dialect::Claude,
        "SessionStart"
    ));
    let agy = out(
        Agent::Antigravity,
        Dialect::Antigravity,
        "PreInvocation",
        &r,
    );
    assert_eq!(
        agy["injectSteps"][0]["systemMessage"]["systemMessage"],
        "Briefing"
    );
    assert_eq!(
        out(Agent::Antigravity, Dialect::Antigravity, "Stop", &r),
        json!({})
    );
    assert_eq!(
        out(Agent::Cursor, Dialect::Cursor, "sessionStart", &r),
        json!({"additional_context": "Briefing"})
    );
    // The longest context is 10,000 characters.
    let long = Reply {
        context: Some("é".repeat(20_000)),
        ..Reply::default()
    };
    let v = out(
        Agent::ClaudeCode,
        Dialect::Claude,
        "UserPromptSubmit",
        &long,
    );
    assert_eq!(
        v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        10_000
    );
}

#[test]
fn antigravity_captures_title_on_later_invocations_too() {
    let body = serde_json::to_vec(&json!({
        "conversationId": "conv-later",
        "workspaceRoot": "/r",
        "hookEventName": "PreInvocation",
        "invocationNum": 3,
        "lastUserInput": "Fix the popover layering bug\nmore details"
    }))
    .unwrap();
    let Parsed::Event(ev) = parse(Agent::Antigravity, "PreInvocation", &body, Env(&[])) else {
        panic!("expected parsed event");
    };
    assert_eq!(ev.event, HookEvent::AfterTools);
    assert_eq!(ev.title.as_deref(), Some("Fix the popover layering bug"));
    assert!(ev.tool_actions.is_empty());
}

#[test]
fn tool_actions_ignore_heartbeats_and_normalize_commands_and_json() {
    // Non-tool heartbeats emit no tool actions.
    let stop_not_idle = parse_sample(&sample("antigravity/stop-not-idle"));
    let Parsed::Event(ev) = stop_not_idle else {
        panic!("expected event");
    };
    assert_eq!(ev.event, HookEvent::AfterTools);
    assert!(ev.tool_actions.is_empty());

    // Shell commands normalize spacing and ignore description/summary fields.
    let a = serde_json::to_vec(&json!({
        "session_id": "s1",
        "cwd": "/r",
        "hook_event_name": "PostToolUse",
        "tool_name": "Bash",
        "tool_input": { "command": "cargo   test  -p shop", "description": "first try" }
    }))
    .unwrap();
    let b = serde_json::to_vec(&json!({
        "session_id": "s1",
        "cwd": "/r",
        "hook_event_name": "PostToolUse",
        "tool_name": "Bash",
        "tool_input": { "command": "cargo test -p shop", "description": "second try" }
    }))
    .unwrap();
    let Parsed::Event(ea) = parse(Agent::ClaudeCode, "PostToolUse", &a, Env(&[])) else {
        panic!();
    };
    let Parsed::Event(eb) = parse(Agent::ClaudeCode, "PostToolUse", &b, Env(&[])) else {
        panic!();
    };
    assert_eq!(ea.tool_actions.len(), 1);
    assert!(ea.tool_actions[0].is_shell);
    assert!(!ea.tool_actions[0].is_edit);
    assert_eq!(ea.tool_actions[0].key, "cargo test -p shop");
    assert_eq!(ea.tool_actions, eb.tool_actions);

    // Antigravity PostToolUse failed edit is not treated as an edit, so repeats can be caught.
    let failed_edit = serde_json::to_vec(&json!({
        "conversationId": "c1",
        "workspaceRoot": "/r",
        "hookEventName": "PostToolUse",
        "error": "Target not found",
        "toolCall": {
            "id": "call-1",
            "name": "edit_file",
            "args": { "Path": "/r/a.rs", "Target": "old", "Replacement": "new" }
        }
    }))
    .unwrap();
    let Parsed::Event(ef) = parse(Agent::Antigravity, "PostToolUse", &failed_edit, Env(&[])) else {
        panic!();
    };
    assert_eq!(ef.tool_actions.len(), 1);
    assert!(!ef.tool_actions[0].is_edit);

    // Non-shell tool calls canonicalize JSON object key order.
    let r1 = serde_json::to_vec(&json!({
        "conversationId": "c1",
        "workspaceRoot": "/r",
        "hookEventName": "PostToolUse",
        "toolCall": {
            "id": "call-1",
            "name": "read_file",
            "args": { "Path": "/r/a.rs", "StartLine": 1, "EndLine": 50 }
        }
    }))
    .unwrap();
    let r2 = serde_json::to_vec(&json!({
        "conversationId": "c1",
        "workspaceRoot": "/r",
        "hookEventName": "PostToolUse",
        "toolCall": {
            "id": "call-2",
            "name": "read_file",
            "args": { "EndLine": 50, "Path": "/r/a.rs", "StartLine": 1 }
        }
    }))
    .unwrap();
    let r3 = serde_json::to_vec(&json!({
        "conversationId": "c1",
        "workspaceRoot": "/r",
        "hookEventName": "PostToolUse",
        "toolCall": {
            "id": "call-3",
            "name": "read_file",
            "args": { "EndLine": 100, "Path": "/r/a.rs", "StartLine": 51 }
        }
    }))
    .unwrap();
    let Parsed::Event(e1) = parse(Agent::Antigravity, "PostToolUse", &r1, Env(&[])) else {
        panic!();
    };
    let Parsed::Event(e2) = parse(Agent::Antigravity, "PostToolUse", &r2, Env(&[])) else {
        panic!();
    };
    let Parsed::Event(e3) = parse(Agent::Antigravity, "PostToolUse", &r3, Env(&[])) else {
        panic!();
    };
    assert_eq!(e1.tool_actions, e2.tool_actions);
    assert_ne!(e1.tool_actions, e3.tool_actions);
}

/// A turn that failed on a usage limit keeps only the words that say when it resets, from
/// whichever text says it; a turn that failed for another reason keeps none. The texts here are
/// the shapes reported for each tool, not seen on a real limit.
#[test]
fn a_limit_keeps_only_the_words_about_its_reset() {
    let claude = |details: &str, last: &str| {
        let input = json!({
            "session_id": "s1",
            "cwd": "/Users/someone/work/shop",
            "hook_event_name": "StopFailure",
            "error": "rate_limit",
            "error_details": details,
            "last_assistant_message": last,
        });
        let Parsed::Event(ev) = parse(
            Agent::ClaudeCode,
            "StopFailure",
            input.to_string().as_bytes(),
            Env(&[]),
        ) else {
            panic!("an event")
        };
        ev.limit_phrase
    };
    assert_eq!(
        claude(
            "429 Too Many Requests",
            "Claude usage limit reached. Your limit resets at 6pm (Europe/Madrid)."
        )
        .as_deref(),
        Some("resets at 6pm (Europe/Madrid)")
    );
    assert_eq!(
        claude("You've hit your limit · resets 6pm", "").as_deref(),
        Some("resets 6pm")
    );
    assert_eq!(claude("429 Too Many Requests", "API Error"), None);

    // Billing and other errors keep nothing, even with words that look like a time.
    let input = json!({
        "session_id": "s1",
        "cwd": "/Users/someone/work/shop",
        "hook_event_name": "StopFailure",
        "error": "billing_error",
        "error_details": "Your credit balance is too low. It resets at 6pm.",
    });
    let Parsed::Event(ev) = parse(
        Agent::ClaudeCode,
        "StopFailure",
        input.to_string().as_bytes(),
        Env(&[]),
    ) else {
        panic!("an event")
    };
    assert_eq!(ev.pause, Some(PauseReason::Billing));
    assert_eq!(ev.limit_phrase, None);

    // A very long message is searched only at its start.
    let long = format!("{} resets 6pm", "x".repeat(20_000));
    assert_eq!(claude(&long, ""), None);
}

/// OpenCode tries a model request again by itself (recorded with OpenCode 1.19.6: an hour
/// after a provider's `retry-after: 3600`, else 3, 5, 9, 18 and 36 seconds apart). A retry for a
/// usage limit stops the turn, with the wait as the reset only when the provider set it; one for
/// anything else is OpenCode's own business. A failed turn says why in the error's text, and a
/// turn the person stopped while it waited out a limit is no finished turn.
#[test]
fn opencode_reports_a_usage_limit_from_its_retries_and_its_failed_turn() {
    let limit = "Rate limit reached for requests. Please try again later.";
    let event = |name: &str, fields: Value| {
        let mut input = json!({"session_id": "ses_a", "cwd": "/repo", "prompt_id": "msg_1"});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        parse(
            Agent::OpenCode,
            name,
            input.to_string().as_bytes(),
            Env(&[]),
        )
    };
    let failed = |name: &str, fields: Value| match event(name, fields) {
        Parsed::Event(e) => {
            assert_eq!(e.event, HookEvent::TurnFailed, "{name}");
            assert_eq!(e.turn.as_deref(), Some("msg_1"));
            (e.pause, e.limit_resets_in)
        }
        Parsed::Ignored(why) => panic!("{name}: {why}"),
    };
    assert_eq!(
        failed(
            "SessionRetry",
            json!({"error": limit, "retry_in_ms": 3_600_000})
        ),
        (Some(PauseReason::RateLimit), Some(rules::Millis(3_600_000)))
    );
    assert_eq!(
        failed(
            "SessionRetry",
            json!({"error": limit, "retry_in_ms": 36_000})
        ),
        (Some(PauseReason::RateLimit), None)
    );
    assert_eq!(
        failed(
            "SessionRetry",
            json!({"error": "Insufficient credit balance", "retry_in_ms": 2_000})
        )
        .0,
        Some(PauseReason::Billing)
    );
    for error in ["Provider is overloaded", "fetch failed"] {
        assert!(matches!(
            event(
                "SessionRetry",
                json!({"error": error, "retry_in_ms": 2_000})
            ),
            Parsed::Ignored(_)
        ));
    }
    assert_eq!(
        failed("StopFailure", json!({"error": limit})),
        (Some(PauseReason::RateLimit), None)
    );
    assert_eq!(
        failed("StopFailure", json!({"error": "stub failure"})).0,
        Some(PauseReason::Error)
    );
    assert!(matches!(
        event("Stop", json!({"retry_error": limit})),
        Parsed::Ignored(_)
    ));
    for fields in [json!({}), json!({"retry_error": "Provider is overloaded"})] {
        let Parsed::Event(done) = event("Stop", fields) else {
            panic!()
        };
        assert_eq!(done.event, HookEvent::TurnDone);
    }
}

#[test]
fn opencode_uses_the_conversation_directory_and_call_id() {
    let event = |name: &str, tool: &str, args: Value| {
        let input = json!({"session_id":"ses_a", "cwd":"/repo/sub", "parent":"ses_p",
            "tool_name":tool, "tool_input":args, "tool_use_id":"call_1"});
        parse(
            Agent::OpenCode,
            name,
            input.to_string().as_bytes(),
            Env(&[]),
        )
    };
    let root = ToolPath::new("/repo");
    for tool in ["write", "edit"] {
        let args = json!({"file_path":"a.rs"});
        let Parsed::Event(before) = event("PreToolUse", tool, args.clone()) else {
            panic!()
        };
        let Parsed::Event(after) = event("PostToolUse", tool, args) else {
            panic!()
        };
        assert_eq!(before.parent.as_deref(), Some("ses_p"));
        assert_eq!(before.repo_paths(&root), ["sub/a.rs"]);
        assert_ne!(before.repeat_key(), after.repeat_key());
        assert!(after.tool_actions[0].is_edit);
    }
    let Parsed::Event(patch) = event(
        "PreToolUse",
        "apply_patch",
        json!({"patchText":"*** Begin Patch\n*** Update File: a.rs\n*** Move to: b.rs\n*** End Patch"}),
    ) else {
        panic!()
    };
    assert_eq!(patch.repo_paths(&root), ["sub/a.rs", "sub/b.rs"]);
    for tool in ["bash", "unknown"] {
        assert!(matches!(
            event("PreToolUse", tool, json!({})),
            Parsed::Ignored(_)
        ));
    }
    assert!(matches!(
        event("SessionEnd", "", json!({})),
        Parsed::Ignored(_)
    ));
}

/// rondun's own lines are said once, for the session's own agent. Which file belongs where is told
/// to whoever writes it, once for each edit.
#[test]
fn a_line_that_is_said_once_never_goes_to_a_subagent() {
    let as_it_is = |_: &mut Value| {};
    let in_a_subagent = |v: &mut Value| v["agent_id"] = json!("a0b1c2d3e4f5a6b7c");
    for (name, own, subagents, of_paths) in [
        ("claude-code/session-start", true, false, false),
        ("claude-code/user-prompt-submit", true, false, false),
        ("claude-code/pre-tool-use-write", true, false, true),
        ("claude-code/post-tool-batch-write", true, false, false),
        ("claude-code/stop", false, false, false),
        ("codex/pre-tool-use-apply-patch", true, false, true),
        ("codex/post-tool-use-apply-patch", true, false, false),
    ] {
        let ev = changed(name, as_it_is);
        assert_eq!(ev.gives_lines(), own, "{name}");
        assert_eq!(ev.tells_of_paths(), of_paths, "{name}");
        let ev = changed(name, in_a_subagent);
        assert_eq!(ev.gives_lines(), subagents, "{name}, a subagent's");
        assert_eq!(ev.tells_of_paths(), of_paths, "{name}, a subagent's");
    }
    // These tools show the agent nothing before an edit.
    for (name, of_paths) in [
        ("cursor/pre-tool-use-write", false),
        ("cursor/post-tool-use-write", true),
        ("antigravity/pre-tool-use-write-file", false),
    ] {
        assert_eq!(changed(name, as_it_is).tells_of_paths(), of_paths, "{name}");
    }
    // A batch that doesn't prove whose it is.
    let ev = changed("claude-code/post-tool-batch-write", |v| {
        v["agent_id"] = json!(null)
    });
    assert!(ev.is_heard() && !ev.gives_lines());
}
