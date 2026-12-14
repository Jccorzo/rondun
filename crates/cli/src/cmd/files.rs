//! `rondun files …` (plan 07, 4.6): project files on this machine. It opens the store and
//! runs the same `local_core::files` code the core runs, so it works while the core is down.
//! Owner: the files-core area.
//!
//! It acts as `Surface::Command`, a person. The commands that decide something (`share`,
//! `follow`, `folder`, `project`, `shortcut`, `restore`) refuse when a coding tool's session
//! runs above them: an honest agent asks its person instead.

use super::Exit;
use local_core::files::{self, FilesError, views};
use rules::actions::Surface;
use rules::project::{FolderChoice, FolderState, Follow};
use rules::{ClosedList, Millis};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use store::{ProjectRow, Store};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Project files: plans, documents and scripts kept beside a repository, outside git.
    Files {
        #[command(subcommand)]
        what: Option<What>,
    },
}

#[derive(clap::Subcommand)]
pub enum What {
    /// Each project of this machine: its folder, its files' words, what needs a decision.
    Status,
    /// The files of a project, one per line, with their word.
    List {
        /// The project's name. Default: this repository's.
        #[arg(long)]
        project: Option<String>,
        /// Only paths that start with this.
        #[arg(long)]
        prefix: Option<String>,
    },
    /// This machine's history of one file, newest first.
    History {
        path: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Make a version from the history the file's content again.
    Restore {
        path: String,
        #[arg(long)]
        version: i64,
        #[arg(long)]
        project: Option<String>,
    },
    /// One pass over every followed project now, and wait for it.
    Sync,
    /// In a cloud sandbox whose tool runs no hooks: fetch the project files now.
    Pull,
    /// In a cloud sandbox whose tool runs no hooks: send the project files now.
    Push,
    /// Share a project of this machine with a team.
    Share {
        project: String,
        #[arg(long)]
        team: String,
    },
    /// Keep a project on this machine (`on`), or stop (`off`).
    Follow { project: String, on: OnOff },
    /// Decide on a folder that went away or lost most of its files.
    Folder { project: String, decision: Decision },
    /// Move this repository to a project, made if it doesn't exist.
    Project { name: String },
    /// Let agents of this repository read part of another project.
    Shortcut {
        #[command(subcommand)]
        what: ShortcutWhat,
    },
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum OnOff {
    On,
    Off,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum Decision {
    /// Write every file again.
    PutBack,
    /// They are deleted: send the deletes.
    Deleted,
}

#[derive(clap::Subcommand)]
pub enum ShortcutWhat {
    /// `<project>` or `<project>/<prefix>`.
    Add {
        place: String,
    },
    Remove {
        place: String,
    },
}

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

fn said(e: impl Into<FilesError>) -> Stop {
    let r = e.into().refusal();
    eprintln!("rondun: {}", r.message);
    Stop(Exit::for_refusal(r.code))
}

fn wrong_use(message: &str) -> Stop {
    eprintln!("rondun: {message}");
    Stop(Exit::WrongUse)
}

fn unexpected(e: impl std::fmt::Display) -> Stop {
    eprintln!("rondun: {e}");
    Stop(Exit::Unexpected)
}

struct Ctx {
    folders: platform::Folders,
    store: Store,
}

fn open() -> Result<Ctx, Stop> {
    let folders = platform::Folders::from_env().map_err(unexpected)?;
    std::fs::create_dir_all(folders.data()).map_err(unexpected)?;
    let store = Store::open(&folders.data().join(store::FILE_NAME)).map_err(said)?;
    Ok(Ctx { folders, store })
}

/// This folder's repository, if the command runs inside one.
fn this_repository(c: &mut Ctx) -> Result<Option<store::RepositoryRow>, Stop> {
    let cwd = std::env::current_dir().map_err(unexpected)?;
    let Some(found) = super::hook::repo::find_with_store(&cwd, &c.folders) else {
        return Ok(None);
    };
    let repo = c
        .store
        .ensure_repository(
            &store::RepositorySpec {
                root_key: found.root_key,
                name: found.name,
            },
            now(),
        )
        .map_err(said)?;
    Ok(Some(repo))
}

/// A project by name or id; with no name, this repository's (made if it has none).
fn project(c: &mut Ctx, name: Option<&str>) -> Result<ProjectRow, Stop> {
    if let Some(name) = name {
        let all = c.store.projects().map_err(said)?;
        return all
            .into_iter()
            .find(|p| p.name == name || p.id == name)
            .ok_or_else(|| wrong_use(&format!("no project {name} on this machine")));
    }
    let Some(repo) = this_repository(c)? else {
        return Err(wrong_use(
            "run this inside a repository, or name the project with --project",
        ));
    };
    files::project_of_repository(&mut c.store, &c.folders, &repo.id, now()).map_err(said)
}

/// Refuses a decision when a coding tool's session runs above this command.
fn person_only(c: &mut Ctx) -> Result<(), Stop> {
    let up: Vec<store::ToolProcess> = platform::ancestors(std::process::id())
        .into_iter()
        .map(|p| store::ToolProcess {
            pid: p.pid,
            started: p.started,
        })
        .collect();
    if let Ok(Some(_)) = c.store.session_of_ancestors(&up, now()) {
        return Err(Stop(Exit::WrongUse)).inspect_err(|_| {
            eprintln!(
                "rondun: this decides something for your person. Ask your person to run this."
            );
        });
    }
    Ok(())
}

fn word<T: ClosedList>(w: &api::OpenWord<T>) -> String {
    match w.known() {
        Some(k) => k.label().to_owned(),
        None => w.as_str().to_owned(),
    }
}

pub fn run(c: Command) -> Exit {
    let Command::Files { what } = c;
    // The sandbox's steps, from the files-hook area: no core, the cloud key, its own store.
    match what {
        Some(What::Pull) => return super::hook::files::by_hand(false),
        Some(What::Push) => return super::hook::files::by_hand(true),
        _ => {}
    }
    match go(what.unwrap_or(What::Status)) {
        Ok(()) => Exit::Done,
        Err(Stop(e)) => e,
    }
}

fn go(what: What) -> Result<(), Stop> {
    let mut c = open()?;
    match what {
        What::Status => status(&mut c),
        What::List { project: p, prefix } => {
            let p = project(&mut c, p.as_deref())?;
            let list = views::files(&mut c.store, &c.folders, &p.id).map_err(said)?;
            for f in list.files {
                if prefix
                    .as_deref()
                    .is_some_and(|pre| !f.path.starts_with(pre))
                {
                    continue;
                }
                let held = f
                    .held
                    .as_ref()
                    .map(|h| format!(" ({})", word(h)))
                    .unwrap_or_default();
                println!("{}  {}{held}", f.path, word(&f.word));
            }
            if list.more {
                println!(
                    "(more than {}: narrow with --prefix)",
                    rules::project_file::LIST_LIMIT
                );
            }
            Ok(())
        }
        What::History { path, project: p } => {
            let p = project(&mut c, p.as_deref())?;
            let f = c
                .store
                .file_at(&p.id, &path)
                .map_err(said)?
                .ok_or_else(|| wrong_use(&format!("no file {path} in {}", p.name)))?;
            let h = views::versions(&mut c.store, &c.folders, &p.id, &f.id).map_err(said)?;
            for v in h.versions {
                let size = v
                    .size
                    .map(|s| format!("{s} bytes"))
                    .unwrap_or_else(|| "deleted".into());
                let kept = if v.kept { "" } else { " (not kept here)" };
                println!(
                    "{}  {}  {}  {size}{kept}",
                    v.n,
                    rules::project_file::utc_minute(Millis(v.at.0)),
                    word(&v.made_by)
                );
            }
            Ok(())
        }
        What::Restore {
            path,
            version,
            project: p,
        } => {
            person_only(&mut c)?;
            let p = project(&mut c, p.as_deref())?;
            let f = c
                .store
                .file_at(&p.id, &path)
                .map_err(said)?
                .ok_or_else(|| wrong_use(&format!("no file {path} in {}", p.name)))?;
            // What is on disk now is what the person sees.
            let folder = files::folder_of(&c.folders, &p);
            let seen = std::fs::read(platform::long_path(&folder.join(&f.path)))
                .ok()
                .map(|b| files::blobs::sha256_hex(&b));
            views::restore(
                &mut c.store,
                &c.folders,
                &p.id,
                &f.id,
                &api::project::LocalFileRestore { n: version, seen },
                now(),
            )
            .map_err(said)?;
            println!("{path}: version {version} is its content again.");
            Ok(())
        }
        What::Sync => sync(&mut c),
        // Answered by `run` before the store is opened here.
        What::Pull | What::Push => Ok(()),
        What::Share { project: p, team } => {
            person_only(&mut c)?;
            let resolved_team =
                super::team::resolve_team_id(&c.folders, &team).map_err(|(e, msg)| {
                    eprintln!("rondun: {msg}");
                    Stop(e)
                })?;
            let p = project(&mut c, Some(&p))?;
            views::share(
                &mut c.store,
                &c.folders,
                &p.id,
                &api::project::ProjectShare {
                    team: api::TeamId::new(&resolved_team),
                },
                Surface::Command,
            )
            .map_err(said)?;
            println!("{}: on its way to the team. The core sends it.", p.name);
            Ok(())
        }
        What::Follow { project: p, on } => {
            person_only(&mut c)?;
            let p = project(&mut c, Some(&p))?;
            let to = match on {
                OnOff::On => Follow::On,
                OnOff::Off => Follow::Off,
            };
            views::follow(
                &mut c.store,
                &c.folders,
                &p.id,
                &api::project::FollowSet {
                    follow: api::Word(to),
                },
                Surface::Command,
            )
            .map_err(said)?;
            println!("{}: {}", p.name, to.label());
            Ok(())
        }
        What::Folder {
            project: p,
            decision,
        } => {
            person_only(&mut c)?;
            let p = project(&mut c, Some(&p))?;
            if p.folder_state == FolderState::Ok {
                return Err(wrong_use(&format!("{}: the folder is in place", p.name)));
            }
            let choice = match decision {
                Decision::PutBack => FolderChoice::PutBack,
                Decision::Deleted => FolderChoice::DeleteThem,
            };
            views::folder_decision(
                &mut c.store,
                &c.folders,
                &p.id,
                &api::project::FolderDecision {
                    decision: api::Word(choice),
                    seen: api::Word(p.folder_state),
                },
                Surface::Command,
                now(),
            )
            .map_err(said)?;
            println!("{}: {}", p.name, choice.label());
            Ok(())
        }
        What::Project { name } => {
            person_only(&mut c)?;
            let Some(repo) = this_repository(&mut c)? else {
                return Err(wrong_use("run this inside the repository to move"));
            };
            let current = c.store.project_of(&repo.id).map_err(said)?;
            let to = match c
                .store
                .projects()
                .map_err(said)?
                .into_iter()
                .find(|p| p.name == name)
            {
                Some(p) => p.id,
                None => files::new_id(),
            };
            let v = views::repository_project(
                &mut c.store,
                &c.folders,
                &repo.id,
                &api::project::RepositoryProjectSet {
                    project: api::ProjectId::new(&to),
                    name: Some(name.clone()),
                    seen: current.map(|p| api::ProjectId::new(p.id)),
                },
                Surface::Command,
            )
            .map_err(said)?;
            println!(
                "{} is in project {} now: {}",
                repo.name, v.project.name, v.folder
            );
            Ok(())
        }
        What::Shortcut { what } => {
            person_only(&mut c)?;
            let Some(repo) = this_repository(&mut c)? else {
                return Err(wrong_use(
                    "run this inside the repository whose agents read it",
                ));
            };
            let (place, add) = match what {
                ShortcutWhat::Add { place } => (place, true),
                ShortcutWhat::Remove { place } => (place, false),
            };
            let (name, prefix) = match place.split_once('/') {
                Some((n, pre)) => (n.to_owned(), pre.to_owned()),
                None => (place.clone(), String::new()),
            };
            let source = project(&mut c, Some(&name))?;
            if add {
                let s = views::put_shortcut(
                    &mut c.store,
                    &repo.id,
                    &files::new_id(),
                    &api::project::ShortcutPut {
                        source: api::ProjectId::new(&source.id),
                        prefix,
                    },
                    Surface::Command,
                )
                .map_err(said)?;
                println!("Agents of {} read {}/{} now.", repo.name, name, s.prefix);
            } else {
                let found = c
                    .store
                    .shortcuts(&repo.id)
                    .map_err(said)?
                    .into_iter()
                    .find(|s| s.source_project_id == source.id && s.prefix == prefix)
                    .ok_or_else(|| wrong_use(&format!("no shortcut to {place}")))?;
                views::remove_shortcut(&mut c.store, &repo.id, &found.id, Surface::Command)
                    .map_err(said)?;
                println!("Removed: {place}");
            }
            Ok(())
        }
    }
}

fn status(c: &mut Ctx) -> Result<(), Stop> {
    let all = views::projects(&mut c.store, &c.folders, Surface::Command).map_err(said)?;
    if all.projects.is_empty() {
        println!("No project files on this machine yet.");
        return Ok(());
    }
    for p in all.projects {
        let home = match p.home.known() {
            Some(rules::repository::Home::Machine) => {
                rules::project_file::FileWord::OnlyHere.label().to_owned()
            }
            _ => word(&p.home),
        };
        println!(
            "{} ({home}), {}: {}",
            p.project.name,
            word(&p.follow),
            p.folder
        );
        let n = &p.counts;
        println!(
            "  {} files, {} waiting to send, {} not sent, {} conflicts, {} refused, {} coming",
            n.files, n.pending, n.held_back, n.conflicts, n.refused, n.incoming
        );
        if let Some(why) = &p.stopped {
            println!("  Stopped: {}", why.message);
        }
        if p.folder_state.known() != Some(FolderState::Ok) {
            println!("  {}", word(&p.folder_state));
            if let Some(m) = &p.missing {
                println!("  {} files are gone: {}", m.count, m.paths.join(", "));
            }
            println!(
                "  Decide: rondun files folder {} put-back   (or: deleted)",
                p.project.name
            );
        }
        let id = p.project.id.as_str().to_owned();
        let files = views::files(&mut c.store, &c.folders, &id).map_err(said)?;
        for f in files.files.iter().filter(|f| f.held.is_some()) {
            let why = f.held.as_ref().map(word).unwrap_or_default();
            let kind = f
                .secret
                .as_ref()
                .map(|k| format!(": {k}"))
                .unwrap_or_default();
            println!("  Not sent: {} ({why}{kind})", f.path);
        }
        for f in files.files.iter().filter(|f| f.refused.is_some()) {
            let why = f
                .refused
                .as_ref()
                .map(|r| r.message.clone())
                .unwrap_or_default();
            println!("  Refused: {} ({why})", f.path);
        }
        if files.files.is_empty() || n.files == 0 {
            continue;
        }
        let words: std::collections::BTreeMap<String, usize> =
            files.files.iter().fold(Default::default(), |mut m, f| {
                *m.entry(word(&f.word)).or_default() += 1;
                m
            });
        let line: Vec<String> = words.iter().map(|(w, n)| format!("{n} {w}")).collect();
        println!("  {}", line.join(", "));
    }
    Ok(())
}

/// One pass over every followed project, with the server when this machine is signed in.
fn sync(c: &mut Ctx) -> Result<(), Stop> {
    let server = signed_in(&c.folders);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(unexpected)?;
    let projects = c.store.projects().map_err(said)?;
    for p in projects.into_iter().filter(|p| p.follow == Follow::On) {
        let options = files::PassOptions::core(Duration::from_secs(60));
        let r = runtime.block_on(files::pass(
            &mut c.store,
            &c.folders,
            &p.id,
            server.as_ref(),
            &options,
        ));
        println!(
            "{}: {} changed, {} sent, {} fetched, {} conflicts, {} not sent",
            p.name, r.changed, r.sent, r.fetched, r.conflicts, r.held_back
        );
        if let Some(why) = r.stopped {
            println!("  Stopped: {}", why.message);
        }
    }
    Ok(())
}

/// The server, when this machine is signed in. Not signed in: `None`, and the pass works on
/// this machine only.
fn signed_in(folders: &platform::Folders) -> Option<local_core::net::Server> {
    let secrets = platform::secrets::system(folders).ok()?;
    let net = local_core::net::NetConfig::from_env().ok()?;
    let http = local_core::net::http_client(&net).ok()?;
    local_core::config::signed_in_server(folders, secrets.as_ref(), &http)
        .ok()
        .flatten()
}
