//! `sign-in`, `sign-out`, `join` and `leave` (plan 01, 2 and 3.2). Owner: the team area.
//!
//! - `sign-in` shows a code to approve in the browser and keeps the machine token in the
//!   system's secret store, and the server's address beside the store.
//! - `sign-out` forgets the token. The repositories and their records stay.
//! - `join <team>` shows the exact list of open work that will be shared, and on yes moves the
//!   repository's home to the team (`machine → joining`); the core sends it, and this command
//!   sends it at once too when the server answers.
//! - `join <team>` in a repository that team has already (its move was refused for that, or a
//!   new repository's card asks) uses the team's copy, as the app's "Work on it in <team>" does.
//! - `leave` sends what still waits, then moves the home back to this machine; copies of
//!   teammates' records are deleted, your own stay. While a move of it waits, it is refused.
//! - `join <team> --all` and `move <team>` show one list (every repository of this machine not
//!   in a team yet, or this repository and the others of its project), ask once, and start a
//!   join or a move for each (`local_core::join_all`); one refused stops no other.
//! - `new-repositories` says where new repositories go once this machine is signed in, or
//!   changes it (a machine setting, as in the app's settings).

use super::Exit;
use super::hook::repo;
use api::local::{AccountAnswer, SignInLine};
use local_core::config;
use local_core::daemon::system_now;
use local_core::net::{NetConfig, Server, http_client};
use local_core::signin::{POLL_EVERY, Shown, SignInError, machine_name, sign_in_and_keep};
use local_core::stored::StoreLocal;
use local_core::sync::{Stop, Sync};
use platform::Folders;
use platform::secrets::Secrets;
use rules::ClosedList;
use rules::attention::TeamCopyAnswer;
use rules::item::ItemStatus;
use rules::moves::{JoinAllOutcome, MoveHistory};
use rules::repository::{Home, JoinAsk, JoinFrom};
use rules::settings::NewRepositories;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use store::{RepositorySpec, Store};

/// How long `join` and `leave` wait for the server before leaving it to the core.
const SEND_WAIT: Duration = Duration::from_secs(20);

#[derive(clap::Subcommand)]
pub enum Command {
    /// Connect this machine to the team server with a code you approve in the browser.
    SignIn {
        /// The team server's address (kept for next time).
        #[arg(long)]
        server: Option<String>,
        /// The name teammates see for this machine.
        #[arg(long)]
        name: Option<String>,
        /// Print one JSON line per step (api::local::SignInLine), for the desktop app.
        #[arg(long)]
        json: bool,
    },
    /// Sign this machine out.
    SignOut,
    /// Say whether this machine is signed in, as whom, and in which teams.
    Account {
        /// Print api::local::AccountAnswer as JSON, for the desktop app.
        #[arg(long)]
        json: bool,
    },
    /// Move this repository's home to a team: its name, or its id from the web app.
    Join {
        team: String,
        /// Share the list without asking.
        #[arg(long)]
        yes: bool,
        /// Every repository on this machine that isn't in a team yet, in one list.
        #[arg(long)]
        all: bool,
        /// Teammates see past sessions too, not only work from now on.
        #[arg(long)]
        with_history: bool,
    },
    /// Move this repository, with the other repositories of its project, from your own
    /// workspace to a team.
    Move {
        team: String,
        /// Move without asking.
        #[arg(long)]
        yes: bool,
        /// Teammates see past sessions too, not only work from now on.
        #[arg(long)]
        with_history: bool,
    },
    /// Leave the team; your own records stay on this machine.
    Leave,
    /// Say where new repositories go once this machine is signed in, or change it: `cloud`
    /// (your own workspace) or `machine` (this machine only).
    NewRepositories { to: Option<String> },
    /// Manage teams from the terminal.
    Team {
        #[command(subcommand)]
        what: TeamCommand,
    },
}

#[derive(clap::Subcommand)]
pub enum TeamCommand {
    /// Create a new shared team.
    Create {
        /// The team's name.
        name: String,
    },
}

/// What the team commands need from outside: folders, secrets, the folder they run in, and
/// the person at the terminal.
pub struct Env<'a> {
    pub folders: &'a Folders,
    pub secrets: &'a dyn Secrets,
    pub net: NetConfig,
    pub cwd: &'a Path,
    pub out: &'a mut dyn Write,
    /// The person's answer to a question; `None` when nobody can answer (no terminal).
    pub ask: &'a mut dyn FnMut(&str) -> Option<bool>,
}

pub fn run(cmd: Command) -> Exit {
    let folders = match Folders::from_env() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("rondun: {e}");
            return Exit::Unexpected;
        }
    };
    let net = match NetConfig::from_env() {
        Ok(n) => n,
        Err(e) => {
            eprintln!("rondun: {e}");
            return Exit::Unexpected;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let secrets = match platform::secrets::system(&folders) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("rondun: {e}");
            return Exit::Unexpected;
        }
    };
    let mut stdout = std::io::stdout();
    let mut ask = |question: &str| -> Option<bool> {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            return None;
        }
        print!("{question} [y/N] ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).ok()?;
        Some(matches!(line.trim(), "y" | "Y" | "yes"))
    };
    let mut env = Env {
        folders: &folders,
        secrets: secrets.as_ref(),
        net,
        cwd: &cwd,
        out: &mut stdout,
        ask: &mut ask,
    };
    run_with(cmd, &mut env)
}

