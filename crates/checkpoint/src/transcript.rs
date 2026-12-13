//! Reading a tool's own conversation file (plan 01, section 6: "keep only known entry types").
//!
//! Only four kinds of entry are kept: what the person typed, what the agent said, the agent's
//! tool calls, and their results. System text, instruction files, memory, attachments, images,
//! hidden reasoning, subagents' turns and everything unknown are dropped. Tool calls that read
//! or write a tool's own folder (`~/.claude`, `~/.codex`, …) or an instruction or memory file are
//! dropped with their results: the next agent must not see another tool's private files.
//!
//! The formats are internal to each tool and change between releases, so the parsers skip lines
//! they don't know instead of failing.

use rules::session::Agent;
use serde_json::Value;
use std::path::Path;

/// One kept entry.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    /// What the person typed, word for word.
    User { text: String, at: Option<String> },
    /// What the agent said.
    Agent { text: String, at: Option<String> },
    /// A tool call. `input` is the call's arguments as JSON text.
    Call {
        id: String,
        name: String,
        input: Value,
        at: Option<String>,
    },
    /// A tool's result.
    Result {
        id: String,
        text: String,
        failed: bool,
        at: Option<String>,
    },
}

/// A conversation, filtered.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Transcript {
    pub entries: Vec<Entry>,
    /// Lines or blocks dropped (unknown, system, private).
    pub dropped: usize,
}

/// A shell command the agent ran, with what came back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub command: String,
    /// The exit code, when the tool says it. `None`: not known.
    pub exit: Option<i32>,
    pub output: String,
    pub at: Option<String>,
}

