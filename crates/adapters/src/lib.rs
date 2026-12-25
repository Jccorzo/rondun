//! Each coding tool's hook JSON to one common event, and the answer back into the tool's format
//! (plan 01, section 5). Plain functions: no rules, no I/O. The hook command (`rondun hook`)
//! reads stdin and the environment, calls [`parse`], records the event, and prints [`answer`].
//!
//! Paths in a tool's event are text with a declared style (`posix` or `windows`), never
//! `std::path::Path`; they become repository paths with `/` before claims and the overlap check
//! ([`ToolPath::in_repo`]).
//!
//! The prompt a person typed goes to the local store as it is, because a handover carries every
//! message word for word; screens show only its title ([`redact::title`]), with secrets hidden.
//! Neither is logged or printed.

mod answer;
mod detect;
mod parse;
pub mod path;
pub mod redact;

pub use answer::{CONTEXT_MAX, Output, Reply, answer, carries_context, quiet};
pub use detect::{Dialect, real_agent};
pub use parse::{Parsed, claude_shutdown, parse};
pub use path::{PathStyle, ToolPath};
pub use rules::session::Agent;

use rules::ClosedList;
use rules::session::{HookEvent, PauseReason, Thread};

/// The variables the hook runs with, as `(name, value)`. Only some are read: the ones that say
/// which tool runs the hook, and the values of secret variables, to hide them in titles.
#[derive(Clone, Copy, Debug)]
pub struct Env<'a>(pub &'a [(String, String)]);

impl<'a> Env<'a> {
    /// A variable's value, when it is set and not empty.
    pub fn get(&self, name: &str) -> Option<&'a str> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.trim().is_empty())
    }

    fn pairs(&self) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.0.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }
}

/// One tool invocation observed in an `after_tools` hook, in order, for loop detection.
/// Kept in memory only; hashed to a digest before entering the store or spool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolAction {
    /// Canonical key of this invocation: normalized command for shell tools, or `tool\0<json>`
    /// for other tools.
    pub key: String,
    /// Whether this invocation ran a shell command.
    pub is_shell: bool,
    /// Whether this invocation succeeded in editing a file (including plans or files outside
    /// the repository).
    pub is_edit: bool,
}

/// One hook event in the common form (plan 01, section 5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// The tool that really runs the hook. Grok Build's terminal runs the hooks of Claude Code's
    /// and Cursor's files too; their events are its own.
    pub agent: Agent,
    /// The shape of the input, and so of the answer.
    pub dialect: Dialect,
    pub event: HookEvent,
    /// The tool's own name for the event, such as `PreToolUse`.
    pub tool_event: String,
    /// The tool's id of the conversation (`external_id`).
    pub session: String,
    /// Antigravity's `rootConversationId`, when it differs: the conversation a subagent belongs
    /// to.
    pub parent: Option<String>,
    /// Which agent of the session the hook runs in, as far as the input proves it.
    pub thread: Thread,
    /// The folder the tool works in: its workspace root, else its `cwd`.
    pub workspace: Option<ToolPath>,
    /// The folder relative paths are read from.
    pub cwd: Option<ToolPath>,
    /// The files an edit names (before an edit) or named (after tools), as the tool wrote them.
    pub paths: Vec<ToolPath>,
    /// The tool invocations reported in `after_tools`, in order. Empty for non-tool heartbeats
    /// such as Antigravity's `PreInvocation` or `Stop(fullyIdle=false)`.
    pub tool_actions: Vec<ToolAction>,
    /// The notices to everyone that the tools sent through rondun's connector (after tools): the
    /// session's own words. The connector doesn't know the session, so only its hook sees this.
    pub sent_to_everyone: Vec<api::MessageId>,
    /// The tool call's id, the first of a batch.
    pub tool_call: Option<String>,
    /// The turn's id, when the tool gives one.
    pub turn: Option<String>,
    /// For a prompt: the title made from its first line, secrets hidden.
    pub title: Option<String>,
    /// For a prompt: the text as the person typed it, for the handover. Never logged or printed.
    pub prompt: Option<String>,
    /// For a failed turn: why, as far as the tool says. Unknown reasons are `error`.
    pub pause: Option<PauseReason>,
    /// For a turn that failed on a usage limit: only the words of the tool's message that say
    /// when the limit resets (`rules::stop::reset_phrase`), such as "resets at 6pm". The time
    /// is read from them where the event is recorded; the rest of the message is not kept.
    pub limit_phrase: Option<String>,
    /// For a turn that failed on a usage limit: how long until it resets, when the tool says so
    /// as a wait (OpenCode's next try after the provider's `retry-after`).
    pub limit_resets_in: Option<rules::Millis>,
    /// A shell command ran: files may have changed without an edit event.
    pub ran_shell: bool,
    /// Whether a person is there to answer. `None` when the tool doesn't say.
    pub attended: Option<bool>,
    /// The start's source, such as `startup` or `resume`.
    pub source: Option<String>,
    /// The tool's conversation file, as the tool names it.
    pub transcript: Option<ToolPath>,
}

