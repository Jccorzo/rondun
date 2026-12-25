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
mod limits;
mod messages;
mod nudge;
pub(crate) mod record;
pub(crate) mod repo;

use super::Exit;
use adapters::{Agent, Dialect, Env, Output, Parsed, ToolPath};
use limits::{Deadline, Limits, NOTE_WAIT, READ_WAIT};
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
        // A hook line this version doesn't know: say nothing. The input is read all the same: a
        // tool whose write fails may report the hook as broken.
        let _ = input::read(READ_WAIT);
        return Exit::Done;
    };
    let dialect = Dialect::of(flag, &event);
    let quiet = if fence::socket().is_some() {
        adapters::answer(flag, dialect, &event, &fence::refused())
    } else {
        adapters::quiet(dialect, &event)
    };
    let answer = Answer::new();
    let deadline = Deadline::new(started, Limits::named(&event));

    let unsaved = Unsaved::default();
    let unnoted = messages::Unnoted::default();

    // The watchdog: whatever still runs at the deadline, the tool gets its answer and the hook
    // ends. An event the store hasn't taken by then goes to the spool.
    {
        let answer = answer.clone();
        let quiet = quiet.clone();
        let deadline = deadline.clone();
        let unsaved = unsaved.clone();
        let unnoted = unnoted.clone();
        std::thread::spawn(move || {
            out_of_time(&deadline, &answer, &quiet);
            unsaved.spool();
            unnoted.note_now();
            std::process::exit(0);
        });
    }

    // Nothing the hook does may reach the tool as an error.
    std::panic::set_hook(Box::new(|_| {}));
    let kept = (&unsaved, &unnoted);
    let _ = std::panic::catch_unwind(|| handle(flag, &event, started, &answer, &deadline, kept));
    // Whatever happened, the tool has its answer, and the event is kept.
    answer.give(&quiet);
    unsaved.spool();
    // The last thing: a tool that stops the hook before it drops what was printed.
    unnoted.note(&deadline);
    Exit::Done
}

/// Waits until the hook's time is over; the tool has its answer then. An answer printed at the last
/// moment can move the deadline, so it is looked at again after that.
fn out_of_time(deadline: &Deadline, answer: &Answer, quiet: &Output) {
    loop {
        deadline.wait();
        answer.give(quiet);
        if deadline.is_over() {
            return;
        }
    }
}

/// The hook's events the store hasn't taken yet, and the spool they go to then. An event is
/// here from the moment it is read until the store or the spool has it, or nothing is left to
/// record. One written to the spool that the store took after all changes nothing when it is read
/// back (`store::spool`): both have the same number.
///
/// ```text
/// (nothing) ─ the input is read ─▶ Unplaced ─ the repository is found ─▶ Placed
///     ▲                               │ no repository here                 │ the store has them,
///     └───────────────────────────────┴────────────────────────────────────┘ or never will
/// ```
#[derive(Clone, Default)]
pub(crate) struct Unsaved(Arc<Mutex<Option<ForSpool>>>);

struct ForSpool {
    spool: PathBuf,
    kept: Kept,
}

enum Kept {
    /// The repository isn't known yet; it is found when the event is read back.
    Unplaced(Box<store::spool::Unplaced>),
    Placed(Vec<store::Event>),
}

impl Unsaved {
    fn lock(&self) -> MutexGuard<'_, Option<ForSpool>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn keep_unplaced(&self, spool: PathBuf, event: store::spool::Unplaced) {
        let kept = Kept::Unplaced(Box::new(event));
        *self.lock() = Some(ForSpool { spool, kept });
    }

    pub(crate) fn keep(&self, spool: PathBuf, events: Vec<store::Event>) {
        let kept = Kept::Placed(events);
        *self.lock() = Some(ForSpool { spool, kept });
    }

    /// The store or the spool has them, or there is nothing to record.
    pub(crate) fn done(&self) {
        *self.lock() = None;
    }

    /// Writes what is left to the spool. The lock is held until it is written, so the hook doesn't
    /// end while the watchdog writes, nor the other way round.
    fn spool(&self) {
        let mut waiting = self.lock();
        match waiting.take() {
            None => {}
            Some(ForSpool { spool, kept }) => match kept {
                Kept::Unplaced(event) => {
                    let _ = store::spool::write_unplaced(&spool, &event);
                }
                Kept::Placed(events) => {
                    for event in &events {
                        let _ = store::spool::write(&spool, event);
                    }
                }
            },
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
        self.give_then(out, || ())
    }

    /// [`Answer::give`], with `then` right after the print, before anyone else hears of it.
    fn give_then(&self, out: &Output, then: impl FnOnce()) -> bool {
        let mut given = match self.0.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if *given {
            return false;
        }
        *given = true;
        let mut stdout = std::io::stdout().lock();
        let printed = stdout.write_all(out.stdout.as_bytes()).is_ok() && stdout.flush().is_ok();
        if printed {
            then();
        }
        printed
    }
}

