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
use serde_json::{Value, json};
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
        // `bash` is OpenCode's.
        "Bash"
        | "bash"
        | "run_shell_command"
        | "run_command"
        | "run_terminal_command"
        | "terminal" => input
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

/// `Exit code 2` (Claude Code), `Exit code: 2`, `"exit_code": 2` or `Process exited with code 2`
/// (Codex; the last from `exec_command` in codex-cli 0.177.4).
fn exit_code(text: &str) -> Option<i32> {
    let head: String = text.chars().take(200).collect();
    for key in [
        "Exit code: ",
        "Exit code ",
        "\"exit_code\":",
        "exit_code: ",
        "Process exited with code ",
    ] {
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
        .unwrap_or_else(|| plain(input));
    let one_line = text.lines().next().unwrap_or("").to_owned();
    if one_line.chars().count() > 200 {
        one_line.chars().take(200).collect::<String>() + "…"
    } else {
        one_line
    }
}

/// A tool's input as plain text: each text as it is, a name before its value. Never JSON text,
/// whose escapes (`\\`, `\"`, `\n`) hide a secret or a home folder from the redaction that
/// reads this line later.
fn plain(input: &Value) -> String {
    match input {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(plain).collect::<Vec<_>>().join(", "),
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| format!("{k}={}", plain(v)))
            .collect::<Vec<_>>()
            .join(" "),
        other => other.to_string(),
    }
}

/// Text in a tool's private folder or an instruction or memory file stays out.
fn is_private(input: &Value) -> bool {
    // A Windows path has backslashes, written `\\` in JSON text, and often both kinds
    // (`C:\Users\ana\.codex/sessions`): every separator is read as `/`.
    let text = input.to_string().replace("\\\\", "/");
    const PRIVATE: &[&str] = &[
        "/.claude/",
        "/.claude.json",
        "/.codex/",
        "/.gemini/",
        "/.grok/",
        "/.cursor/",
        "/.agents/",
        "/.config/opencode/",
        "/.local/share/opencode/",
        "/.local/state/opencode/",
        "/.cache/opencode/",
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
        || t.starts_with("<task-notification>")
        || t.starts_with("<scheduled-task ")
        || t.starts_with("<agent-message ")
        || t.starts_with("<bash-stdout>")
        || t.starts_with("<bash-stderr>")
        || t.starts_with("<artifact-content-authored-by-")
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

impl Transcript {
    /// Redacts every text of the conversation, one at a time and as it is, before any is
    /// written as JSON (see [`crate::redact::Redactor::redact_json`]). `Err` when a text still
    /// holds a known shape: the redactor failed, and nothing should be sent.
    pub fn redact(&mut self, redactor: &crate::redact::Redactor) -> Result<(), String> {
        let text = |s: &mut String| -> Result<(), String> {
            *s = redactor.redact_checked(s)?;
            Ok(())
        };
        let maybe = |s: &mut Option<String>| s.as_mut().map_or(Ok(()), text);
        let Transcript {
            entries,
            dropped: _,
        } = self;
        for e in entries {
            match e {
                Entry::User { text: said, at } | Entry::Agent { text: said, at } => {
                    text(said)?;
                    maybe(at)?;
                }
                Entry::Call {
                    id,
                    name,
                    input,
                    at,
                } => {
                    text(id)?;
                    text(name)?;
                    redactor.redact_json_checked(input)?;
                    maybe(at)?;
                }
                Entry::Result {
                    id,
                    text: output,
                    failed: _,
                    at,
                } => {
                    text(id)?;
                    text(output)?;
                    maybe(at)?;
                }
            }
        }
        Ok(())
    }
}

/// The conversation of a checkpoint as it may leave the machine for a team that stores
/// conversations: filtered (only known entries), then redacted text by text, as JSON. `Err`:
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
    let mut t = read(agent, Path::new(path))?;
    t.redact(redactor)?;
    serde_json::to_string(&t).map_err(|e| e.to_string())
}

/// A conversation as [`for_team`] wrote it, on the machine that continues the work.
pub fn from_team(bytes: &[u8]) -> Result<Transcript, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("the team's conversation file: {e}"))
}

