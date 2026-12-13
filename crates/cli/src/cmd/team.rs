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
use local_core::config;
use local_core::daemon::system_now;
use local_core::net::{NetConfig, Server, http_client};
use local_core::signin::{POLL_EVERY, Shown, SignInError, TOKEN_SECRET, sign_in_here};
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
    },
    /// Sign this machine out.
    SignOut,
    /// Move this repository's home to a team: its name, or its id from the web app.
    Join {
        team: String,
        /// Share the list without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Leave the team; your own records stay on this machine.
    Leave,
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
            eprintln!("agent-sync: {e}");
            return Exit::Unexpected;
        }
    };
    let net = match NetConfig::from_env() {
        Ok(n) => n,
        Err(e) => {
            eprintln!("agent-sync: {e}");
            return Exit::Unexpected;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let secrets = match platform::secrets::system(&folders) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("agent-sync: {e}");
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
        Command::SignIn { server, name } => sign_in_command(env, server, name),
        Command::SignOut => sign_out(env),
        Command::Join { team, yes } => join(env, &team, yes),
        Command::Leave => leave(env),
    };
    match result {
        Ok(exit) => exit,
        Err((exit, message)) => {
            eprintln!("agent-sync: {message}");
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

fn machine_name(given: Option<String>) -> String {
    given
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "this machine".into())
}

fn sign_in_command(env: &mut Env<'_>, server: Option<String>, name: Option<String>) -> Outcome {
    let url = match server {
        Some(s) => config::check_url(&s).map_err(|e| (Exit::WrongUse, e))?,
        None => config::server_url(env.folders)
            .map_err(|e| (Exit::WrongUse, e))?
            .ok_or_else(|| {
                (
                    Exit::WrongUse,
                    "say which team server: agent-sync sign-in --server https://…".to_owned(),
                )
            })?,
    };
    // Makes the store and its folder, so the machine id has a home.
    drop(open_store(env.folders)?);
    let http = http_client(&env.net).map_err(unexpected)?;
    let server = Server::new(http, &url, None);
    let out = &mut *env.out;
    let signed = runtime()?.block_on(sign_in_here(
        &server,
        &env.folders.data().join(store::FILE_NAME),
        &machine_name(name),
        POLL_EVERY,
        |shown| match shown {
            Shown::Code(code) => {
                let _ = writeln!(
                    out,
                    "Open {} and enter the code {}",
                    code.approve_url, code.code
                );
            }
            Shown::NewMachine { .. } => {
                let _ = writeln!(
                    out,
                    "This machine was removed from the team, so it signs in as a new machine. \
                     Approve the new code."
                );
            }
        },
    ));
    let token = match signed {
        Ok((_, t)) => t,
        Err(SignInError::NoAnswer(why)) => {
            return Err((
                Exit::ServerNotReached,
                format!("the team server didn't answer: {why}"),
            ));
        }
        Err(e @ SignInError::Local(_)) => return Err(unexpected(e)),
        Err(e) => return Err((Exit::Conflict, e.to_string())),
    };
    config::save_server_url(env.folders, &url).map_err(unexpected)?;
    env.secrets
        .set(TOKEN_SECRET, &token.token)
        .map_err(unexpected)?;
    let _ = writeln!(env.out, "Signed in as {}.", token.person.name);
    Ok(Exit::Done)
}

fn sign_out(env: &mut Env<'_>) -> Outcome {
    let had = env.secrets.delete(TOKEN_SECRET).map_err(unexpected)?;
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
    let found = repo::find(env.cwd).ok_or_else(|| {
        (
            Exit::WrongUse,
            "run this inside a git repository".to_owned(),
        )
    })?;
    store
        .ensure_repository(
            &RepositorySpec {
                root_key: found.root_key,
                name: found.name,
            },
            system_now(),
        )
        .map_err(unexpected)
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
        .ok_or_else(|| {
            (
                Exit::WrongUse,
                "sign in first: agent-sync sign-in".to_owned(),
            )
        })
}

/// The id of the team `given` names: one of the person's teams (`GET /v0/me`) by its id or
/// its name. Two teams with that name are refused, with their ids. A server that doesn't answer
/// leaves `given` as the id: the join waits in the outbox, and the team decides.
fn team_id(server: &Server, given: &str) -> Result<String, (Exit, String)> {
    let reply: local_core::net::Reply<api::requests::MeAnswer> =
        runtime()?.block_on(server.route::<(), _>("me", &[], None, None));
    let me = match reply {
        local_core::net::Reply::Done { answer, .. } => answer,
        local_core::net::Reply::SignedOut => {
            return Err((
                Exit::WrongUse,
                "the server says this machine is signed out: agent-sync sign-in".to_owned(),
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
    let team_id = team_id(&server, team)?;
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
            "the server says this machine is signed out: agent-sync sign-in".to_owned(),
        )),
        // 426: nothing more goes out until agent-sync is updated, so the join can't finish.
        (Err(Stop::UpdateRequired(body)), _) => {
            let _ = writeln!(
                env.out,
                "The list waits on this machine; it goes out once agent-sync is updated."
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
