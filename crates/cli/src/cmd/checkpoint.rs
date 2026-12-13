//! `checkpoint show|delete|save|confirm` and `continue` (plan 01, 3.7 and 6). Owner: the
//! checkpoint area.
//!
//! `continue` on one machine: find the newest checkpoint of the item (or of this repository),
//! offer a takeover in the local store, put the code where the new agent works (this folder when
//! the old session is gone, a new git worktree when it may still run), write the handover, and
//! start the tool with the takeover's id in `AGENT_SYNC_TAKEOVER`, or print how to. The new
//! session's start hook accepts the offer; from then on the old session's writes are refused.

use super::Exit;
use checkpoint::facts::ItemRef;
use checkpoint::git::Repo;
use checkpoint::handover::{self, Handover, TAKEOVER_VAR};
use checkpoint::redact::Redactor;
use checkpoint::{Saved, Shelf, Take, TakeError, restore, transcript};
use rules::session::{Agent, SessionWord};
use rules::takeover::TakeoverReason;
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
        /// The tool to continue in: claude-code, codex, antigravity or grok.
        #[arg(long = "with")]
        with: Option<String>,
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
    /// .agent-sync/handoff/restated.md.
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
            here,
            worktree,
            print,
        } => continue_work(item, with, here, worktree, print),
    };
    match result {
        Ok(exit) => exit,
        Err(Failure(exit, message)) => {
            eprintln!("agent-sync: {message}");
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
    Repo::discover(&cwd).map_err(|_| wrong("this folder is not inside a git repository"))
}

/// The checkpoints of this repository, any of its worktrees, newest first.
fn of_this_repository(shelf: &Shelf, repo: &Repo, now: Millis) -> Vec<Saved> {
    shelf
        .newest_of_each(now)
        .into_iter()
        .filter(|s| {
            Repo::discover(Path::new(&s.facts.folder))
                .map(|r| r.common_dir == repo.common_dir)
                .unwrap_or(false)
        })
        .collect()
}

fn item_matches(saved: &Saved, wanted: &str) -> bool {
    let Some(item) = &saved.facts.item else {
        return false;
    };
    let number = wanted.trim_start_matches('#');
    item.id == wanted || item.number.is_some_and(|n| n.to_string() == number)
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

fn delete(session: Option<String>) -> Done {
    let shelf = shelf()?;
    let n = match session {
        Some(s) => shelf.delete_session(&s).map_err(unexpected)?,
        None => {
            let repo = here_repo()?;
            let mut n = 0;
            for s in of_this_repository(&shelf, &repo, Millis(0)) {
                n += shelf.delete_session(&s.facts.session).map_err(unexpected)?;
            }
            n
        }
    };
    println!("Deleted {n} saved checkpoints.");
    Ok(Exit::Done)
}

/// The values a handover hides: the repository's `.env*` values, the home folder, and the git
/// author's name and address.
fn redactor_for(top: &Path) -> Redactor {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut author = Vec::new();
    if let Ok(repo) = Repo::discover(top) {
        for key in ["user.name", "user.email"] {
            if let Ok(v) = repo.text(&Default::default(), &["config", "--get", key])
                && !v.is_empty()
            {
                author.push(v);
            }
        }
    }
    Redactor::for_repository(top, home.as_deref(), &author)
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
    });
    match saved {
        Ok(s) => {
            println!("Saved checkpoint {} of session {session}.", s.seq());
            Ok(Exit::Done)
        }
        Err(TakeError::Busy) => {
            println!("A checkpoint of this session is being saved now.");
            Ok(Exit::Done)
        }
        Err(e) => Err(unexpected(e)),
    }
}

/// The tool for `--with`: an agent's word, or a name people use for it.
fn parse_tool(name: &str) -> Result<Agent, Failure> {
    let word = match name {
        "claude" => "claude-code",
        "agy" | "gemini" => "antigravity",
        "grok" | "grok-build" => "cursor",
        other => other,
    };
    Agent::parse(word).ok_or_else(|| {
        wrong(format!(
            "unknown tool `{name}`: use claude-code, codex, antigravity or grok"
        ))
    })
}

/// Whether the old session may still be running: its tool reported a turn or a wait within its
/// lease. A stopped session (usage limit, error) and a quiet one are not.
fn may_still_run(word: SessionWord) -> bool {
    matches!(word, SessionWord::Working | SessionWord::Waiting)
}

fn default_worktree(top: &Path, saved: &Saved) -> PathBuf {
    let name = top
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "work".into());
    let short: String = saved.facts.session.chars().take(8).collect();
    top.with_file_name(format!("{name}.continue-{short}-{}", saved.seq()))
}