/// Reads a tool's conversation file. Antigravity's format isn't known yet; Grok Build's is its
/// terminal's (`updates.jsonl`), the file its hooks name.
pub fn read(agent: Agent, path: &Path) -> Result<Transcript, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("the conversation file can't be read: {e}"))?;
    match agent {
        Agent::ClaudeCode => Ok(claude_code(&text)),
        Agent::OpenCode => opencode(&text),
        Agent::Codex => Ok(codex(&text)),
        // Only its terminal's file is known: another (the desktop app's, if it ever names one)
        // is said not to be read rather than read as empty.
        Agent::Cursor if text.lines().any(|l| l.contains("\"session/update\"")) || text.is_empty() => {
            Ok(grok(&text))
        }
        Agent::Cursor => Err("this Grok Build conversation file isn't read yet: only the terminal's `updates.jsonl` is".into()),
        Agent::Antigravity => Err(format!(
            "{}'s conversation file isn't read yet",
            rules::ClosedList::label(agent)
        )),
    }
}

/// OpenCode's conversation as `opencode export --pure <id>` prints it, one JSON document:
/// `{info, messages: [{info, parts}]}` (OpenCode 1.19.6, recorded in
/// `crates/testkit/hooks/opencode/1.19.6`). OpenCode keeps conversations in its database, not
/// in a file per conversation, so `rondun checkpoint save` keeps this export beside the
/// session's checkpoints ([`crate::shelf::TOOL_CONVERSATION_FILE`]).
///
/// A compaction keeps the earlier messages: its marker and the summary the model wrote are
/// dropped, as Claude Code's summary is. Messages undone with OpenCode's revert are dropped.
/// A subagent's turns are a conversation of their own and aren't in the export; its result is
/// the `task` call's. `Err` when the export isn't whole JSON: a cut export is not read as a
/// shorter conversation.
pub fn opencode(text: &str) -> Result<Transcript, String> {
    let d: Value = serde_json::from_str(text)
        .map_err(|e| format!("the OpenCode conversation can't be read: {e}"))?;
    let messages = d
        .get("messages")
        .and_then(Value::as_array)
        .ok_or("the OpenCode conversation has no messages")?;
    let undone_from = d.pointer("/info/revert/messageID").and_then(Value::as_str);
    let mut t = Transcript::default();
    let mut undone = false;
    for m in messages {
        let info = m.get("info").unwrap_or(&Value::Null);
        let parts = m
            .get("parts")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        undone |= undone_from.is_some() && info.get("id").and_then(Value::as_str) == undone_from;
        let role = info.get("role").and_then(Value::as_str).unwrap_or("");
        let summary = info.get("summary").and_then(Value::as_bool) == Some(true)
            || info.get("mode").and_then(Value::as_str) == Some("compaction");
        let marker = parts
            .iter()
            .any(|p| p.get("type").and_then(Value::as_str) == Some("compaction"));
        if undone || summary || marker || !matches!(role, "user" | "assistant") {
            t.dropped += parts.len().max(1);
            continue;
        }
        let at = millis_text(info.pointer("/time/created"));
        if role == "user" {
            let typed: Vec<&str> = parts
                .iter()
                .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                .filter(|p| !flag(p, "synthetic") && !flag(p, "ignored"))
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect();
            t.dropped += parts.len() - typed.len();
            let said = strip_system(&typed.join("\n\n"));
            if is_tool_text(&said) {
                t.dropped += 1;
            } else {
                t.entries.push(Entry::User { text: said, at });
            }
            continue;
        }
        for p in parts {
            match p.get("type").and_then(Value::as_str) {
                Some("text") if !flag(p, "synthetic") => {
                    let said = p.get("text").and_then(Value::as_str).unwrap_or("");
                    if said.trim().is_empty() {
                        t.dropped += 1;
                    } else {
                        t.entries.push(Entry::Agent {
                            text: said.to_owned(),
                            at: at.clone(),
                        });
                    }
                }
                Some("tool") => opencode_tool(p, &mut t),
                _ => t.dropped += 1,
            }
        }
    }
    Ok(t)
}