/// Reads, records and answers one event, then does what comes after the answer: a checkpoint
/// saved by a process of its own, and in a sandbox the project files. Returns early, without
/// answering, when there is nothing to say; the caller then gives the quiet answer.
fn handle(
    flag: Agent,
    event: &str,
    started: Instant,
    answer: &Answer,
    deadline: &Deadline,
    (unsaved, unnoted): (&Unsaved, &messages::Unnoted),
) -> Option<()> {
    let bytes =
        input::read(READ_WAIT.min(deadline.get().saturating_duration_since(Instant::now())))?;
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
    deadline.is_for(ev.event);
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
        let output = adapters::answer(ev.agent, ev.dialect, &ev.tool_event, &reply);
        let printed = answer.give_then(&output, || {
            if done.messages.is_some() {
                deadline.extend_to(Instant::now() + NOTE_WAIT);
            }
        });
        if printed && let Some(messages) = done.messages {
            fence::printed(&socket, messages, deadline);
        }
        if done.save {
            fence::save(&socket);
        }
        return Some(());
    }
    let folders = platform::Folders::from_env().ok();
    // The search for the repository may take all the time the hook has.
    let clock = record::clock();
    if let Some(folders) = &folders
        && let Some(event) = record::unplaced(&ev, clock)
    {
        unsaved.keep_unplaced(folders.spool(), event);
    }
    // Each step below opens the store for itself.
    let _held = folders
        .as_ref()
        .and_then(|f| store::HeldOpen::of(&f.data().join(store::FILE_NAME)));
    // That the tool runs its hooks at all, whatever the event. After the event, which says so
    // itself when a session took it.
    let note_tool = || {
        if let Some(folders) = &folders
            && let Ok(mut store) = store::Store::open(&folders.data().join(store::FILE_NAME))
        {
            let _ = store.note_tool_event(ev.agent, clock.0);
        }
    };
    let Some(repo) = resolve_repo(&ev, folders.as_ref()) else {
        unsaved.done();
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
    // An edit outside the repository (or only inside `.rondun/files/`) is not a code claim, so the
    // store doesn't hear of it. Its agent still hears where the project files are.
    let done = if ev.event == HookEvent::BeforeEdit && code_paths.is_empty() {
        record::known(&ev, &repo)
    } else {
        record::record(&ev, &repo, &code_paths, clock, unsaved)
    }
    .unwrap_or_default();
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
    if let Some(messages) = &messages {
        messages.sent(&ev.sent_to_everyone);
    }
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
    // In a sandbox no core runs: the hook reports by itself.
    let core = folders.as_ref().filter(|_| pairing.is_none());
    let mut waking = None;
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
        let printed = answer.give_then(&output, || {
            if taken.is_some() {
                deadline.extend_to(Instant::now() + NOTE_WAIT);
            }
        });
        if printed && let (Some(m), Some(taken)) = (&messages, taken) {
            match core {
                Some(core) => {
                    m.printed(&taken, deadline);
                    waking = Some(messages::Waking::start(core));
                }
                None => unnoted.keep(m.clone(), taken),
            }
        }
        // After the answer: the tool goes on while a checkpoint is saved by a process of its
        // own.
        if let Some(save) = then {
            let _ = std::panic::catch_unwind(|| save.start());
        }
        printed
    };
    files::at_event(&ev, &repo, &ids, started, deadline, say);
    if let Some(waking) = waking {
        waking.finish();
    }
    // After the tool has its answer and the files step: the queue goes to the team server.
    if let Some((p, url, key)) = &pairing
        && cloud_pair::sends(ev.event)
        && let Some(rt) = runtime()
    {
        // What isn't sent by then goes with the next event.
        deadline.extend_to(Instant::now() + cloud_pair::REQUEST_WAIT + PAIR_MARGIN);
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

    /// The hook prints an answer with messages just as its time is over: it still gets the time
    /// to note them.
    #[test]
    fn an_answer_at_the_last_moment_moves_the_end() {
        let ms = Duration::from_millis;
        let limits = Limits {
            answer: ms(30),
            latest: None,
        };
        let started = Instant::now();
        let deadline = Deadline::new(started, limits);
        let answer = Answer::new();
        // The hook is printing when the watchdog wakes up.
        let mut printing = answer.0.lock().unwrap();
        let watchdog = std::thread::spawn({
            let (deadline, answer) = (deadline.clone(), answer.clone());
            let quiet = adapters::quiet(Dialect::Claude, "Stop");
            move || {
                out_of_time(&deadline, &answer, &quiet);
                Instant::now()
            }
        });
        std::thread::sleep(ms(60));
        *printing = true;
        deadline.extend_to(started + ms(200));
        drop(printing);
        assert!(watchdog.join().unwrap() >= started + ms(200));
    }
}
