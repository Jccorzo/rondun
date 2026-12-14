//! `sign-in`, `sign-out`, `join` and `leave` (plan 01, 2 and 3.2). Owner: the team area.
//!
//! - `sign-in` shows a code to approve in the browser and keeps the machine token in the
//!   system's secret store, and the server's address beside the store.
//! - `sign-out` forgets the token. The repositories and their records stay.
//! - `join <team>` shows the exact list of open work that will be shared, and on yes moves the
//!   repository's home to the team (`machine → joining`); the core sends it, and this command
//!   sends it at once too when the server answers.
//! - `leave` sends what still waits, then moves the home back to this machine; copies of
//!   teammates' records are deleted, your own stay.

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
use rules::item::ItemStatus;
use rules::repository::Home;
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
    },
    /// Leave the team; your own records stay on this machine.
    Leave,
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
    let result = match cmd {
        Command::SignIn { server, name, json } => sign_in_command(env, server, name, json),
        Command::SignOut => sign_out(env),
        Command::Account { json } => account(env, json),
        Command::Join { team, yes } => join(env, &team, yes),
        Command::Leave => leave(env),
        Command::Team {
            what: TeamCommand::Create { name },
        } => team_create(env, &name),
    };
    match result {
        Ok(exit) => exit,
        Err((exit, message)) => {
            eprintln!("rondun: {message}");
            exit
        }
    }
}

type Outcome = Result<Exit, (Exit, String)>;

fn unexpected(e: impl std::fmt::Display) -> (Exit, String) {
    (Exit::Unexpected, e.to_string())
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
                    "Open {} and enter the code {}",
                    code.approve_url, code.code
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
            cache_teams(env.folders, &answer.teams);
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
    let had = local_core::signin::sign_out(env.secrets).map_err(unexpected)?;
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

fn cache_teams(folders: &Folders, teams: &[api::views::TeamView]) {
    let Ok(mut store) = Store::open(&folders.data().join(store::FILE_NAME)) else {
        return;
    };
    let now = system_now();
    let rows: Vec<store::TeamCacheRow> = teams
        .iter()
        .map(|t| store::TeamCacheRow {
            id: t.id.as_str().to_owned(),
            name: t.name.clone(),
            role: t.role.known().unwrap_or(rules::people::Role::Member),
            is_personal: t.is_personal,
            updated_at: now,
        })
        .collect();
    let _ = store.save_teams(&rows, now);
}

fn cache_one_team(folders: &Folders, team: &api::views::TeamView) {
    let Ok(mut store) = Store::open(&folders.data().join(store::FILE_NAME)) else {
        return;
    };
    let now = system_now();
    let row = store::TeamCacheRow {
        id: team.id.as_str().to_owned(),
        name: team.name.clone(),
        role: team.role.known().unwrap_or(rules::people::Role::Member),
        is_personal: team.is_personal,
        updated_at: now,
    };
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
            cache_teams(folders, &answer.teams);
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

fn join(env: &mut Env<'_>, team: &str, yes: bool) -> Outcome {
    let server = signed_in(env)?;
    let team_id = team_id(env.folders, &server, team)?;
    let shown = team.to_owned();
    let team = team_id.as_str();
    let mut store = open_store(env.folders)?;
    let repo = this_repository(env, &mut store)?;
    if repo.home != Home::Machine {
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
        "Old work, code and conversations are not shared. Your sessions from now on are."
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
    let ids: Vec<String> = chosen.iter().map(|i| i.id.clone()).collect();
    store
        .start_join(&repo.id, team, &ids, system_now())
        .map_err(|e| match e.code() {
            Some(code) => (Exit::for_refusal(code), e.to_string()),
            None => unexpected(e),
        })?;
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

fn leave(env: &mut Env<'_>) -> Outcome {
    let mut store = open_store(env.folders)?;
    let repo = this_repository(env, &mut store)?;
    if repo.home == Home::Machine {
        let _ = writeln!(env.out, "{} isn't shared with a team.", repo.name);
        return Ok(Exit::Done);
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
        .with(|s, now| s.not_a_member(&repo.id, now))
        .map_err(unexpected)?;
    let _ = writeln!(
        env.out,
        "Left. {} is at home on this machine again; your own records stay.",
        repo.name
    );
    Ok(Exit::Done)
}

#[cfg(test)]
mod tests;