impl Transcript {
    /// Every user message, in order, word for word.
    pub fn user_messages(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|e| match e {
                Entry::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// The agent's last message.
    pub fn last_agent_message(&self) -> Option<String> {
        self.entries.iter().rev().find_map(|e| match e {
            Entry::Agent { text, .. } => Some(text.clone()),
            _ => None,
        })
    }

    /// The last tool call, as `name: short input`, with its time.
    pub fn last_action(&self) -> Option<(String, Option<String>)> {
        self.entries.iter().rev().find_map(|e| match e {
            Entry::Call {
                name, input, at, ..
            } => Some((format!("{name}: {}", short_input(input)), at.clone())),
            _ => None,
        })
    }

    /// Shell commands with their results, oldest first.
    pub fn commands(&self) -> Vec<Ran> {
        let mut out = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let Entry::Call {
                id,
                name,
                input,
                at,
            } = e
            else {
                continue;
            };
            let Some(command) = shell_command(name, input) else {
                continue;
            };
            let result = self.entries[i + 1..].iter().find_map(|r| match r {
                Entry::Result {
                    id: rid,
                    text,
                    failed,
                    ..
                } if rid == id => Some((text.clone(), *failed)),
                _ => None,
            });
            let (output, exit) = match result {
                Some((text, failed)) => {
                    let exit = exit_code(&text).or(if failed { None } else { Some(0) });
                    (text, exit)
                }
                None => (String::new(), None),
            };
            out.push(Ran {
                command,
                exit,
                output,
                at: at.clone(),
            });
        }
        out
    }
}

/// The shell command of a tool call, for the tools' shell tools.
pub fn shell_command(name: &str, input: &Value) -> Option<String> {
    match name {
        "Bash" | "run_shell_command" | "run_command" | "terminal" => input
            .get("command")
            .or_else(|| input.get("CommandLine"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        "exec_command" => input.get("cmd").and_then(Value::as_str).map(str::to_owned),
        "shell" | "local_shell" | "container.exec" => match input.get("command") {
            Some(Value::Array(parts)) => {
                let parts: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
                // `["bash", "-lc", "<script>"]` is the script.
                match parts.as_slice() {
                    [_, flag, script] if flag.starts_with('-') && flag.contains('c') => {
                        Some((*script).to_owned())
                    }
                    _ => Some(parts.join(" ")),
                }
            }
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// `Exit code 2` (Claude Code), `Exit code: 2` or `"exit_code": 2` (Codex).
fn exit_code(text: &str) -> Option<i32> {
    let head: String = text.chars().take(200).collect();
    for key in ["Exit code: ", "Exit code ", "\"exit_code\":", "exit_code: "] {
        if let Some(i) = head.find(key) {
            let rest = head[i + key.len()..].trim_start();
            let n: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '-')
                .collect();
            if let Ok(n) = n.parse() {
                return Some(n);
            }
        }
    }
    None
}

fn short_input(input: &Value) -> String {
    let text = ["command", "cmd", "file_path", "path", "pattern", "url"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| input.to_string());
    let one_line = text.lines().next().unwrap_or("").to_owned();
    if one_line.chars().count() > 200 {
        one_line.chars().take(200).collect::<String>() + "…"
    } else {
        one_line
    }
}

/// Text in a tool's private folder or an instruction or memory file stays out.
fn is_private(input: &Value) -> bool {
    let text = input.to_string();
    const PRIVATE: &[&str] = &[
        "/.claude/",
        "/.claude.json",
        "/.codex/",
        "/.gemini/",
        "/.grok/",
        "/.cursor/",
        "/.agents/",
        "\\\\.claude\\\\",
        "CLAUDE.md",
        "AGENTS.md",
        "GEMINI.md",
        "MEMORY.md",
        "CLAUDE.local.md",
    ];
    PRIVATE.iter().any(|p| text.contains(p))
}

fn strip_system(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("<system-reminder>") {
        out.push_str(&rest[..i]);
        match rest[i..].find("</system-reminder>") {
            Some(j) => rest = &rest[i + j + "</system-reminder>".len()..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out.trim().to_owned()
}

/// Whether a user text is the tool's own, not the person's: slash command output, caveats.
fn is_tool_text(text: &str) -> bool {
    let t = text.trim_start();
    t.is_empty()
        || t.starts_with("<command-name>")
        || t.starts_with("<command-message>")
        || t.starts_with("<local-command-")
        || t.starts_with("Caveat:")
        || t.starts_with("[Request interrupted")
        || t.starts_with("<user-prompt-submit-hook>")
        || t.starts_with("<environment_context>")
        || t.starts_with("<user_instructions>")
        || t.starts_with("# AGENTS.md instructions")
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| {
                matches!(
                    b.get("type").and_then(Value::as_str),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The conversation of a checkpoint as it may leave the machine for a team that stores
/// conversations: filtered (only known entries), then redacted as one text, as JSON. `Err`:
/// it couldn't be read or the redactor failed; then none is sent, and the caller says so.
pub fn for_team(
    facts: &crate::facts::Facts,
    redactor: &crate::redact::Redactor,
) -> Result<String, String> {
    let path = facts.transcript.as_deref().ok_or_else(|| {
        facts
            .conversation_note
            .clone()
            .unwrap_or_else(|| "no conversation file".into())
    })?;
    let agent = <Agent as rules::ClosedList>::parse(&facts.agent).ok_or("an unknown tool")?;
    let t = read(agent, Path::new(path))?;
    let text = serde_json::to_string(&t).map_err(|e| e.to_string())?;
    let clean = redactor.redact_checked(&text)?;
    // Redaction must leave it readable; if it doesn't, nothing is sent.
    let _: Transcript = serde_json::from_str(&clean).map_err(|e| format!("redacted text: {e}"))?;
    Ok(clean)
}

/// A conversation as [`for_team`] wrote it, on the machine that continues the work.
pub fn from_team(bytes: &[u8]) -> Result<Transcript, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("the team's conversation file: {e}"))
}

/// Reads a tool's conversation file. Antigravity's and Grok Build's formats aren't known yet.
pub fn read(agent: Agent, path: &Path) -> Result<Transcript, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("the conversation file can't be read: {e}"))?;
    match agent {
        Agent::ClaudeCode => Ok(claude_code(&text)),
        Agent::Codex => Ok(codex(&text)),
        Agent::Antigravity | Agent::Cursor => Err(format!(
            "{}'s conversation file isn't read yet",
            rules::ClosedList::label(agent)
        )),
    }
}

/// Claude Code's transcript (`~/.claude/projects/…/<session>.jsonl`), or the same messages as
/// `claude -p --output-format stream-json` prints them.
pub fn claude_code(text: &str) -> Transcript {
    let mut t = Transcript::default();
    let mut private_ids: Vec<String> = Vec::new();
    for line in text.lines() {
        // The last line is cut when the agent is stopped.
        let Ok(d) = serde_json::from_str::<Value>(line) else {
            t.dropped += 1;
            continue;
        };
        let kind = d.get("type").and_then(Value::as_str).unwrap_or("");
        let side = d.get("isSidechain").and_then(Value::as_bool) == Some(true)
            || d.get("parent_tool_use_id").is_some_and(|v| !v.is_null());
        let meta = d.get("isMeta").and_then(Value::as_bool) == Some(true)
            || d.get("isCompactSummary").and_then(Value::as_bool) == Some(true);
        if !matches!(kind, "user" | "assistant") || side || meta {
            t.dropped += 1;
            continue;
        }
        let at = d
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let Some(content) = d.get("message").and_then(|m| m.get("content")) else {
            t.dropped += 1;
            continue;
        };
        if let Value::String(s) = content {
            let s = strip_system(s);
            if kind == "user" && !is_tool_text(&s) {
                t.entries.push(Entry::User { text: s, at });
            } else if kind == "assistant" && !s.is_empty() {
                t.entries.push(Entry::Agent { text: s, at });
            } else {
                t.dropped += 1;
            }
            continue;
        }
        let Value::Array(blocks) = content else {
            t.dropped += 1;
            continue;
        };
        let mut user_text = Vec::new();
        for b in blocks {
            match (kind, b.get("type").and_then(Value::as_str)) {
                ("user", Some("text")) => {
                    let s = strip_system(b.get("text").and_then(Value::as_str).unwrap_or(""));
                    if is_tool_text(&s) {
                        t.dropped += 1;
                    } else {
                        user_text.push(s);
                    }
                }
                ("assistant", Some("text")) => {
                    let s = strip_system(b.get("text").and_then(Value::as_str).unwrap_or(""));
                    if !s.is_empty() {
                        t.entries.push(Entry::Agent {
                            text: s,
                            at: at.clone(),
                        });
                    }
                }
                ("assistant", Some("tool_use")) => {
                    let id = b.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                    let input = b.get("input").cloned().unwrap_or(Value::Null);
                    if is_private(&input) {
                        private_ids.push(id);
                        t.dropped += 1;
                        continue;
                    }
                    t.entries.push(Entry::Call {
                        id,
                        name: b
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        input,
                        at: at.clone(),
                    });
                }
                ("user", Some("tool_result")) => {
                    let id = b
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    if private_ids.contains(&id) {
                        t.dropped += 1;
                        continue;
                    }
                    let text = strip_system(&text_of(b.get("content").unwrap_or(&Value::Null)));
                    t.entries.push(Entry::Result {
                        id,
                        text,
                        failed: b.get("is_error").and_then(Value::as_bool) == Some(true),
                        at: at.clone(),
                    });
                }
                // Images, documents, thinking, and kinds this version doesn't know.
                _ => t.dropped += 1,
            }
        }
        if !user_text.is_empty() {
            t.entries.push(Entry::User {
                text: user_text.join("\n"),
                at,
            });
        }
    }
    t
}

/// Codex's session file (`~/.codex/sessions/…/rollout-*.jsonl`).
pub fn codex(text: &str) -> Transcript {
    let mut t = Transcript::default();
    let mut private_ids: Vec<String> = Vec::new();
    for line in text.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else {
            t.dropped += 1;
            continue;
        };
        let at = d
            .get("timestamp")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let p = d.get("payload").unwrap_or(&Value::Null);
        let kind = d.get("type").and_then(Value::as_str).unwrap_or("");
        let pkind = p.get("type").and_then(Value::as_str).unwrap_or("");
        match (kind, pkind) {
            ("event_msg", "user_message") => {
                let s = p.get("message").and_then(Value::as_str).unwrap_or("");
                if is_tool_text(s) {
                    t.dropped += 1;
                } else {
                    t.entries.push(Entry::User {
                        text: s.to_owned(),
                        at,
                    });
                }
            }
            ("response_item", "message")
                if p.get("role").and_then(Value::as_str) == Some("assistant") =>
            {
                let s = text_of(p.get("content").unwrap_or(&Value::Null));
                if !s.trim().is_empty() {
                    t.entries.push(Entry::Agent { text: s, at });
                }
            }
            ("response_item", "function_call" | "custom_tool_call" | "local_shell_call") => {
                let id = p
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(if pkind == "local_shell_call" {
                        "local_shell"
                    } else {
                        ""
                    })
                    .to_owned();
                let input = match p.get("arguments").or_else(|| p.get("input")) {
                    Some(Value::String(s)) => {
                        serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone()))
                    }
                    Some(v) => v.clone(),
                    None => p.get("action").cloned().unwrap_or(Value::Null),
                };
                if is_private(&input) {
                    private_ids.push(id);
                    t.dropped += 1;
                    continue;
                }
                t.entries.push(Entry::Call {
                    id,
                    name,
                    input,
                    at,
                });
            }
            ("response_item", "function_call_output" | "custom_tool_call_output") => {
                let id = p
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if private_ids.contains(&id) {
                    t.dropped += 1;
                    continue;
                }
                let raw = match p.get("output") {
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                    None => String::new(),
                };
                // Some versions wrap it: {"output": "...", "metadata": {"exit_code": 1}}.
                let (text, exit) = match serde_json::from_str::<Value>(&raw) {
                    Ok(v) if v.get("output").is_some() => (
                        v["output"].as_str().unwrap_or("").to_owned(),
                        v.pointer("/metadata/exit_code").and_then(Value::as_i64),
                    ),
                    _ => (raw, None),
                };
                let text = match exit {
                    Some(code) => format!("Exit code: {code}\n{text}"),
                    None => text,
                };
                let failed = exit.is_some_and(|c| c != 0);
                t.entries.push(Entry::Result {
                    id,
                    text,
                    failed,
                    at,
                });
            }
            _ => t.dropped += 1,
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(v: &[Value]) -> String {
        v.iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn claude_code_keeps_people_agent_and_tools_only() {
        let text = lines(&[
            json!({"type":"summary","summary":"x"}),
            json!({"type":"user","isMeta":true,"message":{"role":"user","content":"<command-name>/clear</command-name>"}}),
            json!({"type":"user","timestamp":"t1","message":{"role":"user","content":"Add a stats command.<system-reminder>secret instructions</system-reminder>"}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"thinking","thinking":"hidden"},
                {"type":"text","text":"I'll look."},
                {"type":"tool_use","id":"a","name":"Bash","input":{"command":"cargo test 2>&1 | tail"}},
                {"type":"tool_use","id":"b","name":"Read","input":{"file_path":"/Users/x/.claude/projects/p/memory/MEMORY.md"}}
            ]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"a","content":"Exit code 101\ntest result: FAILED","is_error":true},
                {"type":"tool_result","tool_use_id":"b","content":"for later: indent"}
            ]}}),
            json!({"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"subagent"}]}}),
            json!({"type":"user","message":{"content":[{"type":"text","text":"Two spaces of indent."},{"type":"image","source":{}}]}}),
        ]) + "\n{\"type\":\"assistant\",\"message\":{\"cont";
        let t = claude_code(&text);
        assert_eq!(
            t.user_messages(),
            ["Add a stats command.", "Two spaces of indent."]
        );
        assert_eq!(t.last_agent_message().as_deref(), Some("I'll look."));
        let all = format!("{:?}", t.entries);
        for gone in [
            "hidden",
            "secret instructions",
            "for later",
            "subagent",
            "/clear",
        ] {
            assert!(!all.contains(gone), "{gone} must be dropped");
        }
        let cmds = t.commands();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].exit, Some(101));
        assert!(t.dropped >= 5);
    }

    #[test]
    fn codex_sessions_are_read() {
        let text = lines(&[
            json!({"type":"session_meta","payload":{"id":"x"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>cwd</environment_context>"}]}}),
            json!({"type":"event_msg","timestamp":"t","payload":{"type":"user_message","message":"Fix the bug."}}),
            json!({"type":"response_item","payload":{"type":"reasoning","summary":[]}}),
            json!({"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"c1","arguments":"{\"command\":[\"bash\",\"-lc\",\"go test ./...\"]}"}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"{\"output\":\"--- FAIL: TestX\\nFAIL\",\"metadata\":{\"exit_code\":1}}"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"One test fails."}]}}),
        ]);
        let t = codex(&text);
        assert_eq!(t.user_messages(), ["Fix the bug."]);
        let cmds = t.commands();
        assert_eq!(cmds[0].command, "go test ./...");
        assert_eq!(cmds[0].exit, Some(1));
        assert!(cmds[0].output.contains("--- FAIL: TestX"));
        assert_eq!(t.last_agent_message().as_deref(), Some("One test fails."));
    }
}