/// Runs a command in `env`.
pub fn run_with(cmd: Command, env: &mut Env<'_>) -> Exit {
    match outcome(cmd, env) {
        Ok(exit) => exit,
        Err((exit, message)) => {
            eprintln!("rondun: {message}");
            exit
        }
    }
}

/// Runs a command in `env`; a refusal comes back with its words, unprinted.
fn outcome(cmd: Command, env: &mut Env<'_>) -> Outcome {
    match cmd {
        Command::SignIn { server, name, json } => sign_in_command(env, server, name, json),
        Command::SignOut => sign_out(env),
        Command::Account { json } => account(env, json),
        Command::Join {
            team,
            yes,
            all,
            with_history,
        } => {
            let history = history_of(with_history);
            if all {
                join_many(env, &team, List::Everything, history, yes)
            } else {
                join(env, &team, history, yes)
            }
        }
        Command::Move {
            team,
            yes,
            with_history,
        } => join_many(env, &team, List::ThisProject, history_of(with_history), yes),
        Command::Leave => leave(env),
        Command::NewRepositories { to } => new_repositories(env, to.as_deref()),
        Command::Team {
            what: TeamCommand::Create { name },
        } => team_create(env, &name),
    }
}

type Outcome = Result<Exit, (Exit, String)>;

fn unexpected(e: impl std::fmt::Display) -> (Exit, String) {
    (Exit::Unexpected, e.to_string())
}

