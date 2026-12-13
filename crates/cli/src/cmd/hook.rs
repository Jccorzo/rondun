//! `agent-sync hook <event> --agent <agent>`: what each tool's hooks run (plan 01, section 5).
//! Owner: the adapters area.
//!
//! It reads the event on stdin, turns it into the common event (`adapters`), records it in the
//! local store in one short transaction, and answers the tool. No network, and no running core.
//!
//! It fails open: whatever goes wrong (no input, an input it can't read, no repository, a busy or
//! broken store, a panic, or no answer in time), it prints the tool's "nothing to say" answer
//! and exits 0, so the tool works as if agent-sync weren't there. It never exits with a code a
//! tool reads as "block"; a refused edit is said in JSON.

mod git;
mod input;
mod record;
pub(crate) mod repo;

use super::Exit;
use adapters::{Agent, Dialect, Env, Output, Parsed, ToolPath};
use rules::ClosedList;
use rules::session::HookEvent;
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Run by a tool's hook: read the event, record it, answer the tool.
    Hook {
        /// The tool's own event name, such as `PreToolUse`, or a common event.
        event: String,
        /// Which tool runs the hook; `git` for the repository's own git hooks.
        #[arg(long)]
        agent: String,
        /// What a git hook passes on (`prepare-commit-msg`: the message file, its source, the
        /// commit).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        args: Vec<String>,
    },
}

/// The time a hook may take, all told, before it answers "nothing to say" and exits. Session
/// end hooks have the least: Claude Code gives all of them 1.5 seconds together, Codex 1 second.
pub const BUDGET: Duration = Duration::from_millis(2000);
/// The budget of an end event.
pub const END_BUDGET: Duration = Duration::from_millis(700);
/// How long the hook waits for its input.
const READ_WAIT: Duration = Duration::from_millis(500);

pub fn run(cmd: Command) -> Exit {
    let Command::Hook { event, agent, args } = cmd;
    if agent == "git" {
        return match event.as_str() {
            "prepare-commit-msg" => git::prepare_commit_msg(&args),
            _ => Exit::Done,
        };
    }
    let started = Instant::now();
    let Some(flag) = Agent::parse(&agent) else {
        // A hook line this version doesn't know: say nothing.
        return Exit::Done;
    };
    let dialect = Dialect::of(flag, &event);
    let quiet = adapters::quiet(dialect, &event);
    let budget = if is_end(&event) { END_BUDGET } else { BUDGET };
    let answer = Answer::new();

    // The watchdog: whatever still runs at the end of the budget, the tool gets its answer.
    {
        let answer = answer.clone();
        let quiet = quiet.clone();
        std::thread::spawn(move || {
            std::thread::sleep(budget.saturating_sub(started.elapsed()));
            answer.give(&quiet);
            std::process::exit(0);
        });
    }

    // Nothing the hook does may reach the tool as an error.
    std::panic::set_hook(Box::new(|_| {}));
    let done = std::panic::catch_unwind(|| handle(flag, &event, started, budget))
        .ok()
        .flatten();
    let (out, then) = match done {
        Some((out, then)) => (out, then),
        None => (quiet, None),
    };
    answer.give(&out);
    // After the answer: the tool goes on while a checkpoint is saved by a process of its own.
    if let Some(save) = then {
        let _ = std::panic::catch_unwind(|| save.start());
    }
    Exit::Done
}

/// The answer, printed once: by the hook, or by the watchdog when the hook is late.
#[derive(Clone)]
struct Answer(Arc<Mutex<bool>>);

impl Answer {
    fn new() -> Answer {
        Answer(Arc::new(Mutex::new(false)))
    }

    fn give(&self, out: &Output) {
        let mut given = match self.0.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if *given {
            return;
        }
        *given = true;
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(out.stdout.as_bytes());
        let _ = stdout.flush();
    }
}

fn is_end(event: &str) -> bool {
    matches!(event, "SessionEnd" | "sessionEnd" | "end")
}

/// Reads, records and answers one event, and says what to do after answering. `None`: say
/// nothing.
fn handle(
    flag: Agent,
    event: &str,
    started: Instant,
    budget: Duration,
) -> Option<(Output, Option<record::SaveCheckpoint>)> {
    let bytes = input::read(READ_WAIT.min(budget.saturating_sub(started.elapsed())))?;
    let vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(n, v)| Some((n.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let Parsed::Event(ev) = adapters::parse(flag, event, &bytes, Env(&vars)) else {
        return None;
    };
    drop(bytes);
    let folder = ev.workspace.as_ref().or(ev.cwd.as_ref())?;
    let repo = repo::find(std::path::Path::new(&folder.text))?;
    let root = ToolPath::new(&repo.root.to_string_lossy());
    let paths = ev.repo_paths(&root);
    // An edit outside the repository is none of its business.
    if ev.event == HookEvent::BeforeEdit && paths.is_empty() {
        return None;
    }
    let carries = adapters::carries_context(ev.agent, ev.dialect, &ev.tool_event);
    let done = record::record(&ev, &repo, &paths, carries).unwrap_or_default();
    let out = adapters::answer(ev.agent, ev.dialect, &ev.tool_event, &done.reply);
    Some((out, done.then))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_events_get_the_short_budget() {
        for e in ["SessionEnd", "sessionEnd", "end"] {
            assert!(is_end(e));
        }
        assert!(!is_end("Stop"));
        assert!(END_BUDGET < Duration::from_secs(1));
        assert_eq!(HookEvent::End.as_str(), "end");
    }
}
