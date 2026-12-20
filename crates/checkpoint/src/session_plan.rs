//! The plan of a session: what the agent planned (Claude Code's plan mode) and its list of steps
//! (Claude Code's task list, an older `TodoWrite`, Codex's `update_plan`), read from the tool's
//! own conversation file, and written as `plan.md` (plan 07, section 7).
//!
//! **The one narrow exception to "a tool's private folder stays private".** [`capture`] reads the
//! conversation file itself, before [`crate::transcript`]'s privacy filter, which it doesn't
//! change. From a call named exactly `ExitPlanMode` it takes only the string field `plan`. And it
//! may read one file: the `planFilePath` an `ExitPlanMode` call or a `plan_mode` attachment of
//! this conversation names, and only when, after resolving links and `..`, its folder is exactly
//! `<home>/.claude/plans`, its name ends with `.md`, it is a regular file and not a link, and it
//! is at most 256 KiB ([`plan_file`]). Nothing else under any tool's private folder is read. The
//! plan travels only as `plan.md`; the conversation that travels still has no `ExitPlanMode`
//! call.
//!
//! OpenCode's plan is read from its export, which rondun prints at each checkpoint
//! ([`crate::shelf::TOOL_CONVERSATION_FILE`]): the newest answer of its plan agent, approved
//! once the person sends a message with another agent (such as build), and the newest
//! `todowrite` list. OpenCode's experimental plan mode (a plan file and `plan_exit`) isn't read.
//!
//! Tools not read here (Grok Build, Antigravity): their agents are told to save their plan as a
//! project file themselves.

use crate::facts::ItemRef;
use crate::redact::Redactor;
use rules::project_file::{PLAN_MAX_BYTES, PlanStep};
use rules::session::Agent;
use rules::{ClosedList, Millis};
use serde_json::Value;
use std::fmt::Write as _;
use std::path::Path;

/// The checkpoint file that holds the plan.
pub use crate::shelf::PLAN_FILE;

/// The most a plan file under `<home>/.claude/plans` may be to be read.
pub const PLAN_FILE_MAX_BYTES: u64 = 256 * 1024;

/// A session's plan, as read from its tool's conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionPlan {
    /// The plan as the agent wrote it, in Markdown.
    pub text: Option<PlanText>,
    pub steps: Vec<Step>,
    /// When the plan or its steps last changed, as the conversation (or the plan file) says.
    /// `plan.md`'s header shows it, so the same plan gives the same text at every checkpoint.
    pub changed_at: Option<Millis>,
}

/// The plan's text, and whether the person approved it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanText {
    pub markdown: String,
    /// `Some(true)`: approved. `Some(false)`: refused. `None`: not yet shown to the person.
    pub approved: Option<bool>,
    /// When the agent wrote it, when the conversation or the file says.
    pub at: Option<Millis>,
}

/// One step of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub text: String,
    pub status: PlanStep,
}

/// What [`render`] puts at the top of `plan.md`.
#[derive(Clone, Copy, Debug)]
pub struct Header<'a> {
    /// The session's handle, as people see it.
    pub session: &'a str,
    pub agent: Agent,
    pub item: Option<&'a ItemRef>,
    /// When the plan last changed ([`SessionPlan::changed_at`]); else when it is saved.
    pub at: Millis,
}

/// Reads the plan from a tool's conversation file. `home`: the person's home folder. `None`
/// when the session has no plan, the file can't be read, or the tool's plans aren't read yet.
pub fn capture(agent: Agent, transcript: &Path, home: &Path) -> Option<SessionPlan> {
    let text = std::fs::read_to_string(transcript).ok()?;
    let plan = match agent {
        Agent::ClaudeCode => claude_code(&text, home),
        Agent::Codex => codex(&text),
        Agent::OpenCode => opencode(&text),
        Agent::Antigravity | Agent::Cursor => return None,
    };
    (plan.text.is_some() || !plan.steps.is_empty()).then_some(plan)
}