fn continue_work(
    item: Option<String>,
    with: Option<String>,
    here: bool,
    worktree: Option<String>,
    print: bool,
) -> Done {
    let now = now();
    let tool = with.as_deref().map(parse_tool).transpose()?;
    let repo = here_repo()?;
    let shelf = shelf()?;
    let list = of_this_repository(&shelf, &repo, now);
    let mut store = open_store()?;
    let saved = match &item {
        Some(wanted) => list
            .into_iter()
            .find(|s| {
                item_matches(s, wanted)
                    || held_item(&mut store, &s.facts.session, now).is_some_and(|i| {
                        i.id == *wanted
                            || i.number
                                .is_some_and(|n| n.to_string() == wanted.trim_start_matches('#'))
                    })
            })
            .ok_or_else(|| {
                wrong(format!(
                    "no saved work for item {wanted} in this repository"
                ))
            })?,
        None => list
            .into_iter()
            .next()
            .ok_or_else(|| wrong("no saved work in this repository"))?,
    };
    let f = &saved.facts;
    let old = store.session(&f.session, now).ok();
    let item_ref = f
        .item
        .clone()
        .or_else(|| held_item(&mut store, &f.session, now));

    // The offer. The old agent keeps its claim until the new session's start hook accepts.
    // Nobody holding the item any more (its claim ended) leaves nothing to take over: the new
    // session takes the item by itself when it edits.
    let takeover = match &item_ref {
        Some(i) => match store.offer_takeover(&i.id, &f.session, TakeoverReason::Person, now) {
            Ok(t) => Some(t),
            Err(e) if e.code() == Some(rules::Code::WrongState) => None,
            Err(e) => return Err(store_failure(e)),
        },
        None => None,
    };

    // Where the new agent works.
    let old_folder = PathBuf::from(&f.folder);
    let may_run = old.as_ref().is_some_and(|s| may_still_run(s.word));
    let new_worktree = worktree.is_some() || (!here && (may_run || !old_folder.exists()));
    let (folder, drift) = if new_worktree {
        let path = worktree
            .filter(|w| !w.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| default_worktree(&repo.top, &saved));
        let base = f
            .code
            .base
            .as_deref()
            .ok_or_else(|| wrong("the saved work has no base commit; continue with --here"))?;
        let short: String = f.session.chars().take(8).collect();
        let branch = format!("agent-sync/continue-{short}-{}", saved.seq());
        restore::into_worktree(&old_folder, &saved.bundle(), base, &path, &branch)
            .or_else(|_| restore::into_worktree(&repo.top, &saved.bundle(), base, &path, &branch))
            .map_err(unexpected)?;
        (path, None)
    } else {
        let scratch = shelf
            .root()
            .join(format!(".continue-{}", std::process::id()));
        let drift = restore::drift(&old_folder, &scratch, &saved.bundle()).map_err(unexpected)?;
        (old_folder.clone(), Some(drift))
    };

    let agent = Agent::parse(&f.agent);
    let conversation = match (&f.transcript, agent) {
        (Some(path), Some(agent)) => transcript::read(agent, Path::new(path)),
        _ => Err(f
            .conversation_note
            .clone()
            .unwrap_or_else(|| "no conversation file was recorded".into())),
    };
    let h: Handover = handover::build(
        &handover::Context {
            facts: f,
            conversation,
            drift,
            folder: &folder,
        },
        &redactor_for(&folder),
    );
    let dir = handover::write(&folder, &h).map_err(unexpected)?;
    let takeover_id = takeover.as_ref().map(|t| t.id.clone()).unwrap_or_default();

    println!("Saved work: checkpoint {} of session {}.", f.seq, f.session);
    if new_worktree {
        println!("Code restored into a new worktree: {}", folder.display());
    } else {
        println!("Continuing in {}", folder.display());
    }
    println!("Handover: {}", dir.display());
    match &takeover {
        Some(t) => println!(
            "Takeover {} offered; the new session takes the item when it starts.",
            t.id
        ),
        None => println!("Nobody holds the work now: nothing to take over."),
    }

    let tools: Vec<Agent> = match tool {
        Some(t) => vec![t],
        None => Agent::ALL.to_vec(),
    };
    if tool.is_none() || print {
        println!("\nStart the next agent in that folder:");
        for t in tools {
            let l = handover::launch(t, &folder, &h.prompt, &takeover_id);
            if let Some(note) = &l.note {
                println!("  {note}");
            }
            println!(
                "  {}: cd {} && {}",
                t.label(),
                shell_quote(&folder),
                l.line()
            );
        }
        return Ok(Exit::Done);
    }
    let t = tools[0];
    let l = handover::launch(t, &folder, &h.prompt, &takeover_id);
    if !l.starts {
        if let Some(note) = &l.note {
            println!("{note}");
        }
        println!("cd {} && {}", shell_quote(&folder), l.line());
        return Ok(Exit::Done);
    }
    let mut cmd = std::process::Command::new(&l.program);
    cmd.args(&l.args).current_dir(&folder);
    for (k, v) in &l.env {
        cmd.env(k, v);
    }
    match cmd.status() {
        Ok(_) => Ok(Exit::Done),
        Err(e) => {
            println!(
                "Couldn't start {} ({e}). Run this instead:\ncd {} && {}",
                t.label(),
                shell_quote(&folder),
                l.line()
            );
            Ok(Exit::Done)
        }
    }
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

/// The item the session holds in the store, if any.
fn held_item(store: &mut store::Store, session: &str, now: Millis) -> Option<ItemRef> {
    let claim = store.held_claim(session, now).ok()??;
    let item = store.item(&claim.item_id, now).ok()?;
    Some(ItemRef {
        id: item.id,
        number: item.number,
        title: Some(item.title),
    })
}

fn confirm() -> Done {
    let id = std::env::var(TAKEOVER_VAR).map_err(|_| {
        wrong(format!(
            "{TAKEOVER_VAR} isn't set: run this from the session that continues the work"
        ))
    })?;
    let repo = here_repo()?;
    let restated = handover::read_restated(&repo.top).map_err(wrong)?;
    let mut store = open_store()?;
    let t = store
        .confirm_takeover(
            &id,
            &store::Restated {
                goal: restated.goal,
                done: restated.done,
                failed: restated.failed,
                next: restated.next,
                test_result: restated.test_result,
            },
            now(),
        )
        .map_err(store_failure)?;
    println!("Takeover {} confirmed: edits are allowed now.", t.id);
    Ok(Exit::Done)
}
