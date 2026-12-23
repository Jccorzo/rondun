//! `checkpoint show|delete|save|confirm` and `continue` (plan 01, 3.7 and 6). Owner: the
//! checkpoint area.
//!
//! `continue` on one machine: find the newest checkpoint of the item (or of this repository),
//! offer a takeover in the local store, put the code where the new agent works (this folder when
//! the old session is gone, a new git worktree when it may still run), write the handover, and
//! start the tool with the takeover's id in `RONDUN_TAKEOVER`, or print how to. The new
//! session's start hook accepts the offer; from then on the old session's writes are refused.

use super::Exit;
use checkpoint::facts::ItemRef;
use checkpoint::git::Repo;
use checkpoint::handover::{self, TAKEOVER_VAR};
use checkpoint::redact::Redactor;
use checkpoint::{Shelf, Take, TakeError, session_plan};
use local_core::config::SignIn;
use local_core::continue_work::{self, held_item, of_this_repository};
use rules::session::Agent;
use rules::{ClosedList, Millis};
use std::path::{Path, PathBuf};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Saved work.
    #[command(subcommand)]
    Checkpoint(CheckpointCommand),
    /// Continue an item's work here, from this machine or a teammate's.
    Continue {
        /// The item: an id, or an issue number such as 42 or #42. Default: the newest saved work
        /// in this repository.
        item: Option<String>,
        /// The tool to continue in: claude-code, codex, antigravity, grok or opencode.
        #[arg(long = "with")]
        with: Option<String>,
        /// The model the tool starts with, as the tool names it: fable or opus for Claude
        /// Code, an id from `grok models`, a name from `agy models` such as
        /// "Orchestrator (Neon)". Needs --with.
        #[arg(long, requires = "with")]
        model: Option<String>,
        /// How hard the model works: none, minimal, low, medium, high, xhigh or max. Needs
        /// --with; each tool takes some of them.
        #[arg(long, requires = "with")]
        effort: Option<String>,
        /// Continue in this folder, even if the old session may still run.
        #[arg(long, conflicts_with = "worktree")]
        here: bool,
        /// Continue in a new git worktree; optionally where.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        worktree: Option<String>,
        /// Write the handover and print how to start the tool; start nothing.
        #[arg(long)]
        print: bool,
    },
}

#[derive(clap::Subcommand)]
pub enum CheckpointCommand {
    /// Saved work in this repository, newest first.
    Show {
        #[arg(long)]
        json: bool,
    },
    /// Delete saved work: one session's, or all of this repository's.
    Delete {
        #[arg(long)]
        session: Option<String>,
    },
    /// Save a checkpoint now. Run by the hooks and the core; a person doesn't need it.
    #[command(hide = true)]
    Save {
        #[arg(long)]
        session: String,
        #[arg(long)]
        agent: String,
        #[arg(long)]
        item: Option<String>,
        #[arg(long)]
        transcript: Option<PathBuf>,
    },
    /// After a takeover: send the goal, done, failed, next and tests you wrote in
    /// .rondun/handoff/restated.md.
    Confirm,
}

pub fn run(cmd: Command) -> Exit {
    let result = match cmd {
        Command::Checkpoint(CheckpointCommand::Show { json }) => show(json),
        Command::Checkpoint(CheckpointCommand::Delete { session }) => delete(session),
        Command::Checkpoint(CheckpointCommand::Save {
            session,
            agent,
            item,
            transcript,
        }) => save(&session, &agent, item, transcript),
        Command::Checkpoint(CheckpointCommand::Confirm) => confirm(),
        Command::Continue {
            item,
            with,
            model,
            effort,
            here,
            worktree,
            print,
        } => continue_work(item, with, (model, effort), here, worktree, print),
    };
    match result {
        Ok(exit) => exit,
        Err(Failure(exit, message)) => {
            eprintln!("rondun: {message}");
            exit
        }
    }
}

/// A command that stops, with its exit and what to tell the person.
struct Failure(Exit, String);

type Done = Result<Exit, Failure>;

