//! `rondun hook <event> --agent <agent>`: what each tool's hooks run (plan 01, section 5).
//! Owner: the adapters area.
//!
//! It reads the event on stdin, turns it into the common event (`adapters`), records it in the
//! local store in one short transaction, and answers the tool. No network, and no running core.
//!
//! In a cloud sandbox it also moves the project files (`files`, plan 07, section 6): after the
//! tool has its answer, except at a session's start, where the answer carries the line that
//! says where the files are. That step has its own deadline, inside the time the tool gives.
//!
//! In a Claude Code cloud sandbox it also puts the session on the team board
//! (`local_core::cloud_pair`): each event that moves the session is sent to the team server after
//! the answer, signed with a cloud key when one reaches the server; without one, the agent is told
//! at the start to pair the session through the connector's `sync_pair`. A repository address of
//! a form rondun doesn't know is said to the agent at the start, and nothing is sent.
//!
//! At a session's start, at a prompt, and after a tool on the session's main thread it gives the
//! agent the messages that wait for the session (`messages`): fetched by the core, or in a cloud
//! sandbox by the hook itself.
//!
//! A fenced edit fails closed when the private socket is unavailable.
//! Other events fail open: whatever goes wrong (no input, an input it can't read, no repository, a busy or
//! broken store, a panic, or no answer in time), it prints the tool's "nothing to say" answer
//! and exits 0, so the tool works as if rondun weren't there. It never exits with a code a
//! tool reads as "block"; a refused edit is said in JSON.

pub(crate) mod fence;
pub(crate) mod files;
mod git;
mod input;
mod messages;
mod nudge;
pub(crate) mod record;
pub(crate) mod repo;

use super::Exit;
use adapters::{Agent, Dialect, Env, Output, Parsed, ToolPath};
use local_core::cloud_pair;
use rules::ClosedList;
use rules::session::HookEvent;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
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
        if fence::socket().is_some() {
            return Exit::Done;
        }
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
    let quiet = if fence::socket().is_some() {
        adapters::answer(flag, dialect, &event, &fence::refused())
    } else {
        adapters::quiet(dialect, &event)
    };
    let budget = if is_end(&event) { END_BUDGET } else { BUDGET };
    let answer = Answer::new();
    let deadline = Deadline::new(started + budget);

    let unsaved = Unsaved::default();

    // The watchdog: whatever still runs at the deadline, the tool gets its answer and the hook
    // ends. An event the store hasn't taken by then goes to the spool.
    {
        let answer = answer.clone();
        let quiet = quiet.clone();
        let deadline = deadline.clone();
        let unsaved = unsaved.clone();
        std::thread::spawn(move || {
            deadline.wait();
            answer.give(&quiet);
            unsaved.spool();
            std::process::exit(0);
        });
    }

    // Nothing the hook does may reach the tool as an error.
    std::panic::set_hook(Box::new(|_| {}));
    let _ = std::panic::catch_unwind(|| {
        handle(flag, &event, started, budget, &answer, &deadline, &unsaved)
    });
    // Whatever happened, the tool has its answer.
    answer.give(&quiet);
    Exit::Done
}

/// The hook's events the store hasn't taken yet, and the spool they go to then. An event is
/// here from the moment it is known until the store or the spool has it. One written to the
/// spool that the store took after all changes nothing when it is read back (`store::spool`).
#[derive(Clone, Default)]
pub(crate) struct Unsaved(Arc<Mutex<Option<ForSpool>>>);

struct ForSpool {
    spool: PathBuf,
    events: Vec<store::Event>,
}

impl Unsaved {
    fn lock(&self) -> MutexGuard<'_, Option<ForSpool>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn keep(&self, spool: PathBuf, events: Vec<store::Event>) {
        *self.lock() = Some(ForSpool { spool, events });
    }

    /// The store has them, or never will.
    pub(crate) fn done(&self) {
        *self.lock() = None;
    }

    fn spool(&self) {
        if let Some(waiting) = self.lock().take() {
            for event in &waiting.events {
                let _ = store::spool::write(&waiting.spool, event);
            }
        }
    }
}

/// When the watchdog answers for the hook and ends it. It starts at the hook's budget and moves
/// later only for a sandbox's files step, which has a deadline of its own.
#[derive(Clone)]
pub(crate) struct Deadline(Arc<Mutex<Instant>>);

