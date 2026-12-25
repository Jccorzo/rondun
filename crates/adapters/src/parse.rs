//! Each tool's events to the common event. The samples under `crates/testkit/hooks/` show every
//! shape read here, and say which were recorded and which were written from the tool's docs.

use crate::detect::{Dialect, real_agent};
use crate::path::ToolPath;
use crate::{Env, Event, ToolAction, redact};
use rules::session::{Agent, HookEvent, PauseReason, Thread};
use serde_json::Value;

/// What a hook's input is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parsed {
    /// An event rondun records or answers.
    Event(Box<Event>),
    /// Nothing to do: an event or a tool rondun doesn't use, or an input it can't read. The
    /// hook answers as if it weren't there.
    Ignored(&'static str),
}

/// Tools that change files, by every name the four tools use. The names don't collide with tools
/// that only read.
const EDIT_TOOLS: &[&str] = &[
    // Claude Code; Grok Build's aliases.
    "edit",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    // Grok Build: the desktop app's and the terminal's own names.
    "StrReplace",
    "EditNotebook",
    "Delete",
    "search_replace",
    "hashline_edit",
    "write",
    "delete_file",
    // Codex, and Grok Build's terminal.
    "apply_patch",
    // Antigravity, with the names older versions used.
    "write_file",
    "edit_file",
    "write_to_file",
    "replace_file_content",
    "multi_replace_file_content",
];

/// Tools that run a shell command, which may change files without an edit event.
const SHELL_TOOLS: &[&str] = &[
    "Bash",
    "Shell",
    "run_command",
    "run_terminal_cmd",
    "run_terminal_command",
    "shell",
    "exec_command",
    "local_shell",
];

/// Keys a file tool's input names its file in, in the order they are tried.
const PATH_KEYS: &[&str] = &[
    "file_path",
    "filePath",
    "path",
    "Path",
    "target_file",
    "TargetFile",
    "notebook_path",
    "target_notebook",
    "AbsolutePath",
];

/// The common event for a hook's input. `flag` and `tool_event` are what the hook line passed
/// (`hook <tool_event> --agent <flag>`); `input` is stdin; `env` the hook's variables.
pub fn parse(flag: Agent, tool_event: &str, input: &[u8], env: Env<'_>) -> Parsed {
    let Ok(v @ Value::Object(_)) = serde_json::from_slice::<Value>(input) else {
        return Parsed::Ignored("the input isn't a JSON object");
    };
    let dialect = Dialect::read(flag, tool_event, &v);
    let agent = if flag == Agent::OpenCode {
        flag
    } else {
        real_agent(flag, dialect, &v, env)
    };
    // The event's own name wins over the hook line's: a line copied to the wrong event still
    // reads right.
    let name = match dialect {
        Dialect::Antigravity => text(&v, &["hookEventName"]),
        Dialect::Cursor => text(&v, &["hook_event_name"]),
        Dialect::Claude | Dialect::Codex => text(&v, &["hook_event_name"]),
    }
    .unwrap_or(tool_event)
    .to_string();
    let session = match (agent, dialect) {
        // Grok Build's terminal: one id for every file's hooks, so repeats match.
        (Agent::Cursor, _) if env.get("GROK_HOOK_EVENT").is_some() => env
            .get("GROK_SESSION_ID")
            .or_else(|| text(&v, &["sessionId", "session_id", "conversation_id"])),
        (_, Dialect::Antigravity) => text(&v, &["conversationId"]),
        (_, Dialect::Cursor) => text(&v, &["conversation_id", "session_id"]),
        _ => text(&v, &["session_id", "sessionId"]),
    };
    let Some(session) = session.map(str::to_string) else {
        return Parsed::Ignored("the event names no session");
    };
    let clean_path = |raw: &str| {
        let stripped = raw.strip_prefix("file://").unwrap_or(raw);
        ToolPath::new(stripped)
    };
    let mut ev = Event {
        agent,
        dialect,
        event: HookEvent::Start,
        tool_event: name.clone(),
        session,
        parent: None,
        thread: thread(agent, dialect, &v),
        workspace: None,
        cwd: text(&v, &["cwd"]).map(clean_path),
        paths: Vec::new(),
        tool_actions: Vec::new(),
        sent_to_everyone: Vec::new(),
        tool_call: None,
        turn: None,
        title: None,
        prompt: None,
        pause: None,
        limit_phrase: None,
        limit_resets_in: None,
        ran_shell: false,
        attended: None,
        source: text(&v, &["source"]).map(str::to_string),
        transcript: text(&v, &["transcript_path", "transcriptPath"]).map(clean_path),
    };
    ev.workspace = text(&v, &["workspaceRoot"])
        .or_else(|| first(&v, "workspacePaths"))
        .or_else(|| first(&v, "workspace_roots"))
        .map(clean_path)
        .or_else(|| ev.cwd.clone());
    if ev.cwd.is_none() {
        ev.cwd = ev.workspace.clone();
    }
    if agent == Agent::OpenCode {
        ev.parent = text(&v, &["parent"]).map(str::to_owned);
        if name == "SessionEnd" {
            return Parsed::Ignored("OpenCode has no verified end hook");
        }
    }
    let turn = match agent {
        Agent::OpenCode => opencode_turn(&name, &v, &mut ev),
        _ => None,
    };
    let event = match (turn, dialect) {
        (Some(event), _) => event,
        (None, Dialect::Claude | Dialect::Codex) => claude_like(&name, &v, env, &mut ev),
        (None, Dialect::Antigravity) => antigravity(&name, &v, env, &mut ev),
        (None, Dialect::Cursor) => cursor(&name, &v, env, &mut ev),
    };
    match event {
        Ok(e) => {
            ev.event = e;
            if e == HookEvent::TurnFailed && ev.pause == Some(PauseReason::RateLimit) {
                ev.limit_phrase = limit_phrase(&v);
            }
            Parsed::Event(Box::new(ev))
        }
        Err(why) => Parsed::Ignored(why),
    }
}