fn wrong(message: impl Into<String>) -> Failure {
    Failure(Exit::WrongUse, message.into())
}

fn unexpected(message: impl std::fmt::Display) -> Failure {
    Failure(Exit::Unexpected, message.to_string())
}

fn store_failure(e: store::StoreError) -> Failure {
    match e.code() {
        Some(code) => Failure(Exit::for_refusal(code), e.to_string()),
        None => unexpected(e),
    }
}

/// The machine's clock: a repository whose home is this machine runs on it.
fn now() -> Millis {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Millis(ms)
}

fn folders() -> Result<platform::Folders, Failure> {
    platform::Folders::from_env().map_err(unexpected)
}

fn shelf() -> Result<Shelf, Failure> {
    Ok(Shelf::new(folders()?.checkpoints()))
}

fn open_store() -> Result<store::Store, Failure> {
    let f = folders()?;
    store::Store::open(&f.data().join(store::FILE_NAME)).map_err(store_failure)
}

fn here_repo() -> Result<Repo, Failure> {
    let cwd = std::env::current_dir().map_err(unexpected)?;
    Repo::discover(&cwd).map_err(|e| {
        // No status: git never ran (not installed, or not on PATH), which is not the folder's
        // fault. Discover's own "not a work tree" has no status either, but names `rev-parse`.
        if e.status.is_none() && e.args != "rev-parse" {
            unexpected(format!("git could not be started: {}", e.stderr))
        } else {
            wrong("this folder is not inside a git repository")
        }
    })
}

fn show(json: bool) -> Done {
    let repo = here_repo()?;
    let list = of_this_repository(&shelf()?, &repo, now());
    if json {
        let facts: Vec<&checkpoint::facts::Facts> = list.iter().map(|s| &s.facts).collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&facts).map_err(unexpected)?
        );
        return Ok(Exit::Done);
    }
    if list.is_empty() {
        println!("No saved work in this repository.");
    }
    print_withdrawals(&shelf()?);
    for s in &list {
        let f = &s.facts;
        let item = f
            .item
            .as_ref()
            .map(|i| match (i.number, &i.title) {
                (Some(n), Some(t)) => format!("#{n} {t}"),
                (Some(n), None) => format!("#{n}"),
                (None, Some(t)) => t.clone(),
                (None, None) => i.id.clone(),
            })
            .unwrap_or_else(|| "(no item)".into());
        let agent = Agent::parse(&f.agent).map(|a| a.label()).unwrap_or("?");
        let test = f
            .last_test
            .as_ref()
            .map(|t| format!(", tests {:?}", t.verdict).to_lowercase())
            .unwrap_or_default();
        println!(
            "{item}\n  session {} ({agent}), checkpoint {}, {} changed files{test}\n  {}",
            f.session,
            f.seq,
            f.code.changed.len(),
            s.dir.display()
        );
    }
    Ok(Exit::Done)
}

/// Deletes saved work here at once, and on the team server through the core: what was (or may
/// have been) uploaded gets a `withdrawing` record the core's next pass sends
/// (`checkpoint::Shelf::withdraw`). Nothing here says the server deleted it before it answers.
fn delete(session: Option<String>) -> Done {
    use checkpoint::shelf::Deleted;
    let shelf = shelf()?;
    let now = now();
    let mut results = Vec::new();
    match session {
        Some(s) => results.extend(shelf.withdraw_session(&s, now).map_err(unexpected)?),
        None => {
            let repo = here_repo()?;
            let mut sessions: Vec<String> = of_this_repository(&shelf, &repo, Millis(0))
                .into_iter()
                .map(|s| s.facts.session)
                .collect();
            sessions.dedup();
            for s in sessions {
                results.extend(shelf.withdraw_session(&s, now).map_err(unexpected)?);
            }
        }
    }
    let here = results.iter().filter(|d| **d != Deleted::No).count();
    let server = results.iter().filter(|d| **d == Deleted::ServerToo).count();
    if server == 0 {
        println!("Deleted {here} saved checkpoints.");
    } else {
        println!("Deleted {here} saved checkpoints here; deleting {server} on the team server…");
        println!("The background process does it when it reaches the server.");
    }
    Ok(Exit::Done)
}

