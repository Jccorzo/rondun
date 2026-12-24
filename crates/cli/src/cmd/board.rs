//! `board`, `claim` and `release` (plan 01, 4.3), read from and written to the local store.
//! Owner: the store area.
//!
//! The repository is the one that holds the current folder; the session is `--session`, else
//! `RONDUN_SESSION`, else the only open session of that repository on this machine.

use super::Exit;
use rules::actions::Surface;
use rules::{ClosedList, Millis};
use std::time::{SystemTime, UNIX_EPOCH};
use store::{Store, StoreError};

/// The variable a session's shell may carry, naming the session (its handle or id).
pub const SESSION_VARIABLE: &str = "RONDUN_SESSION";

#[derive(clap::Subcommand)]
pub enum Command {
    /// Who is on what.
    Board {
        /// Print the board as the API's JSON.
        #[arg(long)]
        json: bool,
    },
    /// Take an item, by issue number or id.
    Claim {
        item: String,
        /// The session that takes it (its handle, such as s_7f3k2a, or id).
        #[arg(long)]
        session: Option<String>,
    },
    /// Let go of the item this session holds.
    Release {
        /// The session that lets go (its handle or id).
        #[arg(long)]
        session: Option<String>,
    },
}

/// The machine's clock: the home of a repository on this machine.
fn now() -> Millis {
    Millis(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0),
    )
}

/// Why a command stopped, already said to the person.
struct Stop(Exit);

fn fail(e: StoreError) -> Stop {
    eprintln!("rondun: {e}");
    Stop(match &e {
        StoreError::Refused(r) => Exit::for_refusal(r.code),
        _ => Exit::Unexpected,
    })
}

fn wrong_use(message: &str) -> Stop {
    eprintln!("rondun: {message}");
    Stop(Exit::WrongUse)
}

/// The store, and this folder's repository in it.
fn open() -> Result<(Store, store::RepositoryRow), Stop> {
    let cwd = std::env::current_dir().map_err(|e| {
        eprintln!("rondun: {e}");
        Stop(Exit::Unexpected)
    })?;
    let Some(found) = super::hook::repo::find(&cwd) else {
        return Err(wrong_use("this folder is not in a git repository"));
    };
    let folders = platform::Folders::from_env().map_err(|e| {
        eprintln!("rondun: {e}");
        Stop(Exit::Unexpected)
    })?;
    let mut store = Store::open(&folders.data().join(store::FILE_NAME)).map_err(fail)?;
    let repo = store
        .ensure_repository(
            &store::RepositorySpec {
                root_key: found.root_key,
                name: found.name,
            },
            now(),
        )
        .map_err(fail)?;
    Ok((store, repo))
}

/// The session this command acts for.
fn session(
    store: &mut Store,
    repo: &store::RepositoryRow,
    given: Option<String>,
) -> Result<store::SessionRow, Stop> {
    if let Some(s) = given.or_else(|| {
        std::env::var(SESSION_VARIABLE)
            .ok()
            .filter(|s| !s.is_empty())
    }) {
        return store.session(&s, now()).map_err(fail);
    }
    let mut open = store.open_sessions(&repo.id, now()).map_err(fail)?;
    match open.len() {
        0 => Err(wrong_use(
            "no agent session runs in this repository on this machine",
        )),
        1 => Ok(open.remove(0)),
        _ => {
            let handles: Vec<&str> = open.iter().map(|s| s.handle.as_str()).collect();
            Err(wrong_use(&format!(
                "several sessions run here; choose one with --session: {}",
                handles.join(", ")
            )))
        }
    }
}

fn minutes(ms: i64) -> String {
    let m = ms.max(0) / 60_000;
    if m < 1 {
        "less than a minute".into()
    } else if m < 120 {
        format!("{m} min")
    } else {
        format!("{} h", m / 60)
    }
}

fn word<T: ClosedList>(w: &api::OpenWord<T>) -> String {
    match w.known() {
        Some(k) => k.label().to_owned(),
        None => w.as_str().to_owned(),
    }
}