/// Which agent of its session the hook runs in: the one place that reads it. Only what the input
/// itself proves counts. A field that is missing proves nothing by itself, because an older
/// version of the tool may never send it.
fn thread(agent: Agent, dialect: Dialect, v: &Value) -> Thread {
    match (agent, dialect) {
        // `agent_id` names the subagent or in-process teammate the hook runs in, under the
        // session's own id, and is "absent for the main thread, even in --agent sessions"
        // (`BaseHookInput` in the Agent SDK's types; recorded with 2.1.356 in the samples).
        // `agent_type` alone says nothing: `--agent` sets it on the main thread.
        //
        // Claude Code sends `agent_id` since 2.1.69. `PostToolBatch` is younger (2.1.118) and had
        // it from the start, so there a missing `agent_id` is the main thread, whatever the
        // version. Every other event is older, or lacked it for a while (the start after a
        // subagent compacts, until 2.1.323): without `agent_id` it proves nothing.
        (Agent::ClaudeCode, Dialect::Claude) => match v.get("agent_id") {
            Some(Value::String(id)) if !id.is_empty() => Thread::Subagent,
            None if text(v, &["hook_event_name"]) == Some("PostToolBatch") => Thread::Main,
            _ => Thread::Unknown,
        },
        // A conversation names the top-level one it belongs to: in a top-level conversation that
        // is itself (Antigravity's hooks reference; sent since CLI 1.5.22 and app 2.38.0). A
        // subagent's conversation has its own id, so it is a session of its own here.
        (Agent::Antigravity, Dialect::Antigravity) => {
            match (
                text(v, &["rootConversationId"]),
                text(v, &["conversationId"]),
            ) {
                (Some(root), Some(id)) if root == id => Thread::Main,
                (Some(_), Some(_)) => Thread::SubagentSession,
                _ => Thread::Unknown,
            }
        }
        // Codex runs the hooks of an agent that another one started under the id of the root
        // thread's session, and names that agent in `agent_id`: at a prompt, around a tool and
        // around a compaction (its public source at rust-v0.177.4, `hook_runtime.rs`). For its
        // other helpers it leaves the field out, as for the root thread: a review runs its prompt
        // that way (recorded in the samples). `transcript_path` is always the file of the thread
        // the hook runs in, and the root thread's id is the session's: a file of another thread
        // is a helper's. A session without files (`--ephemeral`) sends no path, for a review in it
        // either, so there nothing tells the two apart.
        (Agent::Codex, Dialect::Codex) => match v.get("agent_id") {
            Some(Value::String(id)) if !id.is_empty() => Thread::Subagent,
            _ => match (
                text(v, &["transcript_path"]).and_then(codex_thread_of_file),
                text(v, &["session_id"]),
            ) {
                (Some(thread), Some(session)) if thread != session => Thread::Subagent,
                _ => Thread::Unknown,
            },
        },
        // The inputs of OpenCode (through rondun's plugin) and Grok Build say nothing about it.
        _ => Thread::Unknown,
    }
}