/// What the person deleted here and the team server hasn't answered yet.
fn print_withdrawals(shelf: &checkpoint::Shelf) {
    let pending = shelf.withdrawals();
    if !pending.is_empty() {
        println!(
            "Deleted here; deleting {} on the team server…",
            pending.len()
        );
    }
}

/// The values a handover hides: the repository's `.env*` values, the home folder, and the git
/// author's name and address.
fn redactor_for(top: &Path) -> Redactor {
    Redactor::for_checkout(top)
}

fn save(session: &str, agent: &str, item: Option<String>, transcript: Option<PathBuf>) -> Done {
    let agent = Agent::parse(agent).ok_or_else(|| wrong(format!("unknown agent `{agent}`")))?;
    let repo = here_repo()?;
    let now = now();
    // The person's messages, word for word, as the prompt hook stored them; the item's number
    // and title. Without a store, the conversation file alone carries them.
    let (prompts, item_ref) = match open_store() {
        Ok(mut store) => {
            let prompts = store.prompts(session, now).unwrap_or_default();
            let item_ref = match &item {
                Some(id) => store.item(id, now).ok().map(|i| ItemRef {
                    id: i.id,
                    number: i.number,
                    title: Some(i.title),
                }),
                None => held_item(&mut store, session, now),
            };
            (prompts, item_ref)
        }
        Err(_) => (Vec::new(), None),
    };
    let item_ref = item_ref.or(item.map(|id| ItemRef {
        id,
        number: None,
        title: None,
    }));
    let redactor = redactor_for(&repo.top);
    // OpenCode keeps its conversations in its database: printed now, with the hook's
    // environment, and kept beside the session's checkpoints as their transcript.
    let transcript = match (agent, transcript) {
        (Agent::OpenCode, None) => print_opencode(session, &repo.top, now),
        (_, t) => t,
    };
    // The session's plan, read from its tool's conversation (the one narrow exception to the
    // tool's private folder: `checkpoint::session_plan`), as the text of `plan.md`.
    let plan = transcript.as_deref().and_then(|path| {
        let home = platform::Vars::from_process().ok()?.home?;
        session_plan::plan_md(
            agent,
            path,
            &home,
            session,
            item_ref.as_ref(),
            now,
            &redactor,
        )
    });
    let saved = shelf()?.take(Take {
        session,
        agent,
        item: item_ref,
        mode: checkpoint::CheckpointMode::Code,
        now,
        folder: &repo.top,
        transcript_path: transcript.as_deref(),
        hook_prompts: prompts,
        redactor: &redactor,
        plan: plan.as_deref(),
    });
    match saved {
        Ok(s) => {
            println!("Saved checkpoint {} of session {session}.", s.seq());
            if !s.facts.code.changed.is_empty() {
                count_kept_uncommitted(session, now);
            }
            if let Some(text) = &plan {
                save_plan_in_project(session, text, now);
            }
            Ok(Exit::Done)
        }
        Err(TakeError::Busy) => {
            println!("A checkpoint of this session is being saved now.");
            Ok(Exit::Done)
        }
        Err(e) => Err(unexpected(e)),
    }
}

/// OpenCode's conversation of `session`, printed with `opencode export` into the session's
/// [`checkpoint::shelf::TOOL_CONVERSATION_FILE`]. `None` when it couldn't be: the checkpoint says
/// so, and the reason (never the conversation) goes to stderr.
fn print_opencode(session: &str, folder: &Path, now: Millis) -> Option<PathBuf> {
    let printed = OpenCodePrint::new(session, folder, checkpoint::transcript::EXPORT_TIMEOUT, now)
        .and_then(|p| p.shelf.keep_tool_conversation(session, |out| p.print(out)));
    printed
        .map_err(|why| eprintln!("rondun: OpenCode's conversation wasn't kept: {why}"))
        .ok()
}

