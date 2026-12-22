//! The answer back into each tool's format. Every answer exits 0: a refusal is said in JSON, so
//! no exit code is ever read as "block" by mistake, and a failure lets the tool go on.

use crate::detect::Dialect;
use rules::claim::EditVerdict;
use rules::session::Agent;
use serde_json::{Value, json};

/// The most characters of added context: Claude Code's limit, which Grok Build's terminal shares
/// (`api::requests::BRIEFING_MAX_CHARS`).
pub const CONTEXT_MAX: usize = api::requests::BRIEFING_MAX_CHARS;

/// What rondun has to say to the agent for one event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// Before an edit: allow, warn or refuse. `allow` for every other event.
    pub verdict: EditVerdict,
    /// Why the edit warns or is refused, for the agent.
    pub reason: Option<String>,
    /// Text for the agent's context: the briefing at a start, messages and warnings later.
    /// Given only where [`carries_context`] says it reaches the agent.
    pub context: Option<String>,
}

impl Default for Reply {
    fn default() -> Reply {
        Reply {
            verdict: EditVerdict::Allow,
            reason: None,
            context: None,
        }
    }
}

/// What the hook prints and how it exits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// Printed on stdout, possibly empty.
    pub stdout: String,
    /// Always 0 (see the module).
    pub exit: u8,
}

/// Whether text added at this event reaches the agent's model. Where it doesn't, a message waits
/// for the next event that carries it.
pub fn carries_context(agent: Agent, dialect: Dialect, tool_event: &str) -> bool {
    match dialect {
        // Grok Build's terminal ignores the output of passive events.
        Dialect::Claude if agent == Agent::Cursor => {
            matches!(tool_event, "PreToolUse" | "PostToolUse")
        }
        Dialect::Claude => matches!(
            tool_event,
            "SessionStart" | "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolBatch"
        ),
        Dialect::Codex => matches!(
            tool_event,
            "SessionStart" | "UserPromptSubmit" | "PreToolUse" | "PostToolUse"
        ),
        // Whether `reason` reaches the model with `allow` isn't documented.
        Dialect::Antigravity => {
            matches!(
                tool_event,
                "SessionStart" | "PreInvocation" | "PostInvocation"
            )
        }
        Dialect::Cursor => matches!(tool_event, "sessionStart" | "postToolUse"),
    }
}

/// Whether rondun's own lines (a warning that waited, where the project files are) go with this
/// event's answer. Each is said once, and Claude Code's `PostToolBatch` comes after every step of
/// every agent of the session: there only messages are given ([`crate::Event::gives_messages`]).
pub fn carries_lines(agent: Agent, dialect: Dialect, tool_event: &str) -> bool {
    tool_event != "PostToolBatch" && carries_context(agent, dialect, tool_event)
}

/// The answer to give when there is nothing to say, or when anything failed: the tool goes on as
/// if rondun weren't there. Grok Build's desktop app blocks a `preToolUse` whose output isn't
/// valid JSON, so even this answer is never empty there.
pub fn quiet(dialect: Dialect, tool_event: &str) -> Output {
    answer(Agent::ClaudeCode, dialect, tool_event, &Reply::default())
}

/// The answer to an event in the tool's format.
pub fn answer(agent: Agent, dialect: Dialect, tool_event: &str, reply: &Reply) -> Output {
    let context = if carries_context(agent, dialect, tool_event) {
        reply.context.as_deref().map(clip)
    } else {
        None
    };
    let reason = reply.reason.as_deref().map(clip);
    let value = match dialect {
        Dialect::Claude | Dialect::Codex => claude(tool_event, reply.verdict, reason, context),
        Dialect::Antigravity => antigravity(tool_event, reply.verdict, reason, context),
        Dialect::Cursor => cursor(tool_event, reply.verdict, reason, context),
    };
    Output {
        stdout: value.map(|v| v.to_string()).unwrap_or_default(),
        exit: 0,
    }
}

fn claude(
    event: &str,
    verdict: EditVerdict,
    reason: Option<String>,
    context: Option<String>,
) -> Option<Value> {
    if event == "PreToolUse" {
        return match verdict {
            EditVerdict::Refuse => Some(json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason.unwrap_or_else(|| "rondun refused this edit".into()),
            }})),
            // A warning goes to the agent with the tool's result; the edit goes ahead.
            EditVerdict::Warn | EditVerdict::Allow => {
                let text = join(
                    if verdict == EditVerdict::Warn {
                        reason
                    } else {
                        None
                    },
                    context,
                )?;
                Some(json!({"hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "additionalContext": text,
                }}))
            }
        };
    }
    let text = context?;
    Some(json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": text}}))
}

fn antigravity(
    event: &str,
    verdict: EditVerdict,
    reason: Option<String>,
    context: Option<String>,
) -> Option<Value> {
    Some(match event {
        "PreToolUse" => match verdict {
            EditVerdict::Refuse => json!({
                "decision": "deny",
                "reason": reason.unwrap_or_else(|| "rondun refused this edit".into()),
            }),
            EditVerdict::Warn => match reason {
                Some(r) => json!({"decision": "allow", "reason": r}),
                None => json!({"decision": "allow"}),
            },
            EditVerdict::Allow => json!({"decision": "allow"}),
        },
        "SessionStart" | "PreInvocation" | "PostInvocation" => match context {
            Some(text) => json!({"injectSteps": [{"systemMessage": {
                "systemMessage": text,
                "metadata": {"source": "rondun"},
            }}]}),
            None => json!({}),
        },
        // `Stop` must never say `continue`.
        _ => json!({}),
    })
}

fn cursor(
    event: &str,
    verdict: EditVerdict,
    reason: Option<String>,
    context: Option<String>,
) -> Option<Value> {
    Some(match event {
        "preToolUse" => match (verdict, reason) {
            (EditVerdict::Refuse, r) => {
                let r = r.unwrap_or_else(|| "rondun refused this edit".into());
                json!({"permission": "deny", "agent_message": r, "user_message": r})
            }
            (EditVerdict::Warn, Some(r)) => json!({"permission": "allow", "agent_message": r}),
            _ => json!({"permission": "allow"}),
        },
        "sessionStart" | "postToolUse" => match context {
            Some(text) => json!({"additional_context": text}),
            None => json!({}),
        },
        "beforeSubmitPrompt" => json!({"continue": true}),
        _ => json!({}),
    })
}

/// `text` cut to [`CONTEXT_MAX`] characters.
fn clip(text: &str) -> String {
    if text.chars().count() <= CONTEXT_MAX {
        return text.to_string();
    }
    let mut out: String = text.chars().take(CONTEXT_MAX - 1).collect();
    out.push('…');
    out
}

fn join(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => Some(clip(&format!("{a}\n\n{b}"))),
        (a, b) => a.or(b),
    }
}