/// The thread whose conversation Codex keeps in the file at `path`, from the file's name:
/// `rollout-<yyyy-mm-ddThh-mm-ss>-<thread>.jsonl`, and `…-<thread>_<file>.jsonl` after the person
/// went back in the conversation (`rollout_file_name.rs` in its public source). `None` for any
/// other name.
fn codex_thread_of_file(path: &str) -> Option<&str> {
    let name = path.rsplit(['/', '\\']).next()?;
    let (name, _packed) = name.split_once(".jsonl")?;
    let ids = name
        .strip_prefix("rollout-")?
        .get("yyyy-mm-ddThh-mm-ss-".len()..)?;
    let thread = ids.split_once('_').map_or(ids, |(thread, _)| thread);
    let is_id = thread.len() == 36
        && thread.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    is_id.then_some(thread)
}

/// Claude Code, Codex and Grok Build's terminal.
fn claude_like(
    name: &str,
    v: &Value,
    env: Env<'_>,
    ev: &mut Event,
) -> Result<HookEvent, &'static str> {
    if ev.agent == Agent::ClaudeCode {
        // Claude Code sets it for its own hooks; `0` in `claude -p`.
        ev.attended = env.get("CLAUDE_CODE_SESSION_ATTENDED").map(|a| a != "0");
    }
    ev.turn = text(v, &["prompt_id", "promptId", "turn_id"]).map(str::to_string);
    match name {
        "SessionStart" => Ok(HookEvent::Start),
        "UserPromptSubmit" => {
            ev.prompt = text(v, &["prompt"]).map(str::to_string);
            ev.title = ev
                .prompt
                .as_deref()
                .and_then(|p| redact::title(p, env.pairs()));
            Ok(HookEvent::Prompt)
        }
        "PreToolUse" => {
            let tool = tool_name(v);
            if !is_edit(tool) {
                return Err("not a file edit");
            }
            ev.tool_call = tool_call_id(v);
            ev.paths = edit_paths(tool, tool_input(v), v.get("resolvedPath"));
            Ok(HookEvent::BeforeEdit)
        }
        "PostToolUse" => {
            let tool = tool_name(v);
            let input = tool_input(v);
            ev.tool_call = tool_call_id(v);
            ev.ran_shell = is_shell(tool);
            if is_edit(tool) {
                ev.paths = edit_paths(tool, input, v.get("resolvedPath"));
            }
            if let Some(action) = tool_action(tool, input, is_edit(tool)) {
                ev.tool_actions.push(action);
            }
            ev.sent_to_everyone.extend(sent_to_everyone(v));
            Ok(HookEvent::AfterTools)
        }
        "PostToolBatch" => {
            let calls = v
                .get("tool_calls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let ids: Vec<&str> = calls
                .iter()
                .filter_map(|c| text(c, &["tool_use_id"]))
                .collect();
            if !ids.is_empty() {
                ev.tool_call = Some(ids.join(","));
            }
            for call in &calls {
                let tool = tool_name(call);
                let input = tool_input(call);
                ev.ran_shell |= is_shell(tool);
                if is_edit(tool) {
                    for p in edit_paths(tool, input, None) {
                        if !ev.paths.contains(&p) {
                            ev.paths.push(p);
                        }
                    }
                }
                if let Some(action) = tool_action(tool, input, is_edit(tool)) {
                    ev.tool_actions.push(action);
                }
                ev.sent_to_everyone.extend(sent_to_everyone(call));
            }
            Ok(HookEvent::AfterTools)
        }
        // Grok Build's terminal also sends `Stop` when the session ends (`reason: shutdown` or
        // `channel_closed`), beside `SessionEnd` and after a `StopFailure`: no turn ended then,
        // and reading it as one would clear a usage-limit pause (recorded with grok 1.0.112).
        "Stop" if matches!(text(v, &["reason"]), Some("shutdown" | "channel_closed")) => {
            Err("a stop at the session's end, not a turn's")
        }
        "Stop" => Ok(HookEvent::TurnDone),
        "StopFailure" => {
            let error = text(v, &["error"]).unwrap_or_default();
            ev.pause = Some(failure(error));
            Ok(HookEvent::TurnFailed)
        }
        // Codex: a model request that failed for a limit or billing ends the turn. Other
        // failures may be retried; the lease covers them.
        "PostModelRequest" => {
            if text(v, &["status"]) != Some("failed") {
                return Err("a model request that didn't fail");
            }
            match classify(text(v, &["error"]).unwrap_or_default()) {
                PauseReason::Error => Err("a failed model request that may be retried"),
                reason => {
                    ev.pause = Some(reason);
                    Ok(HookEvent::TurnFailed)
                }
            }
        }
        "SessionEnd" => Ok(HookEvent::End),
        _ => Err("an event rondun doesn't use"),
    }
}