/// OpenCode's conversation of `session`, printed now into a file of its own within `timeout`
/// and given to `read`, for the takeover gate. `Err` with the reason when it couldn't be
/// printed.
pub(crate) fn read_opencode<T>(
    session: &str,
    folder: &Path,
    timeout: std::time::Duration,
    now: Millis,
    read: impl FnOnce(&Path) -> T,
) -> Result<T, String> {
    let p = OpenCodePrint::new(session, folder, timeout, now)?;
    p.shelf
        .read_tool_conversation(session, |out| p.print(out), read)
}

/// What prints OpenCode's conversation of a session: `opencode export` of its conversation, run
/// in the session's folder, and the shelf that keeps the file.
struct OpenCodePrint<'a> {
    shelf: checkpoint::Shelf,
    program: PathBuf,
    folder: &'a Path,
    id: String,
    timeout: std::time::Duration,
}

impl<'a> OpenCodePrint<'a> {
    fn new(
        session: &str,
        folder: &'a Path,
        timeout: std::time::Duration,
        now: Millis,
    ) -> Result<Self, String> {
        let id = open_store()
            .ok()
            .and_then(|mut s| s.session(session, now).ok())
            .map(|s| s.external_id)
            .ok_or("the session isn't known here")?;
        let program = continue_work::find_executable(Agent::OpenCode)
            .ok_or("OpenCode was not found on this computer")?;
        let shelf = shelf().map_err(|_| "the checkpoints folder can't be opened")?;
        Ok(OpenCodePrint {
            shelf,
            program,
            folder,
            id,
            timeout,
        })
    }

    fn print(&self, out: &Path) -> Result<(), String> {
        checkpoint::transcript::print_opencode(
            &self.program,
            self.folder,
            &self.id,
            out,
            self.timeout,
        )
    }
}

/// A turn whose uncommitted changes a checkpoint kept, for the weekly counts. A store that
/// can't be opened only misses the count.
fn count_kept_uncommitted(session: &str, now: Millis) {
    if let Ok(mut store) = open_store()
        && let Ok(s) = store.session(session, now)
    {
        let _ = store.tally(
            &s.repository_id,
            rules::ledger::TallyKind::KeptUncommitted,
            now,
        );
    }
}

/// Puts the session's plan into its repository's project folder as a personal file
/// (`local_core::files::save_session_plan`), with or without the core and a server: the core
/// finds it at its next scan. The text is already redacted and cut. A failure is said and
/// doesn't fail the checkpoint, which already has the plan.
fn save_plan_in_project(session: &str, text: &str, now: Millis) {
    let saved = folders().and_then(|f| {
        let mut store = open_store()?;
        local_core::files::save_session_plan(&mut store, &f, session, text, now)
            .map_err(|e| unexpected(e.refusal().message))
    });
    match saved {
        Ok(Some(p)) => println!("Saved the session's plan as {}.", p.full_path.display()),
        Ok(None) => {}
        Err(Failure(_, why)) => {
            eprintln!("rondun: the session's plan wasn't saved in the project: {why}")
        }
    }
}

/// The tool for `--with`: an agent's word, or a name people use for it.
fn parse_tool(name: &str) -> Result<Agent, Failure> {
    if name == "grok-desktop" {
        return Err(wrong("Continue opens Grok Build's terminal, not its app."));
    }
    let word = match name {
        "claude" => "claude-code",
        "agy" | "gemini" => "antigravity",
        "grok" | "grok-build" => "cursor",
        other => other,
    };
    Agent::parse(word)
        .filter(|a| a.can_launch())
        .ok_or_else(|| {
            wrong(format!(
                "unknown tool `{name}`: use claude-code, codex, antigravity, grok or opencode"
            ))
        })
}