impl Deadline {
    pub(crate) fn new(at: Instant) -> Deadline {
        Deadline(Arc::new(Mutex::new(at)))
    }

    pub(crate) fn get(&self) -> Instant {
        match self.0.lock() {
            Ok(g) => *g,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    /// Moves the deadline to `at`, never earlier than it is.
    pub(crate) fn extend_to(&self, at: Instant) {
        let mut g = match self.0.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if at > *g {
            *g = at;
        }
    }

    /// Returns once the deadline, as it is then, has passed.
    fn wait(&self) {
        loop {
            let now = Instant::now();
            let at = self.get();
            if now >= at {
                return;
            }
            std::thread::sleep(at - now);
        }
    }
}

/// The answer, printed once: by the hook, or by the watchdog when the hook is late.
#[derive(Clone)]
struct Answer(Arc<Mutex<bool>>);

impl Answer {
    fn new() -> Answer {
        Answer(Arc::new(Mutex::new(false)))
    }

    /// Prints the answer, unless one was printed before. Whether this call printed it.
    fn give(&self, out: &Output) -> bool {
        let mut given = match self.0.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if *given {
            return false;
        }
        *given = true;
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(out.stdout.as_bytes()).is_ok() && stdout.flush().is_ok()
    }
}

fn is_end(event: &str) -> bool {
    matches!(event, "SessionEnd" | "sessionEnd" | "end")
}

/// Reads, records and answers one event, then does what comes after the answer: a checkpoint
/// saved by a process of its own, and in a sandbox the project files. Returns early, without
/// answering, when there is nothing to say; the caller then gives the quiet answer.
fn handle(
    flag: Agent,
    event: &str,
    started: Instant,
    budget: Duration,
    answer: &Answer,
    deadline: &Deadline,
    unsaved: &Unsaved,
) -> Option<()> {
    let bytes = input::read(READ_WAIT.min(budget.saturating_sub(started.elapsed())))?;
    let vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(n, v)| Some((n.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let ev = match adapters::parse(flag, event, &bytes, Env(&vars)) {
        Parsed::Event(ev) => ev,
        Parsed::Ignored(_) => {
            answer.give(&adapters::quiet(Dialect::of(flag, event), event));
            return None;
        }
    };
    drop(bytes);
    if let Some(socket) = fence::socket() {
        let done = fence::record(&socket, &ev).unwrap_or_else(|| fence::Recorded {
            reply: if ev.event == HookEvent::BeforeEdit {
                fence::refused()
            } else {
                adapters::Reply::default()
            },
            ..fence::Recorded::default()
        });
        let text = done.messages.as_ref().map(|m| m.text.clone());
        let reply = files::with_line(done.reply, text);
        let printed = answer.give(&adapters::answer(
            ev.agent,
            ev.dialect,
            &ev.tool_event,
            &reply,
        ));
        if printed && let Some(messages) = done.messages {
            fence::printed(&socket, messages);
        }
        if done.save {
            fence::save(&socket);
        }
        return Some(());
    }
    let folders = platform::Folders::from_env().ok();
    // That the tool runs its hooks at all, whatever the event. After the event: it may be lost.
    let note_tool = || {
        if let Some(folders) = &folders
            && let Ok(mut store) = store::Store::open(&folders.data().join(store::FILE_NAME))
        {
            let _ = store.note_tool_event(ev.agent, local_core::daemon::system_now());
        }
    };
    let Some(repo) = resolve_repo(&ev, folders.as_ref()) else {
        note_tool();
        return None;
    };
    let root = ToolPath::new(&repo.root.to_string_lossy());
    let paths = ev.repo_paths(&root);
    // Project files mirrored under `.rondun/files/` are docs/plans, never code claims.
    let code_paths: Vec<String> = paths
        .iter()
        .filter(|p| !p.starts_with(".rondun/files/"))
        .cloned()
        .collect();
    // An edit outside the repository (or only inside `.rondun/files/`) is not a code claim.
    if ev.event == HookEvent::BeforeEdit && code_paths.is_empty() {
        note_tool();
        return None;
    }
    let carries = adapters::carries_lines(ev.agent, ev.dialect, &ev.tool_event);
    let done = record::record(&ev, &repo, &code_paths, carries, unsaved).unwrap_or_default();
    unsaved.done();
    note_tool();
    let record::Recorded {
        mut reply,
        then,
        ids,
        session,
        clock,
    } = done;
    // A Claude Code cloud session: each event that moves it is queued, and sent after the
    // answer, with a cloud key or, without one, once paired (the agent is told how at the start).
    // Its repository is named as a laptop's clone is; an unknown address is said, never sent.
    let cloud = folders.as_ref().and_then(|f| {
        let p = cloud_pair::Pairing::here(ev.agent, f, |n| std::env::var(n).ok())?;
        let url = local_core::config::server_url(f).ok().flatten()?;
        Some((p, url))
    });
    let pairing = match cloud {
        Some((p, url)) => match rules::cloud_pair::cloud_repository(&repo.root_key) {
            rules::cloud_pair::CloudRepository::Named(key) => Some((p, url, key)),
            rules::cloud_pair::CloudRepository::Unknown(address) => {
                if ev.event == HookEvent::Start {
                    let line = rules::cloud_pair::unknown_repository_instruction(&address);
                    reply.context = Some(match reply.context.take() {
                        Some(c) => format!("{c}\n\n{line}"),
                        None => line,
                    });
                }
                None
            }
        },
        None => None,
    };
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
    };
    if let Some((p, url, _)) = &pairing {
        if ev.event == HookEvent::Start
            && let Some(rt) = runtime()
        {
            deadline.extend_to(Instant::now() + cloud_pair::REQUEST_WAIT + PAIR_MARGIN);
            if let Some(line) = rt.block_on(p.start(url, local_core::daemon::system_now())) {
                reply.context = Some(match reply.context.take() {
                    Some(c) => format!("{c}\n\n{line}"),
                    None => line,
                });
            }
        }
        if cloud_pair::sends(ev.event)
            && p.reports()
            && let (Some(row), Some((at, seq))) = (&session, clock)
        {
            let _ = p.queue(cloud_pair::session_change(
                &row.id,
                ev.agent,
                &row.external_id,
                row.generation,
                row.attended,
                ev.event,
                ev.pause,
                ev.title.clone(),
                seq,
                at,
            ));
        }
    }
    let messages = folders
        .as_ref()
        .zip(session.as_ref())
        .map(|(f, row)| messages::Messages::of(f, &row.id));
    let gives = ev.gives_messages();
    // A message sent to a cloud session while it was idle is asked for now: the tool waits, so
    // only for a moment.
    if gives
        && cloud_pair::asks_first(ev.event)
        && let Some((p, url, key)) = &pairing
        && let Some(messages) = &messages
        && p.known()
        && let Some(rt) = runtime()
    {
        deadline.extend_to(Instant::now() + cloud_pair::ASK_WAIT + PAIR_MARGIN);
        rt.block_on(messages.exchange(p, url, key, &repo.name, cloud_pair::Moment::BeforeAnswer));
    }
    // The answer, with the project files' line and the session's messages when there are any,
    // then the checkpoint. The files step says when: as early as it can.
    let say = |line: Option<String>| {
        let reply = files::with_line(reply, line);
        // Taken right before they are printed, so nothing else can come between.
        let taken = messages
            .as_ref()
            .filter(|_| gives)
            .and_then(|m| m.take(reply.context.as_deref()));
        let reply = files::with_line(reply, taken.as_ref().map(|t| t.text.clone()));
        let mut output = adapters::answer(ev.agent, ev.dialect, &ev.tool_event, &reply);
        if ev.agent == Agent::OpenCode
            && matches!(ev.event, HookEvent::Start | HookEvent::Prompt)
            && let Some(row) = &session
        {
            let mut response =
                serde_json::from_str::<serde_json::Value>(&output.stdout).unwrap_or_default();
            let info = &mut response["hookSpecificOutput"];
            info["hookEventName"] = ev.tool_event.clone().into();
            info["session"] = rules::session::handle(&row.id).into();
            output.stdout = response.to_string();
        }
        let printed = answer.give(&output);
        if printed && let (Some(m), Some(taken)) = (&messages, &taken) {
            m.printed(taken);
        }
        // After the answer: the tool goes on while a checkpoint is saved by a process of its
        // own.
        if let Some(save) = then {
            let _ = std::panic::catch_unwind(|| save.start());
        }
    };
    files::at_event(&ev, &repo, &ids, carries, started, deadline, say);
    // After the tool has its answer and the files step: the queue goes to the team server.
    if let Some((p, url, key)) = &pairing
        && cloud_pair::sends(ev.event)
        && let Some(rt) = runtime()
    {
        deadline.extend_to(sent_by(ev.event, started, Instant::now()));
        let moment = cloud_pair::Moment::AfterAnswer;
        match &messages {
            Some(m) if cloud_pair::asks(ev.event, ev.thread) || m.reports_due() => {
                rt.block_on(m.exchange(p, url, key, &repo.name, moment));
            }
            _ => {
                let now = local_core::daemon::system_now();
                rt.block_on(p.send(url, key, &repo.name, None, moment, now));
            }
        }
    }
    Some(())
}

/// How long past a pairing request's own time the watchdog waits.
const PAIR_MARGIN: Duration = Duration::from_millis(500);

/// When a hook after a tool has ended at the latest, from its start. Claude Code stops it after 5
/// seconds (`settings_writer`) and discards what it printed: a message in it would be lost, and
/// counted as given.
const AFTER_TOOLS_END: Duration = Duration::from_millis(4500);

/// When the watchdog ends a hook that sends its queue after the answer. What isn't sent by then
/// goes with the next event.
fn sent_by(event: HookEvent, started: Instant, now: Instant) -> Instant {
    let by = now + cloud_pair::REQUEST_WAIT + PAIR_MARGIN;
    match event {
        HookEvent::AfterTools => by.min(started + AFTER_TOOLS_END),
        _ => by,
    }
}

/// Resolves which repository an event belongs to:
/// 1. Any edited/touched file path (`ev.paths`) — so editing a file inside a child repo of a
///    multi-repo parent workspace attributes cleanly to that exact repository.
/// 2. `ev.cwd`, then `ev.workspace` (git root or linked plain folder).
/// 3. A tracked child repository (or unique child git repo) nested under `ev.workspace`/`ev.cwd`.
fn resolve_repo(ev: &adapters::Event, folders: Option<&platform::Folders>) -> Option<repo::Repo> {
    let find_at = |p: &std::path::Path| {
        repo::find(p).or_else(|| folders.and_then(|f| repo::find_with_store(p, f)))
    };
    for p in &ev.paths {
        let full = match &ev.cwd {
            Some(cwd) => cwd.join(p),
            None => match &ev.workspace {
                Some(ws) => ws.join(p),
                None => p.clone(),
            },
        };
        if let Some(found) = find_at(std::path::Path::new(&full.text)) {
            return Some(found);
        }
    }
    if let Some(cwd) = &ev.cwd
        && let Some(found) = find_at(std::path::Path::new(&cwd.text))
    {
        return Some(found);
    }
    if let Some(ws) = &ev.workspace
        && ev.cwd.as_ref().is_none_or(|c| c.text != ws.text)
        && let Some(found) = find_at(std::path::Path::new(&ws.text))
    {
        return Some(found);
    }
    let folders = folders?;
    if let Some(ws) = ev.workspace.as_ref().or(ev.cwd.as_ref()) {
        return repo::find_in_parent_workspace(std::path::Path::new(&ws.text), folders);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deadline_only_moves_later() {
        let now = Instant::now();
        let d = Deadline::new(now + Duration::from_millis(20));
        d.extend_to(now);
        assert_eq!(d.get(), now + Duration::from_millis(20));
        d.extend_to(now + Duration::from_millis(40));
        d.wait();
        assert!(Instant::now() >= now + Duration::from_millis(40));
    }

    #[test]
    fn a_hook_after_a_tool_ends_before_the_tool_stops_it() {
        let started = Instant::now();
        let late = started + Duration::from_secs(3);
        let after = sent_by(HookEvent::AfterTools, started, late);
        assert_eq!(after, started + AFTER_TOOLS_END);
        assert!(after < started + Duration::from_secs(5));
        let whole = cloud_pair::REQUEST_WAIT + PAIR_MARGIN;
        assert_eq!(
            sent_by(HookEvent::AfterTools, started, started),
            started + whole
        );
        assert_eq!(sent_by(HookEvent::Prompt, started, late), late + whole);
    }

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