/// How long OpenCode waits before its own next try at most: it tries a failed model request
/// five more times, 2 seconds apart and then twice as long each time, plus up to a quarter
/// (36 seconds before the fifth in OpenCode 1.19.6's recorded events). A longer wait is the
/// provider's `retry-after`.
pub const OPENCODE_OWN_RETRY_MAX: rules::Millis = rules::Millis(60_000);

/// The end of an OpenCode turn and OpenCode's own retries, as rondun's plugin sends them: the
/// error's text as OpenCode gives it, read here (OpenCode 1.19.6, recorded in
/// `crates/testkit/hooks/opencode/1.19.6/events.jsonl`). `None` for the events OpenCode shares
/// with Claude Code.
fn opencode_turn(name: &str, v: &Value, ev: &mut Event) -> Option<Result<HookEvent, &'static str>> {
    let reason = |key: &str| classify(text(v, &[key]).unwrap_or_default());
    ev.turn = text(v, &["prompt_id"]).map(str::to_string);
    Some(match name {
        // OpenCode tries a failed model request again by itself, waiting as long as the
        // provider's `retry-after` says: an hour or more on a usage limit. A limit or billing
        // failure stops the turn now; it is working again if a later try gets through.
        "SessionRetry" => match reason("error") {
            PauseReason::Error => Err("a retry OpenCode makes by itself"),
            pause => {
                ev.pause = Some(pause);
                ev.limit_resets_in = v
                    .get("retry_in_ms")
                    .and_then(Value::as_i64)
                    .map(rules::Millis)
                    .filter(|wait| *wait > OPENCODE_OWN_RETRY_MAX);
                Ok(HookEvent::TurnFailed)
            }
        },
        "StopFailure" => {
            ev.pause = Some(reason("error"));
            Ok(HookEvent::TurnFailed)
        }
        // The person stopped a turn that waited for a retry after a limit: no turn finished,
        // and the limit still holds.
        "Stop" if reason("retry_error") != PauseReason::Error => {
            Err("a turn stopped while it waited out a limit")
        }
        _ => return None,
    })
}