/// The arguments `tool` takes for `--model` and `--effort`, or why it can't.
fn chosen_args(
    tool: Option<Agent>,
    (model, effort): (Option<String>, Option<String>),
) -> Result<Vec<String>, Failure> {
    let effort = effort
        .map(|word| {
            rules::launch::Effort::parse(&word).ok_or_else(|| {
                let all: Vec<&str> = rules::launch::Effort::ALL
                    .iter()
                    .map(|e| e.as_str())
                    .collect();
                wrong(format!(
                    "unknown effort `{word}`: use one of {}",
                    all.join(", ")
                ))
            })
        })
        .transpose()?;
    let choice = rules::launch::Choice { model, effort };
    match tool {
        Some(tool) => rules::launch::choice_args(tool, &choice).map_err(|r| wrong(r.message)),
        None if choice.is_default() => Ok(Vec::new()),
        None => Err(wrong("--model and --effort need --with.")),
    }
}

fn continue_work(
    item: Option<String>,
    with: Option<String>,
    choice: (Option<String>, Option<String>),
    here: bool,
    worktree: Option<String>,
    print: bool,
) -> Done {
    let tool = with.as_deref().map(parse_tool).transpose()?;
    let chosen = chosen_args(tool, choice)?;
    let repo = here_repo()?;
    let folders = folders()?;
    let mut store = open_store()?;
    let team = team_repository(&mut store, &repo, now())?;
    let runtime = team
        .as_ref()
        .map(|_| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
        })
        .transpose()
        .map_err(unexpected)?;
    let _entered = runtime.as_ref().map(|rt| rt.enter());
    let sign_in = if team.is_some() {
        let secrets = platform::secrets::system(&folders).map_err(unexpected)?;
        let net = local_core::net::NetConfig::from_env().map_err(unexpected)?;
        let http = local_core::net::http_client(&net).map_err(unexpected)?;
        SignIn::from(local_core::config::read_sign_in(
            &folders,
            secrets.as_ref(),
            &http,
        ))
    } else {
        SignIn::Out
    };
    let local = local_core::stored::StoreLocal::new(store, now);
    let work = continue_work::prepare(
        &local,
        &folders,
        &sign_in,
        continue_work::Request {
            source: continue_work::Source::Command {
                repo: &repo,
                team: team.as_ref(),
                item,
            },
            here,
            worktree,
            start: tool.filter(|_| !print),
            chosen: chosen.clone(),
        },
        now(),
    )
    .map_err(|r| Failure(Exit::for_refusal(r.code), r.message))?;
    let folder = &work.folder;
    let suffix = if work.team { ", from the team" } else { "" };
    println!(
        "Saved work: checkpoint {} of session {}{suffix}.",
        work.seq, work.session
    );
    match (work.restored, here) {
        (true, false) => println!("Code restored into a new worktree: {}", folder.display()),
        (true, true) => println!("Code restored into this folder: {}", folder.display()),
        _ => println!("Continuing in {}", folder.display()),
    }
    println!("Handover: {}", folder.join(handover::DIR).display());
    match &work.takeover {
        Some(id) => {
            println!("Takeover {id} offered. The new session takes the item when it starts.")
        }
        None => println!("Nobody holds the work now: nothing to take over."),
    }
    let Some(l) = work.command else {
        for &t in Agent::LAUNCHABLE
            .iter()
            .filter(|&&a| tool.is_none_or(|wanted| wanted == a))
        {
            let manual = checkpoint::launch::manual(
                t,
                folder,
                &work.prompt,
                work.takeover.as_deref().unwrap_or_default(),
                // Only the tool asked for was chosen for.
                if tool == Some(t) { &chosen } else { &[] },
            );
            if let Some(note) = manual.note.as_ref() {
                println!("  {note}");
            }
            println!(
                "  {}: cd {} && {}",
                t.label(),
                shell_quote(folder),
                manual.line()
            );
        }
        return Ok(Exit::Done);
    };
    if let Some(note) = &l.note {
        println!("{note}");
    }
    let result = if platform::Os::current() == platform::Os::Windows {
        // No `sh` to run the script: the tool's program is started the way the script would,
        // with its arguments and environment, in the folder.
        match tool.and_then(continue_work::find_executable) {
            Some(exe) => start_program(&exe, &l, folder),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{} was not found on this computer", l.program),
            )),
        }
    } else {
        std::process::Command::new("/bin/sh")
            .arg(&l.script)
            .current_dir(folder)
            .status()
    };
    if let Some(id) = work.launch {
        local.with(|s, t| {
            let _ = s.move_launch(id.as_str(), rules::launch::LaunchMove::End, t);
        });
    }
    let status = result.map_err(unexpected)?;
    if status.success() {
        Ok(Exit::Done)
    } else {
        Err(unexpected(format!(
            "{} exited with status {}.",
            l.program,
            status.code().unwrap_or(1)
        )))
    }
}