/// A store error: a refusal exits with its code and words, anything else is unexpected.
fn refused(e: store::StoreError) -> (Exit, String) {
    match e.code() {
        Some(code) => (Exit::for_refusal(code), e.to_string()),
        None => unexpected(e),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, (Exit, String)> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(unexpected)
}

fn open_store(folders: &Folders) -> Result<Store, (Exit, String)> {
    folders.create().map_err(unexpected)?;
    Store::open(&folders.data().join(store::FILE_NAME)).map_err(unexpected)
}

fn sign_in_command(
    env: &mut Env<'_>,
    server: Option<String>,
    name: Option<String>,
    json: bool,
) -> Outcome {
    let line = |out: &mut dyn Write, line: &SignInLine| {
        let _ = writeln!(out, "{}", serde_json::to_string(line).expect("JSON"));
    };
    let url = match config::sign_in_url(env.folders, server.as_deref()) {
        Ok(url) => url,
        Err(e) => {
            if json {
                line(env.out, &SignInLine::Failed { message: e.clone() });
            }
            return Err((Exit::WrongUse, e));
        }
    };
    let out = &mut *env.out;
    let signed = runtime()?.block_on(sign_in_and_keep(
        env.folders,
        env.secrets,
        &env.net,
        &url,
        &machine_name(name),
        POLL_EVERY,
        |shown| match shown {
            Shown::Code(code) if json => line(
                out,
                &SignInLine::Code {
                    code: code.code.clone(),
                    approve_url: code.approve_url.clone(),
                    expires_at: code.expires_at,
                },
            ),
            Shown::Code(code) => {
                let _ = writeln!(
                    out,
                    "{}",
                    rules::words::fill(
                        rules::people::SIGN_IN_OPEN_PAGE,
                        &[("url", &code.approve_url), ("code", &code.code)],
                    )
                );
            }
            Shown::NewMachine { .. } if json => line(out, &SignInLine::NewMachine),
            Shown::NewMachine { .. } => {
                let _ = writeln!(
                    out,
                    "This machine was removed from the team, so it signs in as a new machine. \
                     Approve the new code."
                );
            }
        },
    ));
    let ended = match signed {
        Ok(token) => Ok(token),
        Err(SignInError::NoAnswer(why)) => Err((
            Exit::ServerNotReached,
            format!("the team server didn't answer: {why}"),
        )),
        Err(e @ SignInError::Local(_)) => Err(unexpected(e)),
        Err(e) => Err((Exit::Conflict, e.to_string())),
    };
    if json {
        if let Err((_, message)) = &ended {
            line(
                env.out,
                &SignInLine::Failed {
                    message: message.clone(),
                },
            );
        }
        // How it stands now, read as `account` reads it.
        if let Ok(now) = account_answer(env) {
            line(env.out, &SignInLine::Account(now));
        }
    }
    let token = ended?;
    if !json {
        let _ = writeln!(env.out, "Signed in as {}.", token.person.name);
    }
    Ok(Exit::Done)
}

/// This machine's sign-in: the token in the secret store, the saved address, and what the
/// server says about the token. Only `account` and the end of `sign-in --json` read it.
fn account_answer(env: &Env<'_>) -> Result<AccountAnswer, (Exit, String)> {
    if config::token(env.secrets).map_err(unexpected)?.is_none() {
        return Ok(AccountAnswer::SignedOut);
    }
    let Some(server) = config::server_url(env.folders).map_err(|e| (Exit::WrongUse, e))? else {
        // A token with no address can't be used: the core treats it as signed out.
        return Ok(AccountAnswer::SignedOut);
    };
    let Some(signed) = config::signed_in_server(
        env.folders,
        env.secrets,
        &http_client(&env.net).map_err(unexpected)?,
    )
    .map_err(unexpected)?
    else {
        return Ok(AccountAnswer::SignedOut);
    };
    let reply: local_core::net::Reply<api::requests::MeAnswer> =
        runtime()?.block_on(signed.route::<(), _>("me", &[], None, None));
    Ok(match reply {
        local_core::net::Reply::Done { answer, .. } => {
            cache_me(env.folders, &answer);
            AccountAnswer::SignedIn { server, me: answer }
        }
        local_core::net::Reply::SignedOut => AccountAnswer::Refused { server },
        local_core::net::Reply::NoAnswer(why) => AccountAnswer::NoAnswer { server, why },
        local_core::net::Reply::Refused { body, .. }
        | local_core::net::Reply::NotMember(body)
        | local_core::net::Reply::UpdateRequired(body) => AccountAnswer::NoAnswer {
            server,
            why: body.error.message,
        },
    })
}

fn account(env: &mut Env<'_>, json: bool) -> Outcome {
    let answer = account_answer(env)?;
    if json {
        let _ = writeln!(env.out, "{}", serde_json::to_string(&answer).expect("JSON"));
        return Ok(Exit::Done);
    }
    let _ = match &answer {
        AccountAnswer::SignedOut => {
            writeln!(env.out, "This machine isn't signed in: rondun sign-in")
        }
        AccountAnswer::SignedIn { server, me } => {
            let _ = writeln!(env.out, "Signed in as {} on {server}.", me.person.name);
            if me.teams.is_empty() {
                writeln!(
                    env.out,
                    "In no team yet: make one, or open an invitation, in the web app."
                )
            } else {
                let teams: Vec<String> = me
                    .teams
                    .iter()
                    .map(|t| format!("{} ({})", t.name, t.role.as_str()))
                    .collect();
                writeln!(env.out, "Teams: {}", teams.join(", "))
            }
        }
        AccountAnswer::Refused { server } => writeln!(
            env.out,
            "{server} no longer takes this machine's sign-in: rondun sign-in"
        ),
        AccountAnswer::NoAnswer { server, why } => {
            writeln!(
                env.out,
                "Signed in on {server}, but it didn't answer: {why}"
            )
        }
    };
    Ok(Exit::Done)
}

fn sign_out(env: &mut Env<'_>) -> Outcome {
    let had = local_core::signin::sign_out(env.folders, env.secrets).map_err(unexpected)?;
    // The core does it too, when it runs.
    let data = env.folders.data().join(store::FILE_NAME);
    if data.exists()
        && let Ok(mut store) = Store::open(&data)
    {
        let _ = store.set_person(None, system_now());
    }
    let _ = writeln!(
        env.out,
        "{}",
        if had {
            "Signed out. Your repositories and records stay on this machine."
        } else {
            "This machine wasn't signed in."
        }
    );
    Ok(Exit::Done)
}

/// The repository of the folder the command runs in, made in the store if new.
fn this_repository(
    env: &Env<'_>,
    store: &mut Store,
) -> Result<store::RepositoryRow, (Exit, String)> {
    let found = repo::find_with_store(env.cwd, env.folders).ok_or_else(|| {
        (
            Exit::WrongUse,
            "run this inside a git repository or a folder linked with rondun".to_owned(),
        )
    })?;
    let row = store
        .ensure_repository(
            &RepositorySpec {
                root_key: found.root_key,
                name: found.name,
            },
            system_now(),
        )
        .map_err(unexpected)?;
    let _ = store.record_checkout(&row.id, &found.root.to_string_lossy(), system_now());
    Ok(row)
}

/// One send round now, at most [`SEND_WAIT`]; the core sends later otherwise.
fn send_now(local: Arc<StoreLocal>, server: Server) -> Result<Result<(), Stop>, (Exit, String)> {
    runtime()?.block_on(async move {
        match tokio::time::timeout(SEND_WAIT, Sync::new(local, server).round()).await {
            Ok(Ok(_)) => Ok(Ok(())),
            Ok(Err(stop)) => Ok(Err(stop)),
            Err(_) => Ok(Err(Stop::NoAnswer("no answer in time".into()))),
        }
    })
}

fn signed_in(env: &Env<'_>) -> Result<Server, (Exit, String)> {
    let http = http_client(&env.net).map_err(unexpected)?;
    config::signed_in_server(env.folders, env.secrets, &http)
        .map_err(unexpected)?
        .ok_or_else(|| (Exit::WrongUse, "sign in first: rondun sign-in".to_owned()))
}

/// Keeps who is signed in, and their teams.
fn cache_me(folders: &Folders, me: &api::requests::MeAnswer) {
    let Ok(mut store) = Store::open(&folders.data().join(store::FILE_NAME)) else {
        return;
    };
    let now = system_now();
    let rows: Vec<store::TeamCacheRow> = me
        .teams
        .iter()
        .map(|t| store::TeamCacheRow::of_view(t, now))
        .collect();
    let _ = store.save_teams(&rows, now);
    let _ = store.set_person(Some(me.person.id.as_str()), now);
}

fn cache_one_team(folders: &Folders, team: &api::views::TeamView) {
    let Ok(mut store) = Store::open(&folders.data().join(store::FILE_NAME)) else {
        return;
    };
    let now = system_now();
    let row = store::TeamCacheRow::of_view(team, now);
    let _ = store.upsert_team(&row, now);
}

/// Resolves a team name or id to its UUID using `GET /v0/me` (or the local cache when offline).
pub(crate) fn resolve_team_id(folders: &Folders, given: &str) -> Result<String, (Exit, String)> {
    let net = NetConfig::from_env().map_err(unexpected)?;
    let secrets = platform::secrets::system(folders).map_err(unexpected)?;
    let http = http_client(&net).map_err(unexpected)?;
    if let Some(server) =
        config::signed_in_server(folders, secrets.as_ref(), &http).map_err(unexpected)?
    {
        return team_id(folders, &server, given);
    }
    if let Ok(mut store) = Store::open(&folders.data().join(store::FILE_NAME))
        && let Ok(cached) = store.cached_teams(system_now())
    {
        if let Some(t) = cached.iter().find(|t| t.id == given) {
            return Ok(t.id.clone());
        }
        let named: Vec<_> = cached.iter().filter(|t| t.name == given).collect();
        if let [one] = named.as_slice() {
            return Ok(one.id.clone());
        }
    }
    Ok(given.to_owned())
}

fn team_create(env: &mut Env<'_>, name: &str) -> Outcome {
    let name = name.trim();
    if name.is_empty() {
        return Err((Exit::WrongUse, "give a name for the new team".to_owned()));
    }
    let server = signed_in(env)?;
    let id = local_core::files::new_id();
    let req = api::requests::TeamCreate {
        name: name.to_owned(),
    };
    let reply: local_core::net::Reply<api::requests::One<api::views::TeamView>> = runtime()?
        .block_on(server.for_surface(local_core::net::Surface::Command).route(
            "team_create",
            &[&id],
            None,
            Some(&req),
        ));
    match reply {
        local_core::net::Reply::Done { answer, .. } => {
            cache_one_team(env.folders, &answer.view);
            let _ = writeln!(
                env.out,
                "Created team {} ({}).",
                answer.view.name,
                answer.view.id.as_str()
            );
            Ok(Exit::Done)
        }
        local_core::net::Reply::SignedOut => Err((
            Exit::WrongUse,
            "the server says this machine is signed out: rondun sign-in".to_owned(),
        )),
        local_core::net::Reply::NoAnswer(why) => Err((
            Exit::ServerNotReached,
            format!("the team server didn't answer: {why}"),
        )),
        local_core::net::Reply::Refused { body, .. }
        | local_core::net::Reply::NotMember(body)
        | local_core::net::Reply::UpdateRequired(body) => Err((Exit::Conflict, body.error.message)),
    }
}

/// The id of the team `given` names: one of the person's teams (`GET /v0/me`) by its id or
/// its name. Two teams with that name are refused, with their ids. A server that doesn't answer
/// leaves `given` as the id: the join waits in the outbox, and the team decides.
fn team_id(folders: &Folders, server: &Server, given: &str) -> Result<String, (Exit, String)> {
    let reply: local_core::net::Reply<api::requests::MeAnswer> =
        runtime()?.block_on(server.route::<(), _>("me", &[], None, None));
    let me = match reply {
        local_core::net::Reply::Done { answer, .. } => {
            cache_me(folders, &answer);
            answer
        }
        local_core::net::Reply::SignedOut => {
            return Err((
                Exit::WrongUse,
                "the server says this machine is signed out: rondun sign-in".to_owned(),
            ));
        }
        _ => return Ok(given.to_owned()),
    };
    if let Some(t) = me.teams.iter().find(|t| t.id.as_str() == given) {
        return Ok(t.id.as_str().to_owned());
    }
    let named: Vec<_> = me.teams.iter().filter(|t| t.name == given).collect();
    match named.as_slice() {
        [one] => Ok(one.id.as_str().to_owned()),
        [] => Err((
            Exit::WrongUse,
            if me.teams.is_empty() {
                format!("you aren't in a team called {given}; you aren't in any team yet")
            } else {
                format!(
                    "you aren't in a team called {given}; your teams: {}",
                    me.teams
                        .iter()
                        .map(|t| t.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            },
        )),
        many => Err((
            Exit::WrongUse,
            format!(
                "{given} names {} teams; give its id: {}",
                many.len(),
                many.iter()
                    .map(|t| t.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

fn history_of(with_history: bool) -> MoveHistory {
    if with_history {
        MoveHistory::All
    } else {
        MoveHistory::FromNow
    }
}

fn join(env: &mut Env<'_>, team: &str, history: MoveHistory, yes: bool) -> Outcome {
    let server = signed_in(env)?;
    let team_id = team_id(env.folders, &server, team)?;
    let given = team.to_owned();
    let team = team_id.as_str();
    let mut store = open_store(env.folders)?;
    let repo = this_repository(env, &mut store)?;
    // The team has this repository already (its move was refused for that, or a new
    // repository's card asks): it joins the team's copy, as the app's "Work on it in <team>"
    // does, through the same store write.
    let copy = repo
        .team_copy
        .clone()
        .filter(|c| c.team.as_str() == team && repo.team_id.as_deref() != Some(team));
    if copy.is_none()
        && in_own_workspace(&mut store, &repo)
        && repo.team_id.as_deref() != Some(team)
    {
        // In the person's own workspace: it moves, with its project.
        drop(store);
        return join_many(env, &given, List::ThisProject, history, yes);
    }
    let shown = copy.as_ref().map_or(given, |c| c.team_name.clone());
    if copy.is_none() && repo.home != Home::Machine {
        let _ = writeln!(env.out, "{} is already shared with a team.", repo.name);
        return Ok(Exit::Done);
    }
    // The exact list: open work is shared; done and held-back items stay here.
    let items = store.items(&repo.id, system_now()).map_err(unexpected)?;
    let chosen: Vec<_> = items
        .iter()
        .filter(|i| !matches!(i.status, ItemStatus::Done | ItemStatus::Held))
        .collect();
    let _ = writeln!(
        env.out,
        "Joining {} to team {shown} shares {} open item{}:",
        repo.name,
        chosen.len(),
        if chosen.len() == 1 { "" } else { "s" }
    );
    for i in &chosen {
        let _ = match i.number {
            Some(n) => writeln!(env.out, "  #{n} {}", i.title),
            None => writeln!(env.out, "  {}", i.title),
        };
    }
    let _ = writeln!(
        env.out,
        "{}",
        match history {
            MoveHistory::FromNow =>
                "Old work, code and conversations are not shared. Your sessions from now on are.",
            MoveHistory::All =>
                "Done items and past sessions are shared too. Code and conversations are not.",
        }
    );
    if !yes {
        match (env.ask)("Share this list?") {
            Some(true) => {}
            Some(false) => {
                let _ = writeln!(env.out, "Nothing was shared.");
                return Ok(Exit::Done);
            }
            None => {
                return Err((
                    Exit::WrongUse,
                    "nobody can answer here: add --yes to share this list".to_owned(),
                ));
            }
        }
    }
    match &copy {
        Some(c) => {
            store
                .answer_team_copy(
                    &repo.id,
                    TeamCopyAnswer::Team,
                    Some(team),
                    history,
                    system_now(),
                )
                .map_err(refused)?;
            let _ = writeln!(
                env.out,
                "{}",
                rules::moves::using_team_copy_line(&c.team_name)
            );
        }
        None => {
            let ids: Vec<String> = chosen.iter().map(|i| i.id.clone()).collect();
            if let Err(e) = store.start_join_with(&repo.id, team, &ids, history, system_now()) {
                let asked = Asked {
                    given: &shown,
                    team,
                    history,
                    yes,
                };
                return decide_again(env, store, server, &repo.id, asked, e);
            }
        }
    }
    let local = Arc::new(StoreLocal::new(store, system_now));
    let sent = send_now(local.clone(), server)?;
    let home = local
        .with(|s, now| s.repository(&repo.id, now))
        .map_err(unexpected)?
        .home;
    match (sent, home) {
        (Ok(()), Home::Team) => {
            let _ = writeln!(env.out, "Joined. Teammates see this repository's work now.");
            Ok(Exit::Done)
        }
        (Err(Stop::NoAnswer(why)), _) => {
            let _ = writeln!(
                env.out,
                "The list waits on this machine; the core sends it when the server answers."
            );
            Err((
                Exit::ServerNotReached,
                format!("the team server didn't answer: {why}"),
            ))
        }
        (Err(Stop::SignedOut), _) => Err((
            Exit::WrongUse,
            "the server says this machine is signed out: rondun sign-in".to_owned(),
        )),
        // 426: nothing more goes out until rondun is updated, so the join can't finish.
        (Err(Stop::UpdateRequired(body)), _) => {
            let _ = writeln!(
                env.out,
                "The list waits on this machine; it goes out once rondun is updated."
            );
            Err((
                Exit::for_refusal(rules::Code::UpdateRequired),
                format!(
                    "{}: {}",
                    rules::ClosedList::label(rules::Code::UpdateRequired),
                    body.error.message
                ),
            ))
        }
        (Err(Stop::Local(e)), _) => Err(unexpected(e)),
        (_, Home::Machine) => Err((
            Exit::Conflict,
            "the server refused: you aren't a member of that team".to_owned(),
        )),
        (_, _) => {
            let _ = writeln!(env.out, "Joining: the rest goes out with the core.");
            Ok(Exit::Done)
        }
    }
}

/// What the person asked `join` for: the team as they gave it and its id, the history, and
/// whether `--yes` answered every question.
struct Asked<'a> {
    given: &'a str,
    team: &'a str,
    history: MoveHistory,
    yes: bool,
}

/// A send that stopped, as the command's exit and words.
fn stopped(stop: Stop) -> (Exit, String) {
    match stop {
        Stop::NoAnswer(why) => (
            Exit::ServerNotReached,
            format!("the team server didn't answer: {why}"),
        ),
        Stop::SignedOut => (
            Exit::WrongUse,
            "the server says this machine is signed out: rondun sign-in".to_owned(),
        ),
        Stop::UpdateRequired(body) => (
            Exit::for_refusal(rules::Code::UpdateRequired),
            format!(
                "{}: {}",
                rules::Code::UpdateRequired.label(),
                body.error.message
            ),
        ),
        Stop::Local(e) => unexpected(e),
    }
}

/// Whether the team the repository is in (or joining, or leaving) is the person's own
/// workspace, as the cached teams say.
fn own_workspace(store: &mut Store, repo: &store::RepositoryRow) -> bool {
    store
        .cached_teams(system_now())
        .unwrap_or_default()
        .iter()
        .any(|t| t.is_personal && Some(t.id.as_str()) == repo.team_id.as_deref())
}

/// The join's write was refused after the person's yes: the repository changed while they
/// were answering. `join` chose its way from what it read before the question, so it looks
/// again and goes on from where the repository is now, never from that first read.
///
/// - Put in the person's own workspace meanwhile (the core places a new repository there): it
///   moves instead, through `move`'s own list and question. The list and the history differ
///   from the join's, so the first yes is not taken for the second.
/// - Joining the workspace, not answered yet: that join is sent first; without an answer the
///   command says what waits and what to run once it is in.
/// - Anywhere else: the refusal, in the words of where it is now.
fn decide_again(
    env: &mut Env<'_>,
    store: Store,
    server: Server,
    repository: &str,
    asked: Asked<'_>,
    refusal: store::StoreError,
) -> Outcome {
    if !matches!(
        refusal.code(),
        Some(rules::Code::WrongState | rules::Code::Stale)
    ) {
        return Err(refused(refusal));
    }
    let argument = rules::moves::team_argument(asked.given, asked.team);
    let local = Arc::new(StoreLocal::new(store, system_now));
    let read = |local: &StoreLocal| {
        local
            .with(|s, now| s.repository(repository, now))
            .map_err(unexpected)
    };
    let mut row = read(&local)?;
    if row.home == Home::Joining
        && row.team_id.as_deref() != Some(asked.team)
        && local.with(|s, _| own_workspace(s, &row))
    {
        let sent = send_now(local.clone(), server)?;
        row = read(&local)?;
        if row.home == Home::Joining {
            let _ = writeln!(
                env.out,
                "rondun put {} in your own workspace while you were answering. That waits for \
                 the server; once it is in, move it: rondun move {argument}",
                row.name
            );
            return Err(match sent {
                Err(stop) => stopped(stop),
                Ok(()) => (
                    Exit::ServerNotReached,
                    "the team server hasn't answered the workspace's join yet".to_owned(),
                ),
            });
        }
    }
    let in_workspace = local.with(|s, _| in_own_workspace(s, &row));
    if in_workspace && row.team_id.as_deref() != Some(asked.team) {
        let _ = writeln!(
            env.out,
            "rondun put {} in your own workspace while you were answering, so it moves to {} \
             instead.",
            row.name, asked.given
        );
        drop(local);
        return join_many(
            env,
            asked.given,
            List::ThisProject,
            asked.history,
            asked.yes,
        );
    }
    let own = local.with(|s, _| own_workspace(s, &row));
    let from = JoinFrom::of(row.team_id.as_deref(), own, asked.team, &argument);
    match rules::repository::join_ask(row.home, from) {
        Err(why) => Err((Exit::for_refusal(why.code), why.message)),
        Ok(JoinAsk::AlreadyThere) => {
            let _ = writeln!(env.out, "{} is already shared with a team.", row.name);
            Ok(Exit::Done)
        }
        // On this machine only again (its other join was refused): nothing was shared, and
        // the person runs the join again from what it is now.
        Ok(JoinAsk::Start) => Err((
            Exit::for_refusal(rules::Code::Stale),
            rules::Code::Stale.label().to_owned(),
        )),
    }
}

/// Which repositories `join --all` and `move` put in their one list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum List {
    /// Every repository of this machine at home here or in the person's own workspace.
    Everything,
    /// The repository of this folder and the other repositories of its project.
    ThisProject,
}

/// Whether the repository is in the person's own workspace, as the cached teams say.
fn in_own_workspace(store: &mut Store, repo: &store::RepositoryRow) -> bool {
    repo.home == Home::Team && own_workspace(store, repo)
}

/// One list, one question, then a join or a move for each repository; what happened to each is
/// printed on its own line. A refused one stops no other; the exit is the first refusal's.
fn join_many(
    env: &mut Env<'_>,
    team: &str,
    list: List,
    history: MoveHistory,
    yes: bool,
) -> Outcome {
    let server = signed_in(env)?;
    // Reads `GET /v0/me` too, so the cached teams and their clouds are fresh.
    let team_id = team_id(env.folders, &server, team)?;
    let mut store = open_store(env.folders)?;
    let now = system_now();
    let teams = store.cached_teams(now).map_err(unexpected)?;
    let target = teams.iter().find(|t| t.id == team_id);
    let to_name = target.map_or(team, |t| t.name.as_str()).to_owned();
    let to_personal = target.is_some_and(|t| t.is_personal);
    let chosen: Vec<store::RepositoryRow> = match list {
        List::Everything => {
            let all = store.repositories(now).map_err(unexpected)?;
            let mut chosen = Vec::new();
            for r in all {
                if r.team_id.as_deref() != Some(team_id.as_str())
                    && (r.home == Home::Machine || in_own_workspace(&mut store, &r))
                {
                    chosen.push(r);
                }
            }
            chosen
        }
        List::ThisProject => {
            let here = this_repository(env, &mut store)?;
            let mut ids = vec![here.id.clone()];
            if let Some(p) = store.project_of(&here.id).map_err(unexpected)? {
                for id in store.project_repositories(&p.id).map_err(unexpected)? {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
            let mut rows = Vec::new();
            for id in &ids {
                rows.push(store.repository(id, now).map_err(unexpected)?);
            }
            rows
        }
    };
    if chosen.is_empty() {
        let _ = writeln!(
            env.out,
            "Nothing to move: every repository on this machine is in a team already."
        );
        return Ok(Exit::Done);
    }
    let _ = writeln!(env.out, "To {to_name}:");
    for r in &chosen {
        let from = if r.home == Home::Machine {
            let open = store
                .items(&r.id, now)
                .unwrap_or_default()
                .iter()
                .filter(|i| !matches!(i.status, ItemStatus::Done | ItemStatus::Held))
                .count();
            format!(
                "from this machine, {open} open item{}",
                if open == 1 { "" } else { "s" }
            )
        } else if r.team_id.as_deref() == Some(team_id.as_str()) {
            rules::moves::JoinAllOutcome::AlreadyThere
                .label()
                .to_lowercase()
        } else {
            "from your own workspace".to_owned()
        };
        let _ = writeln!(env.out, "  {}: {from}", r.name);
    }
    let _ = writeln!(
        env.out,
        "{}",
        if to_personal || history == MoveHistory::All {
            "Done items and past sessions go too. Code and conversations stay on this machine."
        } else {
            "Only work from now on is shared; what was closed before stays yours. Code and \
             conversations stay on this machine."
        }
    );
    if !yes {
        match (env.ask)("Move these?") {
            Some(true) => {}
            Some(false) => {
                let _ = writeln!(env.out, "Nothing moved.");
                return Ok(Exit::Done);
            }
            None => {
                return Err((
                    Exit::WrongUse,
                    "nobody can answer here: add --yes to move these".to_owned(),
                ));
            }
        }
    }
    let req = api::local::LocalJoinAll {
        team: api::TeamId::new(&team_id),
        repositories: chosen
            .iter()
            .map(|r| api::RepositoryId::new(&r.id))
            .collect(),
        share_projects: false,
        history: Some(history.into()),
    };
    let results = local_core::join_all::join_all(
        &mut store,
        Some(env.folders),
        &req,
        rules::actions::Surface::Command,
        now,
    );
    // What was started goes out now, for at most [`SEND_WAIT`]; the core sends it otherwise.
    let local = Arc::new(StoreLocal::new(store, system_now));
    let started = |o: JoinAllOutcome| results.iter().any(|r| r.outcome.known() == Some(o));
    let mut stop = None;
    if started(JoinAllOutcome::Joining)
        && let Err(s) = send_now(local.clone(), server.clone())?
    {
        stop = Some(s);
    }
    if stop.is_none() && started(JoinAllOutcome::Moving) {
        let waits = local_core::cloud_wait::CloudWaits::default();
        let l = local.clone();
        let sent = runtime()?.block_on(async {
            tokio::time::timeout(
                SEND_WAIT,
                local_core::homes::pass(l.as_ref(), &server, &waits, system_now()),
            )
            .await
        });
        match sent {
            Ok(Ok(_)) => {}
            Ok(Err(s)) => stop = Some(s),
            Err(_) => stop = Some(Stop::NoAnswer("no answer in time".into())),
        }
    }
    let mut exit = Exit::Done;
    for (r, row) in results.iter().zip(&chosen) {
        // The team's copy a refusal carries: the team has this repository already.
        let mut copy = r.team_copy.clone();
        let line = match r.outcome.known().unwrap_or(JoinAllOutcome::Refused) {
            JoinAllOutcome::Refused => {
                let mut why = r.refused.as_ref().map(|e| {
                    (
                        e.code.known().unwrap_or(rules::Code::WrongState),
                        e.message.clone(),
                    )
                });
                // `stale` says only that the repository changed meanwhile: say where it is now.
                if let Some((rules::Code::Stale, _)) = why
                    && let Some(now) = local
                        .try_with(|s, now| {
                            let now_row = s.repository(&row.id, now).ok()?;
                            let own = own_workspace(s, &now_row);
                            let argument = rules::moves::team_argument(team, &team_id);
                            let from =
                                JoinFrom::of(now_row.team_id.as_deref(), own, &team_id, &argument);
                            rules::repository::join_ask(now_row.home, from).err()
                        })
                        .ok()
                        .flatten()
                {
                    why = Some((now.code, now.message));
                }
                if exit == Exit::Done
                    && let Some((code, _)) = &why
                {
                    exit = Exit::for_refusal(*code);
                }
                format!(
                    "{}: {}",
                    JoinAllOutcome::Refused.label(),
                    why.map(|(_, words)| words).unwrap_or_default()
                )
            }
            JoinAllOutcome::AlreadyThere => JoinAllOutcome::AlreadyThere.label().to_owned(),
            outcome => {
                let now_row = local.with(|s, now| s.repository(&row.id, now));
                let refused = local
                    .with(|s, now| s.move_refusal(&row.id, now))
                    .ok()
                    .flatten();
                match (now_row, refused) {
                    (_, Some(body)) => {
                        copy = body.team_copy.clone().map(|c| *c);
                        if exit == Exit::Done {
                            exit = Exit::for_refusal(
                                body.error.code.known().unwrap_or(rules::Code::WrongState),
                            );
                        }
                        format!(
                            "{}: {}",
                            JoinAllOutcome::Refused.label(),
                            body.error.message
                        )
                    }
                    (Ok(now_row), None)
                        if now_row.home == Home::Team
                            && now_row.team_id.as_deref() == Some(team_id.as_str()) =>
                    {
                        format!("in {to_name} now")
                    }
                    _ if outcome == JoinAllOutcome::Moving => rules::moves::moving_line(&to_name),
                    _ => outcome.label().to_owned(),
                }
            }
        };
        let _ = writeln!(env.out, "  {}: {line}", row.name);
        if let Some(c) = copy.filter(|c| c.team.as_str() == team_id) {
            // What to run next: `join` in that repository uses the team's copy.
            let _ = writeln!(
                env.out,
                "    {}",
                rules::moves::team_copy_command_line(
                    &c.team_name,
                    &row.name,
                    &rules::moves::team_argument(team, &team_id)
                )
            );
        }
    }
    match stop {
        None => Ok(exit),
        Some(Stop::NoAnswer(why)) => {
            let _ = writeln!(
                env.out,
                "The rest waits on this machine; the core sends it when the server answers."
            );
            Err((
                Exit::ServerNotReached,
                format!("the team server didn't answer: {why}"),
            ))
        }
        Some(Stop::SignedOut) => Err((
            Exit::WrongUse,
            "the server says this machine is signed out: rondun sign-in".to_owned(),
        )),
        Some(Stop::UpdateRequired(body)) => {
            let _ = writeln!(
                env.out,
                "The rest waits on this machine; it goes out once rondun is updated."
            );
            Err((
                Exit::for_refusal(rules::Code::UpdateRequired),
                format!(
                    "{}: {}",
                    rules::Code::UpdateRequired.label(),
                    body.error.message
                ),
            ))
        }
        Some(Stop::Local(e)) => Err(unexpected(e)),
    }
}

/// The line `rondun connect` prints: where new repositories go, and how to change it.
pub(crate) fn new_repositories_line(folders: &Folders) -> Option<String> {
    let mut store = Store::open(&folders.data().join(store::FILE_NAME)).ok()?;
    let now = store.new_repositories(system_now()).ok()?;
    let other = match now {
        NewRepositories::Cloud => NewRepositories::Machine,
        NewRepositories::Machine => NewRepositories::Cloud,
    };
    Some(format!(
        "New repositories, once this machine is signed in: {}. To change it: rondun \
         new-repositories {}",
        now.label(),
        other.as_str()
    ))
}

fn new_repositories(env: &mut Env<'_>, to: Option<&str>) -> Outcome {
    let mut store = open_store(env.folders)?;
    let now = system_now();
    let Some(to) = to else {
        let line = new_repositories_line(env.folders)
            .ok_or_else(|| unexpected("the store couldn't be read"))?;
        let _ = writeln!(env.out, "{line}");
        return Ok(Exit::Done);
    };
    let Ok(to) = to.parse::<NewRepositories>() else {
        return Err((
            Exit::WrongUse,
            "say cloud (your own workspace) or machine (this machine only)".to_owned(),
        ));
    };
    let seen = store.settings(now).map_err(unexpected)?;
    let changed = store
        .change_settings(
            &api::local::MachineSettingsChange {
                seen_version: seen.version,
                continue_with: seen.continue_with.known().unwrap_or_default().into(),
                team_features: seen.team_features.known().unwrap_or_default().into(),
                share_counts: seen.share_counts.known().unwrap_or_default().into(),
                new_repositories: Some(to.into()),
                link_questions: None,
            },
            now,
        )
        .map_err(|e| match e.code() {
            Some(code) => (Exit::for_refusal(code), e.to_string()),
            None => unexpected(e),
        })?;
    if let Err(body) = changed {
        return Err((Exit::Conflict, body.error.message));
    }
    let _ = writeln!(
        env.out,
        "New repositories, once this machine is signed in: {}. Repositories rondun knows \
         already stay where they are.",
        to.label()
    );
    Ok(Exit::Done)
}

fn leave(env: &mut Env<'_>) -> Outcome {
    let mut store = open_store(env.folders)?;
    let repo = this_repository(env, &mut store)?;
    if repo.home == Home::Machine {
        let _ = writeln!(env.out, "{} isn't shared with a team.", repo.name);
        return Ok(Exit::Done);
    }
    // While a move of it waits, nothing is sent and nothing leaves; the store's write that
    // leaves checks it again (`rules::repository::may_leave`), as the app's Leave does.
    let moving = store
        .moving_to(&repo.id, system_now())
        .map_err(unexpected)?;
    if let Err(why) = rules::repository::may_leave(moving.is_some()) {
        if let Some(to) = moving {
            let name = store
                .cached_teams(system_now())
                .unwrap_or_default()
                .into_iter()
                .find(|t| t.id == to)
                .map_or(to, |t| t.name);
            let _ = writeln!(
                env.out,
                "{}: {}",
                repo.name,
                rules::moves::moving_line(&name)
            );
        }
        return Err((Exit::for_refusal(why.code), why.message));
    }
    let local = Arc::new(StoreLocal::new(store, system_now));
    // What still waits goes out first, when the server answers; it isn't sent after leaving.
    let waiting = |l: &StoreLocal| {
        l.with(|s, now| s.pending(&repo.id, 1, now))
            .map(|rows| !rows.is_empty())
            .unwrap_or(false)
    };
    if waiting(&local)
        && let Ok(server) = signed_in(env)
    {
        let _ = send_now(local.clone(), server)?;
    }
    if waiting(&local) {
        let _ = writeln!(
            env.out,
            "Some changes never reached the team; they stay on this machine only."
        );
    }
    local
        .with(|s, now| s.leave(&repo.id, now))
        .map_err(refused)?;
    let _ = writeln!(
        env.out,
        "Left. {} is at home on this machine again; your own records stay.",
        repo.name
    );
    if let Some(files) = local
        .with(|s, _| files_left_behind(s, env.folders, &repo.id))
        .map_err(unexpected)?
    {
        let _ = writeln!(env.out, "{files}");
    }
    Ok(Exit::Done)
}

/// What becomes of the files of a repository that just left its team: its project is a team's
/// still, and what is new in it may wait for the person.
fn files_left_behind(
    store: &mut Store,
    folders: &Folders,
    repository: &str,
) -> store::Result<Option<String>> {
    let Some(project) = store.project_of(repository)? else {
        return Ok(None);
    };
    let surface = rules::actions::Surface::Command;
    // The repository left, whether or not its project's folder can be looked at.
    let Ok(view) = local_core::files::views::project_view(store, folders, &project, surface) else {
        return Ok(None);
    };
    let Some(line) = view.files_of_a_left_one() else {
        return Ok(None);
    };
    Ok(Some(match view.waits_for_a_yes() {
        Some((team, _)) => {
            let command = super::files::share_command(&view, &team);
            format!("{line}\nTo share it again: {command}")
        }
        None => line,
    }))
}

#[cfg(test)]
mod tests;