/// Antigravity.
fn antigravity(
    name: &str,
    v: &Value,
    env: Env<'_>,
    ev: &mut Event,
) -> Result<HookEvent, &'static str> {
    ev.parent = text(v, &["rootConversationId"])
        .filter(|root| *root != ev.session)
        .map(str::to_string);
    let call = v.get("toolCall").unwrap_or(&Value::Null);
    match name {
        "SessionStart" => Ok(HookEvent::Start),
        // The first model call of a turn is the prompt; later ones show the turn runs, and are
        // where steps can be injected.
        "PreInvocation" => {
            ev.prompt = text(v, &["lastUserInput"]).map(str::to_string);
            ev.title = ev
                .prompt
                .as_deref()
                .and_then(|p| redact::title(p, env.pairs()));
            if v.get("invocationNum").and_then(Value::as_i64) == Some(0) {
                ev.turn = v
                    .get("initialNumSteps")
                    .and_then(Value::as_i64)
                    .map(|n| n.to_string());
                Ok(HookEvent::Prompt)
            } else {
                Ok(HookEvent::AfterTools)
            }
        }
        "PreToolUse" => {
            let tool = text(call, &["name"]).unwrap_or_default();
            if !is_edit(tool) {
                return Err("not a file edit");
            }
            ev.tool_call = text(call, &["id"]).map(str::to_string);
            ev.paths = edit_paths(tool, call.get("args"), None);
            Ok(HookEvent::BeforeEdit)
        }
        "PostToolUse" => {
            let tool = text(call, &["name"]).unwrap_or_default();
            let args = call.get("args");
            let failed = text(v, &["error"]).is_some();
            ev.tool_call = text(call, &["id"]).map(str::to_string);
            ev.ran_shell = is_shell(tool);
            if is_edit(tool) {
                ev.paths = edit_paths(tool, args, None);
            }
            if let Some(action) = tool_action(tool, args, is_edit(tool) && !failed) {
                ev.tool_actions.push(action);
            }
            Ok(HookEvent::AfterTools)
        }
        "Stop" => {
            // A turn of the loop ended, not the loop: the agent still works.
            if v.get("fullyIdle").and_then(Value::as_bool) == Some(false) {
                return Ok(HookEvent::AfterTools);
            }
            match text(v, &["terminationReason"]).unwrap_or_default() {
                // No documented value means "out of quota": the error's text decides.
                "ERROR" | "MAX_TOKEN_BUDGET_EXCEEDED" => {
                    ev.pause = Some(classify(text(v, &["error"]).unwrap_or_default()));
                    Ok(HookEvent::TurnFailed)
                }
                _ => Ok(HookEvent::TurnDone),
            }
        }
        _ => Err("an event rondun doesn't use"),
    }
}

/// Grok Build's desktop app, and the Cursor-format hooks Grok Build's terminal runs.
fn cursor(name: &str, v: &Value, env: Env<'_>, ev: &mut Event) -> Result<HookEvent, &'static str> {
    ev.turn = text(v, &["generation_id"]).map(str::to_string);
    if let Some(background) = v.get("is_background_agent").and_then(Value::as_bool) {
        ev.attended = Some(!background);
    }
    match name {
        "sessionStart" => Ok(HookEvent::Start),
        "beforeSubmitPrompt" => {
            ev.prompt = text(v, &["prompt"]).map(str::to_string);
            ev.title = ev
                .prompt
                .as_deref()
                .and_then(|p| redact::title(p, env.pairs()));
            Ok(HookEvent::Prompt)
        }
        "preToolUse" => {
            let tool = tool_name(v);
            if !is_edit(tool) {
                return Err("not a file edit");
            }
            ev.tool_call = tool_call_id(v);
            ev.paths = edit_paths(tool, tool_input(v), None);
            Ok(HookEvent::BeforeEdit)
        }
        "postToolUse" => {
            let tool = tool_name(v);
            let input = tool_input(v);
            ev.tool_call = tool_call_id(v);
            ev.ran_shell = is_shell(tool);
            if is_edit(tool) {
                ev.paths = edit_paths(tool, input, None);
            }
            if let Some(action) = tool_action(tool, input, is_edit(tool)) {
                ev.tool_actions.push(action);
            }
            Ok(HookEvent::AfterTools)
        }
        "afterFileEdit" => {
            ev.paths = text(v, &["file_path"])
                .map(ToolPath::new)
                .into_iter()
                .collect();
            ev.tool_actions.push(ToolAction {
                key: "afterFileEdit".into(),
                is_shell: false,
                is_edit: true,
            });
            Ok(HookEvent::AfterTools)
        }
        "stop" => match text(v, &["status"]) {
            Some("error") => {
                ev.pause = Some(PauseReason::Error);
                Ok(HookEvent::TurnFailed)
            }
            _ => Ok(HookEvent::TurnDone),
        },
        "sessionEnd" => Ok(HookEvent::End),
        _ => Err("an event rondun doesn't use"),
    }
}

/// How much of each text is searched for a reset time: a limit's message says it early, and the
/// hook stays inside its time budget whatever a tool sends.
const LIMIT_TEXT_MAX: usize = 8 * 1024;

/// The words that say when a usage limit resets, from the texts a failed turn carries (Claude
/// Code's and Grok Build's `error_details` and last message, Codex's and Antigravity's
/// `error`). Only those words are kept.
fn limit_phrase(v: &Value) -> Option<String> {
    [
        "error_details",
        "errorDetails",
        "error",
        "last_assistant_message",
        "lastAssistantMessage",
    ]
    .iter()
    .filter_map(|k| text(v, &[k]))
    .find_map(|t| {
        let mut end = t.len().min(LIMIT_TEXT_MAX);
        while !t.is_char_boundary(end) {
            end -= 1;
        }
        rules::stop::reset_phrase(&t[..end])
    })
    .map(str::to_owned)
}

/// Why a turn stopped, from an error's text: a usage limit, billing, or anything else.
pub(crate) fn classify(error: &str) -> PauseReason {
    let e = error.to_ascii_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| e.contains(w));
    if any(&[
        "billing",
        "credit balance",
        "payment",
        "insufficient_quota",
        "insufficient quota",
    ]) {
        PauseReason::Billing
    } else if any(&[
        "rate limit",
        "rate_limit",
        "ratelimit",
        "quota",
        "resource_exhausted",
        "usage limit",
        "too many requests",
        "exhausted your capacity",
    ]) || has_status_429(&e)
    {
        PauseReason::RateLimit
    } else {
        PauseReason::Error
    }
}

