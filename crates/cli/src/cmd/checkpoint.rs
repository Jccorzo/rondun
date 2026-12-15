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
use checkpoint::handover::{self, Handover, TAKEOVER_VAR};
use checkpoint::redact::Redactor;
use checkpoint::{Saved, Shelf, Take, TakeError, restore, session_plan, transcript};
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
            here,
            worktree,
            print,
        } => continue_work(item, with, here, worktree, print),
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
    // A team's repository: the team server decides the takeover, and the work may come from
    // another machine.
    if let Some(row) = team_repository(&mut store, &repo, now)? {
        let wanted = match item.clone().or_else(|| {
            list.first()
                .and_then(|s| s.facts.item.as_ref().map(|i| i.id.clone()))
        }) {
            Some(w) => w,
            None => return Err(wrong("name the item to continue, such as 42")),
        };
        return continue_from_team(
            &mut store,
            &row,
            &repo,
            &wanted,
            Launch {
                tool,
                here,
                worktree,
                print,
            },
        );
    }
    let saved = match &item {
        Some(wanted) => list
            .into_iter()
            .find(|s| {
                s.facts.session == *wanted
                    || item_matches(s, wanted)
                    || held_item(&mut store, &s.facts.session, now).is_some_and(|i| {
                        i.id == *wanted
                            || i.number
                                .is_some_and(|n| n.to_string() == wanted.trim_start_matches('#'))
                    })
            })
            .ok_or_else(|| {
                wrong(format!(
                    "no saved work for item or session {wanted} in this repository"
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
        .or_else(|| held_item(&mut store, &f.session, now))
        .or_else(|| {
            let id = store.ensure_session_item(&f.session, now).ok()?;
            store.item(&id, now).ok().map(|i| ItemRef {
                id: i.id,
                number: i.number,
                title: Some(i.title),
            })
        });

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
        let branch = format!("rondun/continue-{short}-{}", saved.seq());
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
            plan: saved.plan().as_deref(),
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

    start_tool(tool, print, &folder, &h, &takeover_id)
}

/// How the next tool is started, as `continue` was asked.
struct Launch {
    tool: Option<Agent>,
    here: bool,
    worktree: Option<String>,
    print: bool,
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

/// `continue` in a team's repository (plan 01, 3.7): the takeover is offered on the team
/// server and recorded here for the hooks; the newest checkpoint is read from the server
/// (from this machine or another) and opened; the code goes into a new worktree, or into this
/// folder with `--here`; the handover is written and the tool starts with the takeover's id.
/// Its start hook accepts; the accept and the confirm reach the server through the outbox.
fn continue_from_team(
    store: &mut store::Store,
    row: &store::RepositoryRow,
    repo: &Repo,
    wanted: &str,
    launch: Launch,
) -> Done {
    use api::requests::{One, TakeoverOffer};
    use api::views::TakeoverView;
    use local_core::net::Reply;
    let now = now();
    // An item this machine never saw comes from the copy of the team's board.
    let item = store
        .team_item(&row.id, wanted, now)
        .map_err(|_| wrong(format!("no item {wanted} in this repository")))?;
    let shared = store
        .shared_id(&row.id, &item.id, now)
        .map_err(store_failure)?
        .unwrap_or_else(|| item.id.clone());
    let (Some(team), Some(team_repo)) = (&row.team_id, &row.team_repository_id) else {
        return Err(wrong("this repository's join isn't finished yet"));
    };
    let folders = folders()?;
    let secrets = platform::secrets::system(&folders).map_err(unexpected)?;
    let net = local_core::net::NetConfig::from_env().map_err(unexpected)?;
    let http = local_core::net::http_client(&net).map_err(unexpected)?;
    let server = local_core::config::signed_in_server(&folders, secrets.as_ref(), &http)
        .map_err(unexpected)?
        .ok_or_else(|| wrong("this machine isn't signed in: run `rondun sign-in` first"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(unexpected)?;

    // The offer. Nobody holding the item leaves nothing to take over: the code still comes.
    let id = store::new_id();
    let offer = TakeoverOffer {
        item: api::ItemId::new(&shared),
        reason: api::Word(TakeoverReason::Person),
    };
    let params = [team.as_str(), team_repo.as_str(), id.as_str()];
    let offered: Option<TakeoverView> = match runtime.block_on(
        server.route::<_, One<TakeoverView>>("takeover_offer", &params, None, Some(&offer)),
    ) {
        Reply::Done { answer, .. } => Some(answer.view),
        Reply::Refused { body, .. } if body.error.code.known() == Some(rules::Code::WrongState) => {
            None
        }
        Reply::Refused { body, .. } | Reply::NotMember(body) | Reply::UpdateRequired(body) => {
            let code = body.error.code.known();
            return Err(Failure(
                code.map(Exit::for_refusal).unwrap_or(Exit::Unexpected),
                format!("the team refused the takeover: {}", body.error.message),
            ));
        }
        Reply::SignedOut => return Err(wrong("this machine was signed out: sign in again")),
        Reply::NoAnswer(why) => {
            return Err(unexpected(format!("the team server didn't answer: {why}")));
        }
    };

    // The newest saved work of the item, opened.
    let incoming = runtime
        .block_on(local_core::upload::download(
            &server,
            team,
            team_repo,
            &api::ItemId::new(&shared),
        ))
        .map_err(|e| unexpected(format!("the saved work couldn't be read: {e:?}")))?
        .ok_or_else(|| wrong(format!("the team has no saved work for item {wanted}")))?;
    let mut facts: checkpoint::facts::Facts = serde_json::from_value(incoming.facts.clone())
        .map_err(|e| unexpected(format!("the saved work's facts: {e}")))?;
    // The facts name the item by the team's id; this machine knows it by its own.
    if let Some(i) = &mut facts.item {
        i.id = item.id.clone();
        i.number = item.number;
        i.title = Some(item.title.clone());
    }
    let session = incoming.checkpoint.session.as_str().to_owned();
    let seq = incoming.checkpoint.seq;
    let file = |name: &str| incoming.files.iter().find(|f| f.name == name);
    let bundle = file(checkpoint::capture::BUNDLE_FILE)
        .ok_or_else(|| unexpected("the saved work has no code bundle"))?;
    let shelf = shelf()?;
    let dir = shelf
        .root()
        .join(".incoming")
        .join(format!("{}-{seq}", short(&session)));
    std::fs::create_dir_all(&dir).map_err(unexpected)?;
    let bundle_path = dir.join(checkpoint::capture::BUNDLE_FILE);
    platform::replace_file(&bundle_path, &bundle.bytes).map_err(unexpected)?;
    // The plan travels in every sharing mode.
    let plan =
        file(checkpoint::shelf::PLAN_FILE).map(|f| String::from_utf8_lossy(&f.bytes).into_owned());
    let conversation = match file(checkpoint::shelf::CONVERSATION_FILE) {
        Some(f) => transcript::from_team(&f.bytes),
        None => Err(facts
            .conversation_note
            .clone()
            .unwrap_or_else(|| "this team stores code only, not conversations".into())),
    };

    // Where the new agent works.
    let base = facts
        .code
        .base
        .clone()
        .ok_or_else(|| wrong("the saved work has no base commit"))?;
    let branch = format!("rondun/continue-{}-{seq}", short(&session));
    let folder = if launch.here {
        restore::into_folder(&repo.top, &bundle_path, &base, &branch).map_err(wrong)?;
        repo.top.clone()
    } else {
        let path = launch
            .worktree
            .filter(|w| !w.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let name = repo
                    .top
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "work".into());
                repo.top
                    .with_file_name(format!("{name}.continue-{}-{seq}", short(&session)))
            });
        restore::into_worktree(&repo.top, &bundle_path, &base, &path, &branch)
            .map_err(|e| unexpected(format!("{e} (fetch the base commit {base} first)")))?;
        path
    };

    // The offer, recorded for this machine's hooks.
    if let Some(t) = &offered {
        store
            .record_team_offer(
                t.id.as_str(),
                &item.id,
                t.from_session.as_str(),
                t.reason.known().unwrap_or(TakeoverReason::Person),
                Millis(t.offered_until.0),
                now,
            )
            .map_err(store_failure)?;
    }

    let h: Handover = handover::build(
        &handover::Context {
            facts: &facts,
            conversation,
            // Restored just now: in this folder it is as it was at the checkpoint.
            drift: launch.here.then(Vec::new),
            folder: &folder,
            plan: plan.as_deref(),
        },
        &redactor_for(&folder),
    );
    let written = handover::write(&folder, &h).map_err(unexpected)?;
    println!("Saved work: checkpoint {seq} of session {session}, from the team.");
    if launch.here {
        println!("Code restored into this folder: {}", folder.display());
    } else {
        println!("Code restored into a new worktree: {}", folder.display());
    }
    println!("Handover: {}", written.display());
    match &offered {
        Some(t) => println!(
            "Takeover {} offered; the new session takes the item when it starts.",
            t.id.as_str()
        ),
        None => println!("Nobody holds the work now: nothing to take over."),
    }
    let takeover_id = offered
        .as_ref()
        .map(|t| t.id.as_str().to_owned())
        .unwrap_or_default();
    start_tool(launch.tool, launch.print, &folder, &h, &takeover_id)
}

fn short(session: &str) -> String {
    session.chars().take(8).collect()
}

/// Prints how to start the next tool, or starts it directly using its own sandbox and flags.
fn start_tool(
    tool: Option<Agent>,
    print: bool,
    folder: &Path,
    h: &Handover,
    takeover_id: &str,
) -> Done {
    let tools: Vec<Agent> = match tool {
        Some(t) => vec![t],
        None => Agent::ALL.to_vec(),
    };
    if tool.is_none() || print {
        for t in tools {
            let l = checkpoint::launch::manual(t, folder, &h.prompt, takeover_id);
            if let Some(note) = &l.note {
                println!("  {note}");
            }
            println!(
                "  {}: cd {} && {}",
                t.label(),
                shell_quote(folder),
                l.line()
            );
        }
        return Ok(Exit::Done);
    }
    let t = tools[0];
    let exe = local_core::continue_work::find_executable(t).ok_or_else(|| {
        wrong(format!(
            "{} was not found on this computer. Use --print for manual instructions.",
            t.label()
        ))
    })?;
    let l = checkpoint::launch::direct(t, folder, &h.prompt, takeover_id, exe.parent())
        .map_err(|e| unexpected(format!("Could not write the launch script: {e}")))?;
    if let Some(note) = &l.note {
        println!("{note}");
    }
    let status = std::process::Command::new("/bin/sh")
        .arg(&l.script)
        .current_dir(folder)
        .status()
        .map_err(|e| unexpected(format!("Could not start {}: {e}", t.label())))?;
    if status.success() {
        Ok(Exit::Done)
    } else {
        Err(unexpected(format!(
            "{} exited with status {}.",
            t.label(),
            status.code().unwrap_or(1)
        )))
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
    let t = store
        .confirm_takeover(
            &id,
            &store::Restated {
                goal: restated.goal,
                done: restated.done,
                failed: restated.failed,
                next: restated.next,
                test_result: restated.test_result,
                plan: restated.plan,
            },
            now(),
        )
        .map_err(store_failure)?;
    println!("Takeover {} confirmed: edits are allowed now.", t.id);
    Ok(Exit::Done)
}