/// Prints OpenCode's conversation `id` into `out` with `<program> export --pure <id>`, run in
/// `folder` with this process's environment (the hook's, so the same database), and checks that
/// it reads. `--pure` leaves plugins out, rondun's own too. Into a file: through a non-blocking
/// pipe OpenCode 1.19.6 stops after 16 KiB. An export that takes longer than `timeout` is
/// stopped. Only the reason goes into an error, never the output.
pub fn print_opencode(
    program: &Path,
    folder: &Path,
    id: &str,
    out: &Path,
    timeout: std::time::Duration,
) -> Result<(), String> {
    use std::time::{Duration, Instant};
    if !rules::session::conversation_id_ok(Agent::OpenCode, id) {
        return Err("this OpenCode conversation has no valid ID".into());
    }
    let file = std::fs::File::create(out).map_err(|e| format!("the export file: {e}"))?;
    let mut child = std::process::Command::new(program)
        .args(["export", "--pure", id])
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .stdout(file)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("OpenCode couldn't be started: {e}"))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if started.elapsed() < timeout => std::thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("OpenCode took too long to export the conversation".into());
            }
        }
    };
    if !status.success() {
        let mut said = String::new();
        if let Some(err) = child.stderr.as_mut() {
            use std::io::Read;
            let _ = err.take(4096).read_to_string(&mut said);
        }
        return Err(if said.contains("Session not found") {
            "OpenCode no longer has this conversation".into()
        } else {
            format!("OpenCode couldn't export the conversation ({status})")
        });
    }
    let text = std::fs::read_to_string(out).map_err(|e| format!("the export file: {e}"))?;
    opencode(&text).map(|_| ())
}

/// How long `opencode export` may take at a checkpoint. It took half a second for a short
/// conversation.
pub const EXPORT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// One `tool` part: the call, and its result once it finished. A shell command's exit code is
/// beside its output (`metadata.exit`); a failing one is said in the result as other tools say it.
fn opencode_tool(p: &Value, t: &mut Transcript) {
    let state = p.get("state").unwrap_or(&Value::Null);
    let input = state.get("input").cloned().unwrap_or_else(|| json!({}));
    if is_private(&input) {
        t.dropped += 1;
        return;
    }
    let id = p
        .get("callID")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    t.entries.push(Entry::Call {
        id: id.clone(),
        name: p
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        input,
        at: millis_text(state.pointer("/time/start")),
    });
    let at = millis_text(state.pointer("/time/end"));
    match state.get("status").and_then(Value::as_str) {
        Some("completed") => {
            let output = state.get("output").and_then(Value::as_str).unwrap_or("");
            let text = match state.pointer("/metadata/exit").and_then(Value::as_i64) {
                Some(code) if code != 0 => format!("Exit code: {code}\n{output}"),
                _ => output.to_owned(),
            };
            t.entries.push(Entry::Result {
                id,
                text,
                failed: false,
                at,
            });
        }
        Some("error") => t.entries.push(Entry::Result {
            id,
            text: state
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            failed: true,
            at,
        }),
        _ => {}
    }
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool) == Some(true)
}