/// Whether the text has the HTTP status 429 as a number of its own: not the digits inside a
/// longer number or an id (`4290 ms`, `req_a429b`).
fn has_status_429(text: &str) -> bool {
    text.match_indices("429").any(|(at, m)| {
        let before = text[..at].chars().next_back();
        let after = text[at + m.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric())
            && !after.is_some_and(|c| c.is_ascii_alphanumeric())
    })
}

fn is_edit(tool: &str) -> bool {
    EDIT_TOOLS.contains(&tool)
}

fn is_shell(tool: &str) -> bool {
    SHELL_TOOLS.contains(&tool)
}

/// Keys a shell tool's input puts its command string in.
const COMMAND_KEYS: &[&str] = &["command", "CommandLine", "cmd", "Command"];

fn tool_action(tool: &str, input: Option<&Value>, edited: bool) -> Option<ToolAction> {
    if tool.is_empty() {
        return None;
    }
    if is_shell(tool)
        && let Some(cmd) = input.and_then(|v| text(v, COMMAND_KEYS))
    {
        let normalized = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
        if !normalized.is_empty() {
            return Some(ToolAction {
                key: normalized,
                is_shell: true,
                is_edit: edited,
            });
        }
    }
    let mut key = String::with_capacity(tool.len() + 64);
    key.push_str(tool);
    key.push('\0');
    if let Some(input) = input {
        write_canonical(input, &mut key);
    }
    Some(ToolAction {
        key,
        is_shell: false,
        is_edit: edited,
    })
}