/// Starts the tool's program `exe` the way its start script would, for Windows, which has no
/// `sh`: the script's arguments, each through `Command::arg` (never a command line built here),
/// its environment, in `folder`. std starts a batch file (`.cmd`, as npm installs tools)
/// through cmd.exe and escapes every argument for it; it refuses an argument it can't escape,
/// a line break. The prompt's line breaks only separate paragraphs, so a batch file gets them as
/// spaces ([`one_line`]); any other refusal says how to start the tool by hand.
fn start_program(
    exe: &Path,
    l: &checkpoint::launch::Launch,
    folder: &Path,
) -> std::io::Result<std::process::ExitStatus> {
    let batch = platform::is_batch_file(exe);
    let args = l
        .args
        .iter()
        .map(|a| if batch { one_line(a) } else { a.clone() });
    let started = std::process::Command::new(exe)
        .args(args)
        .envs(l.env.iter().map(|(k, v)| (k, v)))
        .current_dir(folder)
        .status();
    match started {
        Err(e) if batch && e.kind() == std::io::ErrorKind::InvalidInput => {
            Err(std::io::Error::new(
                e.kind(),
                format!(
                    "{} is installed as the batch file {}, and Windows can't pass it this \
                     prompt safely. Start {} yourself in {}; the prompt is in {}.",
                    l.program,
                    exe.display(),
                    l.program,
                    folder.display(),
                    folder.join(handover::DIR).join("prompt.txt").display()
                ),
            ))
        }
        other => other,
    }
}

/// `text` on one line: each run of line breaks becomes one space.
fn one_line(text: &str) -> String {
    text.split(['\r', '\n'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// This folder's repository in the store, when its home is a team's.
fn team_repository(
    store: &mut store::Store,
    repo: &Repo,
    now: Millis,
) -> Result<Option<store::RepositoryRow>, Failure> {
    let Some(found) = super::hook::repo::find(&repo.top) else {
        return Ok(None);
    };
    let row = store
        .repository_by_key(&found.root_key, now)
        .map_err(store_failure)?;
    Ok(row.filter(|r| r.home == rules::repository::Home::Team))
}

fn shell_quote(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
    {
        s.into_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn confirm() -> Done {
    if let Some(socket) = super::hook::fence::socket() {
        let repo = here_repo()?;
        handover::read_restated(&repo.top).map_err(wrong)?;
        if !super::hook::fence::confirm(socket, &repo.top) {
            return Err(wrong("rondun could not confirm this handover."));
        }
        println!("Handover confirmed.");
        return Ok(Exit::Done);
    }
    let id = std::env::var(TAKEOVER_VAR).map_err(|_| {
        wrong(format!(
            "{TAKEOVER_VAR} isn't set: run this from the session that continues the work"
        ))
    })?;
    let repo = here_repo()?;
    let restated = handover::read_restated(&repo.top).map_err(wrong)?;
    let mut store = open_store()?;
    let t = store.takeover(&id, now()).map_err(store_failure)?;
    super::hook::record::takeover::confirm(&mut store, &folders()?, &t, &repo.top, restated, now())
        .map_err(wrong)?;
    println!("Takeover {} confirmed: edits are allowed now.", t.id);
    Ok(Exit::Done)
}

#[cfg(test)]
mod tests {
    use super::one_line;

    #[test]
    fn line_breaks_become_one_space() {
        assert_eq!(one_line("a.\n\nRead b.\r\nThen c."), "a. Read b. Then c.");
        assert_eq!(one_line("no breaks"), "no breaks");
        assert_eq!(one_line("\nedge\n"), "edge");
    }
}