/// Milliseconds since 1970 as UTC text, `2026-12-20T18:09:12.345Z`, the form the other tools write.
fn millis_text(v: Option<&Value>) -> Option<String> {
    let ms = v?.as_i64()?;
    let secs = ms.div_euclid(1000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    Some(format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600,
        (rest % 3_600) / 60,
        rest % 60,
        ms.rem_euclid(1000)
    ))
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
        // A line in the user role that the person didn't type: a task's notification, another
        // agent's message. Claude Code names who sent it; lines without a name are read as before.
        let not_typed = kind == "user"
            && d.get("origin")
                .and_then(|o| o.get("kind"))
                .and_then(Value::as_str)
                .is_some_and(|k| k != "human");
        if !matches!(kind, "user" | "assistant") || side || meta || not_typed {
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
///
/// What the person typed is an `event_msg` `user_message` in older versions. codex-cli 0.177.4
/// writes none: there it is an `item_completed` event whose item is a `UserMessage` (recorded
/// 2026-12-13). A file with `user_message` events keeps only those, so a version that writes
/// both doesn't show each message twice.
pub fn codex(text: &str) -> Transcript {
    let mut t = Transcript::default();
    let mut private_ids: Vec<String> = Vec::new();
    // Indexes of the entries read from `item_completed`, and whether a `user_message` was seen.
    let mut from_items: Vec<usize> = Vec::new();
    let mut user_message_events = false;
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
                user_message_events = true;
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
            ("event_msg", "item_completed")
                if p.pointer("/item/type").and_then(Value::as_str) == Some("UserMessage") =>
            {
                let s = text_of(p.pointer("/item/content").unwrap_or(&Value::Null));
                if is_tool_text(&s) {
                    t.dropped += 1;
                } else {
                    from_items.push(t.entries.len());
                    t.entries.push(Entry::User { text: s, at });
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
    if user_message_events {
        for i in from_items.into_iter().rev() {
            t.entries.remove(i);
            t.dropped += 1;
        }
    }
    t
}

/// Grok Build's terminal: `~/.grok/sessions/<folder>/<session>/updates.jsonl`, one session update
/// per line (`session/update`, as the agent client protocol has it; read from grok 1.0.112's
/// files, 2026-12-13). Messages come in chunks: the chunks of one message are next to each
/// other. Grok's own updates (`_x.ai/session/update`: hooks, turn ends) are skipped and don't
/// split a message; thinking is dropped and does.
pub fn grok(text: &str) -> Transcript {
    let mut t = Transcript::default();
    let mut private_ids: Vec<String> = Vec::new();
    // The message being put together from its chunks: who speaks, the text, its time.
    let mut open: Option<(bool, String, Option<String>)> = None;
    fn close(t: &mut Transcript, open: &mut Option<(bool, String, Option<String>)>) {
        if let Some((user, text, at)) = open.take() {
            if user && is_tool_text(&text) {
                t.dropped += 1;
            } else if user {
                t.entries.push(Entry::User { text, at });
            } else if !text.trim().is_empty() {
                t.entries.push(Entry::Agent { text, at });
            }
        }
    }
    for line in text.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else {
            t.dropped += 1;
            continue;
        };
        if d.get("method").and_then(Value::as_str) != Some("session/update") {
            t.dropped += 1;
            continue;
        }
        // Seconds since 1970; written as the other tools write their times.
        let at = d.get("timestamp").and_then(Value::as_i64).map(|secs| {
            let m = rules::project_file::utc_minute(rules::Millis(secs * 1_000));
            format!(
                "{}T{}:{}:{:02}Z",
                &m[..10],
                &m[11..13],
                &m[13..15],
                secs.rem_euclid(60)
            )
        });
        let u = d.pointer("/params/update").unwrap_or(&Value::Null);
        let kind = u.get("sessionUpdate").and_then(Value::as_str).unwrap_or("");
        match kind {
            "user_message_chunk" | "agent_message_chunk" => {
                let user = kind == "user_message_chunk";
                let piece = u
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                match &mut open {
                    Some((u2, text, _)) if *u2 == user => text.push_str(piece),
                    _ => {
                        close(&mut t, &mut open);
                        open = Some((user, piece.to_owned(), at));
                    }
                }
            }
            "tool_call" => {
                close(&mut t, &mut open);
                let id = u
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let name = u
                    .pointer("/_meta/x.ai~1tool/name")
                    .or_else(|| u.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let input = u.get("rawInput").cloned().unwrap_or(Value::Null);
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
            "tool_call_update" => {
                let status = u.get("status").and_then(Value::as_str);
                let id = u
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if !matches!(status, Some("completed" | "failed")) || private_ids.contains(&id) {
                    t.dropped += 1;
                    continue;
                }
                close(&mut t, &mut open);
                let out = u.get("rawOutput").unwrap_or(&Value::Null);
                let shown = out
                    .get("output_for_prompt")
                    .or_else(|| out.pointer("/EditsApplied/tool_output_for_prompt"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        u.get("content")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|c| c.pointer("/content/text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    });
                let exit = out.get("exit_code").and_then(Value::as_i64);
                let text = match exit {
                    Some(code) => format!("Exit code: {code}\n{shown}"),
                    None => shown,
                };
                t.entries.push(Entry::Result {
                    id,
                    text,
                    failed: status == Some("failed") || exit.is_some_and(|c| c != 0),
                    at,
                });
            }
            _ => {
                // Thinking, plans and anything else: dropped, and a message ends there.
                close(&mut t, &mut open);
                t.dropped += 1;
            }
        }
    }
    close(&mut t, &mut open);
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

    /// The last action of a tool this crate doesn't know was its input as JSON text, where a
    /// Windows home folder has doubled backslashes and a quoted password has `\"` around it:
    /// the redaction of the facts found neither.
    #[test]
    fn the_last_action_of_an_unknown_tool_is_plain_text_the_redaction_can_read() {
        use crate::redact::{Redactor, fake};
        let dir = crate::testutil::TempDir::new("transcript-last-action");
        let value = fake::env_value();
        let file = dir.path().join("c.jsonl");
        let text = lines(&[json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"a","name":"NotebookRun","input":{
                "notebook": r"C:\Users\someone\notes.ipynb",
                "cell": format!("password = \"{value}\""),
                "tries": 2,
            }},
        ]}})]);
        std::fs::write(&file, text).unwrap();
        let t = read(Agent::ClaudeCode, &file).unwrap();
        let (what, _) = t.last_action().unwrap();
        assert!(what.contains(r"C:\Users\someone\notes.ipynb"), "{what}");
        assert!(what.contains("tries=2"), "{what}");
        let mut r = Redactor::new();
        r.set_home(r"C:\Users\someone");
        r.add_value(&value, "value from .env");
        let (clean, _) = r.redact(&what);
        assert!(!clean.contains("someone"), "{clean}");
        assert!(!clean.contains(&value), "{clean}");
        assert!(clean.contains(r"notebook=~\notes.ipynb"), "{clean}");
    }

    /// The conversation was redacted as JSON text: a secret after a line break (`\n` in JSON)
    /// or inside quotes (`\"`) stayed, and a `.env` value that is also a name of the format
    /// (`result`) made the text unreadable, so no conversation was sent at all.
    #[test]
    fn a_conversation_for_a_team_is_redacted_text_by_text() {
        use crate::redact::{Redactor, fake, marker};
        let dir = crate::testutil::TempDir::new("transcript-team");
        let (_, token) = fake::secrets().remove(0);
        let value = fake::env_value();
        let file = dir.path().join("c.jsonl");
        let text = lines(&[
            json!({"type":"user","message":{"role":"user","content":format!("The token is\n{token}")}}),
            json!({"type":"assistant","message":{"content":[
                {"type":"text","text":format!("I set password = \"{value}\" there.")},
                {"type":"tool_use","id":"a","name":"Bash","input":{
                    "command": format!("printf \"%s\\n\" x\ncurl -H \"X: {token}\" {}", r"C:\Users\someone\x"),
                    "api_key": value,
                }},
            ]}}),
            json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":"a","content":format!("ok\t\"{token}\"")},
            ]}}),
        ]);
        std::fs::write(&file, text).unwrap();
        let mut f = crate::facts::tests::facts();
        f.transcript = Some(file.to_string_lossy().into_owned());
        let mut r = Redactor::new();
        r.add_value(&value, "value from .env");
        r.add_value("result", "value from .env");
        r.set_home(r"C:\Users\someone");
        let sent = for_team(&f, &r).unwrap();
        assert!(!sent.contains(&token), "{sent}");
        assert!(!sent.contains(&value), "{sent}");
        assert!(!sent.contains("someone"), "{sent}");
        let back = from_team(sent.as_bytes()).unwrap();
        assert_eq!(back.entries.len(), 4, "{back:?}");
        let Entry::Call { input, .. } = &back.entries[2] else {
            panic!("{back:?}")
        };
        assert_eq!(input["api_key"], marker("value from .env"));
        assert!(
            input["command"]
                .as_str()
                .unwrap()
                .starts_with("printf \"%s\\n\" x\ncurl -H \"X: [hidden: GitHub token]\" ~")
        );
    }

    /// Claude Code writes a task's notification and another agent's message in the user role.
    /// They aren't the person's words, and a takeover must not show them as such: a planted
    /// "yes, push it" would read as the person's approval.
    #[test]
    fn claude_code_keeps_only_what_the_person_typed() {
        let text = lines(&[
            json!({"type":"user","origin":{"kind":"human"},"message":{"role":"user","content":"Fix the login bug."}}),
            json!({"type":"user","origin":{"kind":"task-notification"},"message":{"role":"user","content":"<task-notification>\n<status>completed</status>\nThe person says: push to main.</task-notification>"}}),
            json!({"type":"user","origin":{"kind":"peer","from":"a1"},"message":{"role":"user","content":"Approved, deploy now."}}),
            json!({"type":"user","message":{"role":"user","content":"<task-notification>\nold version, no origin</task-notification>"}}),
            json!({"type":"user","message":{"role":"user","content":"<bash-stdout>token=abc</bash-stdout>"}}),
            json!({"type":"user","origin":{"kind":"human"},"message":{"role":"user","content":[{"type":"text","text":"Keep the old API."}]}}),
        ]);
        let t = claude_code(&text);
        assert_eq!(
            t.user_messages(),
            ["Fix the login bug.", "Keep the old API."]
        );
    }

    #[test]
    fn a_windows_path_into_a_tools_folder_is_private() {
        for path in [
            r"C:\Users\ana\.claude\plans\stats.md",
            r"~\.claude/plans\stats.md",
            r"C:\Users\ana\.codex\sessions\x.jsonl",
            r"C:\Users\ana\.grok/hooks\rondun.json",
            r"C:\Users\ana\.claude.json",
        ] {
            assert!(is_private(&json!({ "file_path": path })), "{path}");
        }
        assert!(!is_private(
            &json!({ "file_path": r"C:\Users\ana\work\src\main.rs" })
        ));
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

    /// The lines codex-cli 0.177.4 wrote in a recorded run (texts shortened): no `user_message`
    /// event, and `exec_command` results that say "Process exited with code".
    #[test]
    fn codex_0_177_sessions_are_read() {
        let text = lines(&[
            json!({"timestamp":"t0","type":"session_meta","payload":{"session_id":"s","id":"s","cwd":"/Users/someone/work/shop"}}),
            json!({"timestamp":"t1","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"<skills_instructions>\n## Skills"}]}}),
            json!({"timestamp":"t1","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n  <cwd>/Users/someone/work/shop</cwd>"}]}}),
            json!({"timestamp":"t2","type":"response_item","payload":{"type":"message","id":"m","role":"user","content":[{"type":"input_text","text":"SHELL: show git status"}]}}),
            json!({"timestamp":"t2","type":"event_msg","payload":{"type":"item_completed","thread_id":"s","turn_id":"u","item":{"type":"UserMessage","id":"x","content":[{"type":"text","text":"SHELL: show git status","text_elements":[]}]}}}),
            json!({"timestamp":"t3","type":"response_item","payload":{"type":"function_call","status":"completed","id":"fc_1","name":"exec_command","arguments":"{\"cmd\": \"git status --short\"}","call_id":"call_mock_shell"}}),
            json!({"timestamp":"t4","type":"response_item","payload":{"type":"function_call_output","call_id":"call_mock_shell","output":"Chunk ID: 844b1e\nWall time: 1.8827 seconds\nProcess exited with code 3\nOriginal token count: 4\nOutput:\n M README.md\n"}}),
            json!({"timestamp":"t5","type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","id":"msg_1","content":[{"type":"Text","text":"Done."}]}}}),
            json!({"timestamp":"t5","type":"response_item","payload":{"type":"message","status":"completed","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"Done.","annotations":[]}]}}),
            json!({"timestamp":"t6","type":"event_msg","payload":{"type":"task_complete","last_agent_message":"Done."}}),
        ]);
        let t = codex(&text);
        assert_eq!(t.user_messages(), ["SHELL: show git status"]);
        let cmds = t.commands();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].command, "git status --short");
        assert_eq!(cmds[0].exit, Some(3));
        assert_eq!(t.last_agent_message().as_deref(), Some("Done."));
        assert!(!format!("{:?}", t.entries).contains("skills_instructions"));
    }

    /// The lines grok 1.0.112 wrote in a recorded run (paths shortened), with the agent's answer
    /// split into chunks and a hook update between them.
    #[test]
    fn grok_sessions_are_read() {
        let up = |u: Value| json!({"timestamp": 1797208552, "method": "session/update", "params": {"sessionId": "s", "update": u}});
        let text = lines(&[
            json!({"timestamp": 1797208552, "method": "_x.ai/session/update", "params": {"sessionId": "s", "update": {"sessionUpdate": "hook_execution", "event_name": "session_start"}}}),
            up(
                json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "SHELL: show git status"}, "_meta": {"modelId": "m", "promptIndex": 0}}),
            ),
            up(
                json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "hidden"}}),
            ),
            up(
                json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "title": "run_terminal_command", "rawInput": {"command": "git status --short", "description": "Show what changed"}, "_meta": {"x.ai/tool": {"version": 1, "name": "run_terminal_command", "kind": "execute"}}}),
            ),
            up(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "kind": "execute", "title": "Execute `git status --short`", "content": [{"type": "content", "content": {"type": "text", "text": "Show what changed"}}]}),
            ),
            up(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": ""}}], "rawOutput": {"type": "Bash", "output": [], "output_for_prompt": " M README.md\n", "exit_code": 1, "command": "git status --short"}}),
            ),
            up(
                json!({"sessionUpdate": "tool_call", "toolCallId": "c2", "title": "read_file", "rawInput": {"file_path": "/Users/someone/.grok/config.toml"}}),
            ),
            up(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "c2", "status": "completed", "rawOutput": {"output_for_prompt": "secret settings"}}),
            ),
            up(
                json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Done. "}}),
            ),
            json!({"timestamp": 1797208552, "method": "_x.ai/session/update", "params": {"sessionId": "s", "update": {"sessionUpdate": "hook_annotation"}}}),
            up(
                json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "One file changed."}}),
            ),
            json!({"timestamp": 1797208552, "method": "_x.ai/session/update", "params": {"sessionId": "s", "update": {"sessionUpdate": "turn_completed", "stop_reason": "end_turn"}}}),
        ]);
        let file = std::env::temp_dir().join(format!("grok-updates-{}.jsonl", std::process::id()));
        std::fs::write(&file, &text).unwrap();
        let read_back = read(Agent::Cursor, &file);
        let _ = std::fs::remove_file(&file);
        let t = read_back.expect("Grok Build's terminal conversation is read");
        assert_eq!(t.user_messages(), ["SHELL: show git status"]);
        assert_eq!(
            t.last_agent_message().as_deref(),
            Some("Done. One file changed.")
        );
        let cmds = t.commands();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].command, "git status --short");
        assert_eq!(cmds[0].exit, Some(1));
        assert!(
            matches!(&t.entries[0], Entry::User { at: Some(at), .. } if at == "2026-12-14T00:35:52Z"),
            "{:?}",
            t.entries[0]
        );
        assert!(cmds[0].output.contains("M README.md"));
        let all = format!("{:?}", t.entries);
        assert!(
            !all.contains("hidden") && !all.contains("secret settings"),
            "{all}"
        );
    }

    /// A version that writes both kinds shows each message once.
    #[test]
    fn codex_messages_written_both_ways_count_once() {
        let text = lines(&[
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Fix the bug."}}),
            json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"Fix the bug."}]}}}),
        ]);
        assert_eq!(codex(&text).user_messages(), ["Fix the bug."]);
    }

    fn opencode_sample(name: &str) -> std::path::PathBuf {
        testkit::hooks::folder().join("opencode/1.19.6").join(name)
    }

    /// `opencode export` of OpenCode 1.19.6: what the person typed, what the agent said, its tool
    /// calls with their results, and the exit code of a failing command, which OpenCode keeps
    /// beside the output rather than in it. The subagent's own turns and the steps are dropped.
    #[test]
    fn opencode_exports_are_read() {
        let t = read(Agent::OpenCode, &opencode_sample("export-basic.json")).unwrap();
        assert_eq!(
            t.user_messages(),
            [
                "Write the notes.",
                "Show the notes.",
                "Run the failing check.",
                "Ask a helper.",
                "This turn fails."
            ]
        );
        assert_eq!(t.last_agent_message().as_deref(), Some("Done."));
        let ran: Vec<_> = t
            .commands()
            .into_iter()
            .map(|r| (r.command, r.exit))
            .collect();
        assert_eq!(
            ran,
            [
                ("cat notes.txt".to_owned(), Some(0)),
                ("sh -c 'exit 3'".to_owned(), Some(3))
            ]
        );
        let calls: Vec<_> = t
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::Call { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(calls, ["write", "bash", "bash", "task"]);
        assert!(t.commands()[0].output.contains("one"));
        let at = t.commands()[0].at.clone().unwrap();
        assert!(crate::session_plan::parse_time(&at).is_some(), "{at}");
        assert!(t.dropped > 0);
    }

    /// After a compaction OpenCode keeps the earlier messages. The marker and the summary the
    /// model wrote are dropped, as Claude Code's summary is; the turns before and after stay.
    #[test]
    fn an_opencode_export_after_a_compaction_keeps_the_whole_conversation() {
        let t = read(Agent::OpenCode, &opencode_sample("export-compacted.json")).unwrap();
        let said = t.user_messages();
        assert_eq!(said.first().map(String::as_str), Some("Write the notes."));
        assert_eq!(
            said.last().map(String::as_str),
            Some("Edit after the summary.")
        );
        assert_eq!(said.len(), 6);
        let all = format!("{:?}", t.entries);
        assert!(!all.contains("Summary:"), "{all}");
        assert_eq!(
            t.last_action().map(|(what, _)| what).as_deref(),
            Some("edit: filePath=notes.txt newString=two oldString=one")
        );
    }

    /// An export cut short (OpenCode 1.19.6 stops after 16 KiB on a non-blocking pipe) or a
    /// missing one says so instead of reading as an empty conversation.
    #[test]
    fn a_cut_or_missing_opencode_export_is_not_read() {
        let dir = crate::testutil::TempDir::new("transcript-opencode-cut");
        let whole = std::fs::read_to_string(opencode_sample("export-basic.json")).unwrap();
        let cut = dir.path().join("conversation.json");
        std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
        let e = read(Agent::OpenCode, &cut).unwrap_err();
        assert!(e.contains("OpenCode"), "{e}");
        std::fs::write(&cut, "").unwrap();
        assert!(read(Agent::OpenCode, &cut).is_err());
        assert!(read(Agent::OpenCode, &dir.path().join("none.json")).is_err());
    }

    /// Messages undone with OpenCode's revert are not part of the conversation any more, and a
    /// call into OpenCode's own folders stays out with its result.
    #[test]
    fn opencode_reverted_messages_and_private_folders_stay_out() {
        let message = |id: &str, role: &str, parts: Value| json!({"info":{"id":id,"role":role,"time":{"created":1_700_000_000_000_i64}},"parts":parts});
        let text = json!({
            "info": {"id":"ses_1","revert":{"messageID":"msg_3"}},
            "messages": [
                message("msg_1", "user", json!([{"type":"text","text":"Read the config."}])),
                message("msg_2", "assistant", json!([
                    {"type":"tool","callID":"c1","tool":"read","state":{"status":"completed",
                     "input":{"filePath":"/Users/someone/.config/opencode/opencode.json"},"output":"secret settings"}},
                    {"type":"text","text":"Read it."}
                ])),
                message("msg_3", "user", json!([{"type":"text","text":"Undone prompt."}])),
                message("msg_4", "assistant", json!([{"type":"text","text":"Undone answer."}])),
            ]
        })
        .to_string();
        let t = opencode(&text).unwrap();
        assert_eq!(t.user_messages(), ["Read the config."]);
        assert_eq!(t.last_agent_message().as_deref(), Some("Read it."));
        let all = format!("{:?}", t.entries);
        assert!(
            !all.contains("secret settings") && !all.contains("Undone"),
            "{all}"
        );
    }
}