/// Deterministic JSON serialization with object keys sorted, so key order never splits repeats.
fn write_canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(map) => {
            out.push('{');
            let mut entries: Vec<(&str, &Value)> =
                map.iter().map(|(k, val)| (k.as_str(), val)).collect();
            entries.sort_unstable_by_key(|(k, _)| *k);
            for (i, (k, val)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if let Ok(s) = serde_json::to_string(k) {
                    out.push_str(&s);
                }
                out.push(':');
                write_canonical(val, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        other => {
            if let Ok(s) = serde_json::to_string(other) {
                out.push_str(&s);
            }
        }
    }
}

fn tool_name(v: &Value) -> &str {
    text(v, &["tool_name", "toolName"]).unwrap_or_default()
}

fn tool_input(v: &Value) -> Option<&Value> {
    v.get("tool_input").or_else(|| v.get("toolInput"))
}

fn tool_call_id(v: &Value) -> Option<String> {
    text(v, &["tool_use_id", "toolUseId"]).map(str::to_string)
}

/// The notice to everyone that a finished tool call sent through rondun's connector. The person
/// gives the connector its name in the tool, so only the end of the tool's name is known, and the
/// answer must be the message with the text the call sent. An answer that names the session came
/// from rondun on this machine, which knows its own.
fn sent_to_everyone(call: &Value) -> Option<api::MessageId> {
    let tool = tool_name(call);
    if !tool.starts_with("mcp__") || !tool.ends_with("__sync_message") {
        return None;
    }
    let body = text(tool_input(call)?, &["body"])?;
    let answer = call
        .get("tool_response")
        .or_else(|| call.get("toolResponse"))?;
    // The text the agent reads, alone or in the parts MCP has.
    let parts = answer
        .get("content")
        .unwrap_or(answer)
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let texts = parts.iter().filter_map(|part| text(part, &["text"]));
    let sent = answer.as_str().into_iter().chain(texts).find_map(|t| {
        serde_json::from_str::<api::requests::One<api::views::MessageView>>(t).ok()
    })?;
    let m = sent.view;
    (m.is_notice()
        && m.address() == rules::message::Address::Everyone
        && m.from_session.is_none()
        && m.body == body)
        .then_some(m.id)
}

/// The files a file tool's input names: Grok's resolved path first, then the usual keys, then
/// the file names in a patch.
fn edit_paths(tool: &str, input: Option<&Value>, resolved: Option<&Value>) -> Vec<ToolPath> {
    if let Some(p) = resolved.and_then(Value::as_str).filter(|p| !p.is_empty()) {
        return vec![ToolPath::new(p)];
    }
    let Some(input) = input else {
        return Vec::new();
    };
    if let Some(p) = text(input, PATH_KEYS) {
        return vec![ToolPath::new(p)];
    }
    if tool == "apply_patch" || input.is_object() {
        // Codex puts the patch in `command`; look in any text field that holds one.
        let patch = input
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .chain(std::iter::once(input))
            .filter_map(Value::as_str)
            .find(|s| s.trim_start().starts_with("*** Begin Patch"));
        if let Some(patch) = patch {
            return patch_paths(patch)
                .into_iter()
                .map(|p| ToolPath::new(&p))
                .collect();
        }
    }
    Vec::new()
}

/// The files a patch in `apply_patch`'s format adds, changes, deletes or moves to.
pub(crate) fn patch_paths(patch: &str) -> Vec<String> {
    const HEADS: &[&str] = &[
        "*** Add File: ",
        "*** Update File: ",
        "*** Delete File: ",
        "*** Move to: ",
    ];
    let mut out: Vec<String> = Vec::new();
    for line in patch.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(p) = HEADS.iter().find_map(|h| line.strip_prefix(h)) {
            let p = p.trim().to_string();
            if !p.is_empty() && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The first of `keys` that holds a text that isn't empty.
fn text<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .filter_map(|k| v.get(*k).and_then(Value::as_str))
        .find(|s| !s.is_empty())
}

/// The first text of an array.
fn first<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?
        .as_array()?
        .first()?
        .as_str()
        .filter(|s| !s.is_empty())
}

fn failure(error: &str) -> PauseReason {
    match error {
        "rate_limit" => PauseReason::RateLimit,
        "billing_error" => PauseReason::Billing,
        _ => PauseReason::Error,
    }
}

/// Headless Claude Code can exit before its StopFailure hook finishes. Only
/// the last main-thread message in this session can supply the missed failure.
pub fn claude_shutdown(session: &str, tail: &str) -> Option<(String, PauseReason)> {
    for line in tail.lines().rev().filter(|l| !l.trim().is_empty()) {
        let v: serde_json::Value = serde_json::from_str(line).ok()?;
        if v["isSidechain"] == true {
            continue;
        }
        match v["type"].as_str()? {
            "assistant" if v["sessionId"] == session && v["isApiErrorMessage"] == true => {
                let reason = failure(v["error"].as_str()?);
                return (reason != PauseReason::Error)
                    .then_some((v["uuid"].as_str()?.to_owned(), reason));
            }
            "user" | "assistant" => return None,
            _ => {}
        }
    }
    None
}

#[test]
fn shutdown_reads_only_the_last_structured_error_in_this_session() {
    let error = r#"{"type":"assistant","sessionId":"s","uuid":"u","isApiErrorMessage":true,"error":"rate_limit"}"#;
    assert_eq!(
        claude_shutdown("s", error),
        Some(("u".into(), PauseReason::RateLimit))
    );
    assert_eq!(claude_shutdown("other", error), None);
    for last in [
        r#"{"type":"user","text":"rate_limit"}"#,
        r#"{"type":"assistant","error":"rate_limit"}"#,
        "{",
    ] {
        assert_eq!(claude_shutdown("s", &format!("{error}\n{last}")), None);
    }
}