/// A status word of any of the tools (`rules::project_file::PlanStep::from_tool`); a word no
/// tool is known to use reads as to do.
fn step_status(word: &str) -> PlanStep {
    PlanStep::from_tool(word).unwrap_or(PlanStep::Pending)
}

/// A step's text on one line.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The newest `ExitPlanMode` call, and what came back.
struct ExitCall {
    id: String,
    plan: Option<String>,
    at: Option<Millis>,
    approved: Option<bool>,
}

/// Claude Code's conversation file: plan mode, the task list, or an older `TodoWrite`.
fn claude_code(text: &str, home: &Path) -> SessionPlan {
    let mut exit: Option<ExitCall> = None;
    // The newest `planFilePath` this conversation names.
    let mut plan_path: Option<String> = None;
    // The task list: `(task id, step)`, in the order they were made.
    let mut tasks: Vec<(String, Step)> = Vec::new();
    // `TaskCreate` calls waiting for the result that gives their task's id.
    let mut creating: Vec<(String, String)> = Vec::new();
    let mut todos: Option<Vec<Step>> = None;
    // When the steps last changed.
    let mut steps_at: Option<Millis> = None;
    for line in text.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if d.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let at = d
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_time);
        match d.get("type").and_then(Value::as_str) {
            Some("attachment") => {
                let a = d.get("attachment").unwrap_or(&Value::Null);
                if a.get("type").and_then(Value::as_str) == Some("plan_mode")
                    && let Some(p) = a.get("planFilePath").and_then(Value::as_str)
                {
                    plan_path = Some(p.to_owned());
                }
            }
            Some("assistant") => {
                let Some(Value::Array(blocks)) = d.pointer("/message/content") else {
                    continue;
                };
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) != Some("tool_use") {
                        continue;
                    }
                    let id = b.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                    let input = b.get("input").unwrap_or(&Value::Null);
                    match b.get("name").and_then(Value::as_str) {
                        Some("ExitPlanMode") => {
                            // Only the string field `plan`, and the path of the one file that
                            // may be read. Nothing else of the call.
                            if let Some(p) = input.get("planFilePath").and_then(Value::as_str) {
                                plan_path = Some(p.to_owned());
                            }
                            exit = Some(ExitCall {
                                id,
                                plan: input.get("plan").and_then(Value::as_str).map(str::to_owned),
                                at,
                                approved: None,
                            });
                        }
                        Some("TaskCreate") => {
                            let subject =
                                input.get("subject").and_then(Value::as_str).unwrap_or("");
                            creating.push((id, one_line(subject)));
                        }
                        Some("TaskUpdate") => {
                            let task = match input.get("taskId") {
                                Some(Value::String(s)) => s.clone(),
                                Some(Value::Number(n)) => n.to_string(),
                                _ => continue,
                            };
                            if let Some((_, step)) = tasks.iter_mut().find(|(t, _)| *t == task) {
                                steps_at = steps_at.max(at);
                                if let Some(s) = input.get("status").and_then(Value::as_str) {
                                    step.status = step_status(s);
                                }
                                if let Some(s) = input.get("subject").and_then(Value::as_str) {
                                    step.text = one_line(s);
                                }
                            }
                        }
                        Some("TodoWrite") => {
                            let list = input
                                .get("todos")
                                .and_then(Value::as_array)
                                .map(|l| {
                                    l.iter()
                                        .map(|t| Step {
                                            text: one_line(
                                                t.get("content")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or(""),
                                            ),
                                            status: step_status(
                                                t.get("status")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or(""),
                                            ),
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            todos = Some(list);
                            steps_at = steps_at.max(at);
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                let Some(Value::Array(blocks)) = d.pointer("/message/content") else {
                    continue;
                };
                let results: Vec<&Value> = blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                    .collect();
                for b in &results {
                    let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                    let failed = b.get("is_error").and_then(Value::as_bool) == Some(true);
                    if let Some(e) = exit.as_mut().filter(|e| e.id == id) {
                        // Only whether the person approved; the result's text goes nowhere.
                        let text = text_of(b.get("content").unwrap_or(&Value::Null));
                        e.approved = if failed {
                            Some(false)
                        } else if text.trim_start().starts_with("User has approved your plan") {
                            Some(true)
                        } else {
                            e.approved
                        };
                    }
                    if let Some(i) = creating.iter().position(|(c, _)| c == id) {
                        let (_, subject) = creating.remove(i);
                        if failed {
                            continue;
                        }
                        let from_result = (results.len() == 1)
                            .then(|| d.pointer("/toolUseResult/task/id"))
                            .flatten()
                            .and_then(|v| match v {
                                Value::String(s) => Some(s.clone()),
                                Value::Number(n) => Some(n.to_string()),
                                _ => None,
                            });
                        let task = from_result.or_else(|| {
                            task_number(&text_of(b.get("content").unwrap_or(&Value::Null)))
                        });
                        if let Some(task) = task {
                            steps_at = steps_at.max(at);
                            tasks.push((
                                task,
                                Step {
                                    text: subject,
                                    status: PlanStep::Pending,
                                },
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let steps = if tasks.is_empty() {
        todos.unwrap_or_default()
    } else {
        tasks.into_iter().map(|(_, s)| s).collect()
    };
    let from_call = exit.as_ref().and_then(|e| {
        e.plan
            .as_ref()
            .filter(|p| !p.trim().is_empty())
            .map(|p| PlanText {
                markdown: p.clone(),
                approved: e.approved,
                at: e.at,
            })
    });
    let from_file = plan_path
        .as_deref()
        .and_then(|p| plan_file(Path::new(p), home));
    let text = match (from_call, from_file) {
        (Some(call), Some((file, modified))) => {
            // The newer one is the plan. The same text is the call's, with its answer.
            let newer = match (modified, call.at) {
                (Some(m), Some(c)) => m > c,
                _ => false,
            };
            if newer && file.trim() != call.markdown.trim() {
                Some(PlanText {
                    markdown: file,
                    approved: None,
                    at: modified,
                })
            } else {
                Some(call)
            }
        }
        (Some(call), None) => Some(call),
        (None, Some((file, modified))) => Some(PlanText {
            markdown: file,
            approved: None,
            at: modified,
        }),
        (None, None) => None,
    };
    let text = text.filter(|t| !t.markdown.trim().is_empty());
    SessionPlan {
        changed_at: text.as_ref().and_then(|t| t.at).max(steps_at),
        text,
        steps,
    }
}

/// `Task #3 created successfully: …` gives `3`.
fn task_number(text: &str) -> Option<String> {
    let rest = text.trim_start().strip_prefix("Task #")?;
    let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!n.is_empty()).then_some(n)
}

/// The one file of a tool's private folder that may be read: a plan in `<home>/.claude/plans`.
/// Its text and when it was last changed; `None` when any condition fails (module comment).
pub fn plan_file(path: &Path, home: &Path) -> Option<(String, Option<Millis>)> {
    if !path.is_absolute() {
        return None;
    }
    if path.extension().and_then(|e| e.to_str()) != Some("md") {
        return None;
    }
    // The name itself must not be a link, even to another plan.
    let own = std::fs::symlink_metadata(path).ok()?;
    if !own.file_type().is_file() {
        return None;
    }
    let plans = home.join(".claude").join("plans").canonicalize().ok()?;
    let real = path.canonicalize().ok()?;
    if real.parent()? != plans || real.extension().and_then(|e| e.to_str()) != Some("md") {
        return None;
    }
    let file = std::fs::File::open(&real).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > PLAN_FILE_MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    use std::io::Read as _;
    file.take(PLAN_FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > PLAN_FILE_MAX_BYTES {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| Millis(d.as_millis() as i64));
    Some((text, modified))
}

/// Codex's session file: the newest `update_plan` call is the whole list.
fn codex(text: &str) -> SessionPlan {
    let mut steps: Option<Vec<Step>> = None;
    let mut changed_at = None;
    for line in text.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let p = d.get("payload").unwrap_or(&Value::Null);
        if d.get("type").and_then(Value::as_str) != Some("response_item")
            || p.get("type").and_then(Value::as_str) != Some("function_call")
            || p.get("name").and_then(Value::as_str) != Some("update_plan")
        {
            continue;
        }
        let args = match p.get("arguments") {
            Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
            Some(v) => v.clone(),
            None => Value::Null,
        };
        let Some(list) = args.get("plan").and_then(Value::as_array) else {
            continue;
        };
        changed_at = d
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_time);
        steps = Some(
            list.iter()
                .map(|s| Step {
                    text: one_line(s.get("step").and_then(Value::as_str).unwrap_or("")),
                    status: step_status(s.get("status").and_then(Value::as_str).unwrap_or("")),
                })
                .collect(),
        );
    }
    SessionPlan {
        text: None,
        steps: steps.unwrap_or_default(),
        changed_at,
    }
}

/// OpenCode's export (`opencode export`): the plan agent's newest answer, approved when the
/// person then writes with another agent, and the newest `todowrite` list. Messages from a revert
/// on are left out, as OpenCode shows them.
fn opencode(text: &str) -> SessionPlan {
    let mut plan = SessionPlan {
        text: None,
        steps: Vec::new(),
        changed_at: None,
    };
    let Ok(export) = serde_json::from_str::<Value>(text) else {
        return plan;
    };
    let reverted = export["info"]["revert"]["messageID"].as_str();
    let millis = |v: &Value| v.as_i64().map(Millis);
    let mut steps_at = None;
    for m in export["messages"].as_array().into_iter().flatten() {
        let info = &m["info"];
        if reverted.is_some() && info["id"].as_str() == reverted {
            break;
        }
        let parts = m["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
        let compaction = info["summary"] == true || parts.iter().any(|p| p["type"] == "compaction");
        if compaction {
            continue;
        }
        let in_plan = info["agent"] == "plan";
        match info["role"].as_str() {
            // Leaving plan mode is the person's go-ahead for the plan they saw.
            Some("user") if !in_plan => {
                if let Some(t) = plan.text.as_mut() {
                    t.approved.get_or_insert(true);
                }
            }
            Some("assistant") => {
                for p in parts.iter().filter(|p| p["tool"] == "todowrite") {
                    let Some(list) = p["state"]["input"]["todos"].as_array() else {
                        continue;
                    };
                    plan.steps = list
                        .iter()
                        .map(|t| Step {
                            text: one_line(t["content"].as_str().unwrap_or("")),
                            status: step_status(t["status"].as_str().unwrap_or("")),
                        })
                        .collect();
                    steps_at = millis(&p["state"]["time"]["start"]);
                }
                let said: Vec<&str> = parts
                    .iter()
                    .filter(|p| p["type"] == "text" && p["synthetic"] != true)
                    .filter_map(|p| p["text"].as_str())
                    .filter(|t| !t.trim().is_empty())
                    .collect();
                if in_plan && !said.is_empty() {
                    plan.text = Some(PlanText {
                        markdown: said.join("\n\n"),
                        approved: None,
                        at: millis(&info["time"]["completed"]).or(millis(&info["time"]["created"])),
                    });
                }
            }
            _ => {}
        }
    }
    plan.changed_at = plan.text.as_ref().and_then(|t| t.at).max(steps_at);
    plan
}

/// The text of `plan.md` for a session, from its tool's conversation: [`capture`], then
/// [`render`] with the time the plan last changed (else `now`), so a plan that didn't change
/// gives the same text at every checkpoint. `None`: no plan.
pub fn plan_md(
    agent: Agent,
    transcript: &Path,
    home: &Path,
    session: &str,
    item: Option<&ItemRef>,
    now: Millis,
    redactor: &Redactor,
) -> Option<String> {
    let plan = capture(agent, transcript, home)?;
    let handle = rules::session::handle(session);
    Some(render(
        &plan,
        &Header {
            session: &handle,
            agent,
            item,
            at: plan.changed_at.unwrap_or(now),
        },
        redactor,
    ))
}

/// The text of `plan.md`: redacted, at most `PLAN_MAX_BYTES`, cut at a line end when longer.
/// If the redactor fails, the plan's text and steps are left out and the file says so.
pub fn render(plan: &SessionPlan, header: &Header<'_>, redactor: &Redactor) -> String {
    let mut top = String::from("# Plan\n\n");
    let _ = write!(top, "Session {}, {}.", header.session, header.agent.label());
    if let Some(item) = header.item {
        let num = item.number.map(|n| format!(" #{n}")).unwrap_or_default();
        match &item.title {
            Some(t) => {
                let _ = write!(top, " Item{num} \"{t}\".");
            }
            None if num.is_empty() => {
                let _ = write!(top, " Item {}.", item.id);
            }
            None => {
                let _ = write!(top, " Item{num}.");
            }
        }
    }
    let _ = writeln!(top, " Last changed {} UTC.\n", utc_minute(header.at));
    let mut body = String::new();
    if let Some(t) = &plan.text {
        let state = match t.approved {
            Some(true) => "approved by the person",
            Some(false) => "not approved",
            None => "not yet shown to the person",
        };
        let _ = writeln!(body, "## Plan ({state})\n");
        body.push_str(t.markdown.trim_end());
        body.push_str("\n\n");
    }
    if !plan.steps.is_empty() {
        body.push_str("## Steps\n\n");
        for s in &plan.steps {
            let line = match s.status {
                PlanStep::Done => format!("- [x] {}", s.text),
                PlanStep::InProgress => format!("- [ ] (doing) {}", s.text),
                PlanStep::Dropped => format!("- [-] (dropped) {}", s.text),
                PlanStep::Pending => format!("- [ ] {}", s.text),
            };
            body.push_str(&line);
            body.push('\n');
        }
    }
    let text = match redactor.redact_checked(&format!("{top}{body}")) {
        Ok(t) => t,
        Err(why) => {
            let (top, _) = redactor.redact(&top);
            format!("{top}The plan wasn't saved: hiding its secrets failed ({why}).\n")
        }
    };
    cut(&text, PLAN_MAX_BYTES)
}

/// `text` when it fits in `max` bytes; else its first lines and a last line that says so.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    const NOTE: &str = "\n(Cut here: the plan is longer than 256 KiB.)\n";
    let room = max.saturating_sub(NOTE.len());
    let mut end = room;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let end = text[..end].rfind('\n').map(|i| i + 1).unwrap_or(0);
    format!("{}{NOTE}", &text[..end])
}

/// A civil date to days since 1970-01-01 (Howard Hinnant's algorithm), for [`parse_time`].
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `2026-12-13 15:02`, in UTC: `rules::project_file::utc_minute` with a colon.
pub fn utc_minute(at: Millis) -> String {
    let s = rules::project_file::utc_minute(at);
    match s.split_at_checked(s.len().saturating_sub(2)) {
        Some((head, mm)) => format!("{head}:{mm}"),
        None => s,
    }
}

/// `2026-12-13T15:02:00.123Z` (or with an offset such as `+01:00`) as milliseconds.
pub(crate) fn parse_time(text: &str) -> Option<Millis> {
    let b = text.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b' ') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| text.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, s) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let mut rest = &text[19..];
    let mut ms = 0i64;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits: String = frac.chars().take_while(char::is_ascii_digit).collect();
        rest = &frac[digits.len()..];
        let three: String = digits.chars().chain("000".chars()).take(3).collect();
        ms = three.parse().ok()?;
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            sign * (o.get(1..3)?.parse::<i64>().ok()? * 60 + o.get(4..6)?.parse::<i64>().ok()?)
        }
        _ => return None,
    };
    let days = days_from_civil(y, mo as u32, d as u32);
    let secs = days * 86_400 + h * 3600 + mi * 60 + s - offset * 60;
    Some(Millis(secs * 1000 + ms))
}

#[cfg(test)]
mod tests;
