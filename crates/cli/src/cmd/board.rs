//! `board`, `claim` and `release` (plan 01, 4.3), read from and written to the local store.
//! Owner: the store area.
//!
//! The repository is the one that holds the current folder; the session is `--session`, else
//! `RONDUN_SESSION`, else the only open session of that repository on this machine.

use super::Exit;
use api::views::SessionLink;
use local_core::files::links::links;
use local_core::files::views::PlanSearch;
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

/// The store, this folder's repository in it, and rondun's folders.
fn open() -> Result<(Store, store::RepositoryRow, platform::Folders), Stop> {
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
    Ok((store, repo, folders))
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

/// `links`: the sessions a person linked. One whose work went on elsewhere says where, with the
/// names of the repository, the person and the machine that are others.
fn print_board(b: &api::requests::Board, links: &[SessionLink], now: Millis) {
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
                .find(|l| l.current && l.from.session == s.id)
                .map(went_on);
            println!(
                "  {:<9} {:<12} {:<16} {item}",
                s.handle.as_str(),
                word(&s.agent),
                went_on.unwrap_or_else(|| format!("{}{reason}", word(&s.word)))
            );
        }
    }
}

fn went_on(l: &SessionLink) -> String {
    let text = match (l.to.agent.known(), l.from.agent.known()) {
        (Some(to), Some(from)) => rules::session_link::continued_in(to, from),
        // A tool this version doesn't know.
        _ => rules::session::SessionWord::TakenOver.label().to_owned(),
    };
    let names: Vec<&str> = [
        l.to.repository.as_ref().map(|r| r.name.as_str()),
        l.to.person.as_ref().map(|p| p.name.as_str()),
        l.to.machine.as_ref().map(|m| m.name.as_str()),
    ]
    .into_iter()
    .flatten()
    .collect();
    if names.is_empty() {
        text
    } else {
        format!("{text} ({})", names.join(", "))
    }
}

fn run_inner(cmd: Command) -> Result<(), Stop> {
    let (mut store, repo, folders) = open()?;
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
                let mut search = PlanSearch::new(&folders);
                let links = links(&mut store, &mut search, Surface::Command, now).map_err(|e| {
                    eprintln!("rondun: {e}");
                    Stop(Exit::Unexpected)
                })?;
                print_board(&board, &links(&folders), now);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_the_work_went_on_names_what_is_another_one() {
        let mut link: SessionLink = serde_json::from_value(serde_json::json!({
            "from": {"session": "s-1", "agent": "claude-code"},
            "to": {"session": "s-2", "agent": "codex"},
            "stopped_at": 1, "current": true, "actions": []
        }))
        .unwrap();
        assert_eq!(went_on(&link), "Continued in Codex");
        link.to.machine = Some(api::MachineRef {
            id: api::MachineId::new("m-2"),
            name: "desk".into(),
        });
        link.to.person = Some(api::PersonRef {
            id: api::UserId::new("u-2"),
            name: "Bo".into(),
        });
        assert_eq!(went_on(&link), "Continued in Codex (Bo, desk)");
        link.to.agent = serde_json::from_value("a-new-tool".into()).unwrap();
        assert!(went_on(&link).starts_with("Continued elsewhere"));
    }
}