/// `links`: the sessions the person linked. One whose work went on elsewhere says where, with
/// the name among `repositories` when that is another one.
fn print_board(
    b: &api::requests::Board,
    links: &[store::LinkRow],
    repositories: &[store::RepositoryRow],
    now: Millis,
) {
    println!("{} ({})", b.repository.name, word(&b.repository.home));
    if let Some(at) = b.as_of {
        println!("The team's state as of {} ago.", minutes(now.0 - at.0));
    }
    println!();
    if b.items.is_empty() {
        println!("No open items.");
    } else {
        println!("Items");
        for i in &b.items {
            let number = i
                .number
                .map(|n| format!("#{n}"))
                .unwrap_or_else(|| "-".into());
            let holder = match &i.holder {
                Some(h) => format!(
                    "  {} {}, {} left",
                    word(&h.agent),
                    h.handle,
                    minutes(h.lease_until.0 - now.0)
                ),
                None => String::new(),
            };
            println!("  {number:<6} {:<12} {}{holder}", word(&i.status), i.title);
        }
    }
    println!();
    if b.sessions.is_empty() {
        println!("No sessions.");
    } else {
        println!("Sessions");
        for s in &b.sessions {
            let item = s
                .item
                .as_ref()
                .and_then(|id| b.items.iter().find(|i| &i.id == id))
                .map(|i| {
                    i.number
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| i.title.clone())
                })
                .unwrap_or_default();
            let reason = s
                .pause_reason
                .as_ref()
                .map(|r| format!(" ({})", word(r)))
                .unwrap_or_default();
            let went_on = links
                .iter()
                .find(|l| l.current && l.from.id == s.id.as_str())
                .map(|l| {
                    let text = rules::session_link::continued_in(l.to.agent, l.from.agent);
                    let other = repositories
                        .iter()
                        .find(|r| r.id == l.to.repository_id && r.id != l.from.repository_id);
                    match other {
                        Some(r) => format!("{text} ({})", r.name),
                        None => text,
                    }
                });
            println!(
                "  {:<9} {:<12} {:<16} {item}",
                s.handle.as_str(),
                word(&s.agent),
                went_on.unwrap_or_else(|| format!("{}{reason}", word(&s.word)))
            );
        }
    }
}

fn run_inner(cmd: Command) -> Result<(), Stop> {
    let (mut store, repo) = open()?;
    let now = now();
    match cmd {
        Command::Board { json } => {
            let board = store.board(&repo.id, Surface::Command, now).map_err(fail)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&board).expect("a board is JSON")
                );
            } else {
                let links = store.session_links(now).map_err(fail)?;
                let repositories = store.repositories(now).map_err(fail)?;
                print_board(&board, &links, &repositories, now);
            }
        }
        Command::Claim {
            item,
            session: given,
        } => {
            let s = session(&mut store, &repo, given)?;
            // In a team repository, an item known only from the team's copy is made here first.
            let item = store.team_item(&repo.id, &item, now).map_err(fail)?;
            let taken = store
                .claim(&item.id, &s.id, None, Surface::Command, now)
                .map_err(fail)?;
            let verb = match taken {
                store::Taken::Created(_) => "took",
                store::Taken::AlreadyYours(_) => "already holds",
            };
            println!(
                "{} {verb} {}: {}",
                s.handle,
                item.number.map(|n| format!("#{n}")).unwrap_or(item.id),
                item.title
            );
        }
        Command::Release { session: given } => {
            let s = session(&mut store, &repo, given)?;
            match store.release(&s.id, Surface::Command, now).map_err(fail)? {
                Some(c) => {
                    let item = store.item(&c.item_id, now).map_err(fail)?;
                    println!(
                        "{} let go of {}",
                        s.handle,
                        item.number.map(|n| format!("#{n}")).unwrap_or(item.title)
                    );
                }
                None => println!("{} holds nothing", s.handle),
            }
        }
    }
    Ok(())
}

pub fn run(cmd: Command) -> Exit {
    match run_inner(cmd) {
        Ok(()) => Exit::Done,
        Err(Stop(exit)) => exit,
    }
}
