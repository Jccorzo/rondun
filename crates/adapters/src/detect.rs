//! Which tool really runs a hook, and the shape of its input.
//!
//! The idea comes from hushrun's `crates/hushrun/src/coding_agent.rs` (commit
//! `827d2ba0897d02274ecc5004fbd7d00774c2e1d8`, MIT, see THIRD-PARTY-NOTICES.md): one function
//! decides who the agent is, so two places never disagree. Its table of variables is not copied:
//! a hook already knows its tool from the hook line (`--agent`), and variables such as
//! `CLAUDECODE` leak into every program a Claude Code session starts, agy included (seen in a
//! recorded sample). Only the shape of the input and the variables a tool sets for its hooks
//! alone are read here.

use crate::Env;
use rules::session::Agent;
use serde_json::Value;

/// The shape of a hook's input and answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// Claude Code's: `hook_event_name`, `session_id`, `hookSpecificOutput`. Grok Build's
    /// terminal sends this too, with camelCase copies of the keys, and takes the same answers.
    Claude,
    /// Antigravity's: `hookEventName`, `conversationId`, `injectSteps`, `decision`.
    Antigravity,
    /// Codex's: Claude Code's keys, with `turn_id` and `apply_patch`.
    Codex,
    /// Grok Build's desktop app (Cursor's format): camelCase event names, `conversation_id`,
    /// `permission`, `additional_context`.
    Cursor,
}

impl Dialect {
    /// The dialect the hook line implies, before the input is read: what a failed hook answers
    /// in. A Cursor-format event name starts with a small letter (`preToolUse`).
    pub fn of(flag: Agent, tool_event: &str) -> Dialect {
        match flag {
            Agent::ClaudeCode | Agent::OpenCode => Dialect::Claude,
            Agent::Antigravity => Dialect::Antigravity,
            Agent::Codex => Dialect::Codex,
            Agent::Cursor if tool_event.starts_with(|c: char| c.is_ascii_lowercase()) => {
                Dialect::Cursor
            }
            Agent::Cursor => Dialect::Claude,
        }
    }

    /// The dialect the input shows, falling back to the hook line's.
    pub fn read(flag: Agent, tool_event: &str, input: &Value) -> Dialect {
        let has = |k: &str| input.get(k).is_some();
        if has("cursor_version") || has("workspace_roots") || has("conversation_id") {
            Dialect::Cursor
        } else if has("hook_event_name") {
            if flag == Agent::Codex || has("turn_id") {
                Dialect::Codex
            } else {
                Dialect::Claude
            }
        } else if has("conversationId") || has("injectSteps") {
            Dialect::Antigravity
        } else {
            Dialect::of(flag, tool_event)
        }
    }
}

/// The tool that really runs the hook. Grok Build's terminal sends `hookEventName` and
/// `hook_event_name` together, and sets `GROK_HOOK_EVENT` for its hooks only; it also runs the
/// hooks of Claude Code's and Cursor's files, so a hook line that says `claude-code` may be
/// Grok's. Cursor's format comes only from Grok Build.
pub fn real_agent(flag: Agent, dialect: Dialect, input: &Value, env: Env<'_>) -> Agent {
    let grok_envelope =
        input.get("hookEventName").is_some() && input.get("hook_event_name").is_some();
    if grok_envelope || env.get("GROK_HOOK_EVENT").is_some() || dialect == Dialect::Cursor {
        return Agent::Cursor;
    }
    flag
}