impl Event {
    /// Whether the messages that wait for the session go with this event's answer: the text
    /// reaches the agent, and it is the session's own agent (`rules::message::given_at`).
    pub fn gives_messages(&self) -> bool {
        carries_context(self.agent, self.dialect, &self.tool_event)
            && rules::message::given_at(self.event, self.thread)
    }

    /// Whether the agent that the hook runs in reads the text of this event's answer.
    pub fn is_heard(&self) -> bool {
        carries_context(self.agent, self.dialect, &self.tool_event)
    }

    /// Whether rondun's own lines (a warning that waited, where the project files are) go with
    /// this event's answer. Each is said once, for the session's own agent, so none goes to a
    /// subagent. Claude Code's `PostToolBatch` comes after every step of every agent of the
    /// session: there only proof of the main thread gives them.
    pub fn gives_lines(&self) -> bool {
        self.is_heard()
            && match self.thread {
                Thread::Main => true,
                Thread::Subagent => false,
                Thread::SubagentSession | Thread::Unknown => self.tool_event != "PostToolBatch",
            }
    }

    /// Whether this event tells the agent that wrote or is about to write a file where that file
    /// belongs: before the edit where the tool shows an answer then, else after it. Once for each
    /// edit, and also to a subagent.
    pub fn tells_of_paths(&self) -> bool {
        self.is_heard()
            && match self.event {
                HookEvent::BeforeEdit => true,
                HookEvent::AfterTools => !answer::says_before_an_edit(self.agent, self.dialect),
                _ => false,
            }
    }

    /// The files as repository paths with `/`, for the repository whose top folder is `root`.
    /// Files outside it are left out.
    pub fn repo_paths(&self, root: &ToolPath) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for p in &self.paths {
            let full = match &self.cwd {
                Some(cwd) => cwd.join(p),
                None => p.clone(),
            };
            if let Some(r) = full.in_repo(root)
                && !out.contains(&r)
            {
                out.push(r);
            }
        }
        out
    }

    /// What makes two deliveries of one event the same: Grok Build's terminal may run our hook
    /// from two files for one event. `None` when the event has no id to tell repeats by; those
    /// events are safe to apply twice (a start returns the same session, an end ends it once).
    ///
    /// The turn's id tells only prompts apart. A turn can stop more than once (a stop hook sends
    /// the agent back to work), fail and then end, and edit many files: with the turn's id as
    /// their key, every one after the first would be dropped as a repeat.
    pub fn repeat_key(&self) -> Option<String> {
        let turn = self
            .turn
            .as_deref()
            .filter(|_| self.event == HookEvent::Prompt);
        let id = self.tool_call.as_deref().or(turn)?;
        Some(format!(
            "{}:{}:{}:{}",
            self.agent.as_str(),
            self.session,
            self.event.as_str(),
            id
        ))
    }
}

#[cfg(test)]
mod tests;
