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
use rules::project::{FolderChoice, FolderState, Follow, ProjectLink};
use rules::project_file::HeldBack;
use rules::project_presence::Presence;
use rules::{ClosedList, Millis};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use store::{FileRow, ProjectRow, Store};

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
    /// The files of a project, one per line: its word, what it is, its size, and whether it is
    /// on this machine.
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
    /// Put a file kept in the team's file storage into the folder now.
    Get {
        path: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Take a file out of the folder to give its space back. The team keeps it.
    Free {
        path: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Save a file from anywhere on this machine into the project, any size up to 5 GiB.
    Put {
        /// The file to copy.
        from: std::path::PathBuf,
        /// Its path in the project. Default: its name, at the top.
        path: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// How big a file this machine fetches by itself; with --fetch-up-to, change it.
    Setting {
        /// Such as `25MiB`, `1GiB` or a number of bytes.
        #[arg(long)]
        fetch_up_to: Option<String>,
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
    c.store
        .record_checkout(&repo.id, &found.root.to_string_lossy(), now())
        .map_err(said)?;
    Ok(Some(repo))
}

/// A project by name or id; with no name, this repository's (made if it has none).
fn project(c: &mut Ctx, name: Option<&str>) -> Result<ProjectRow, Stop> {
    if let Some(name) = name {
        let all = c.store.projects().map_err(said)?;
        // Two projects can have one name, of the team's and of this machine; their folders differ.
        return all
            .iter()
            .find(|p| p.folder == name)
            .or_else(|| all.iter().find(|p| p.name == name || p.id == name))
            .cloned()
            .ok_or_else(|| wrong_use(&format!("no project {name} on this machine")));
    }
    let Some(repo) = this_repository(c)? else {
        return Err(wrong_use(
            "run this inside a repository, or name the project with --project",
        ));
    };
    files::project_of_repository(&mut c.store, &c.folders, &repo.id, now()).map_err(said)
}

/// Says that a file is saved, and in a cloud sandbox sends it first.
fn say_put(c: &mut Ctx, p: &ProjectRow, row: FileRow, at: &std::path::Path) -> Result<(), Stop> {
    let size = rules::project_file::size_words(row.disk_size.unwrap_or_default());
    // The core doesn't send it before a person says yes; `status` has the command.
    if row.held == Some(HeldBack::NotShared) {
        println!(
            "{}: saved, {size}. Not sent: {}",
            row.path,
            HeldBack::NotShared.label()
        );
        return Ok(());
    }
    // In a cloud sandbox, whose passes send no big file by themselves: sent now.
    if !move_asked(c, p, &row.path)? {
        println!("{}: saved, {size}. The core sends it.", row.path);
        return Ok(());
    }
    let row = c.store.file(&row.id).map_err(said)?;
    if row.sync == rules::project_file::FileSync::Synced {
        println!("{}: saved and sent, {size}.", row.path);
        return Ok(());
    }
    eprintln!(
        "rondun: {}: saved, not sent yet ({}). To go on, run: rondun files put {:?} {:?}",
        row.path,
        row.word.label(),
        at.display().to_string(),
        row.path
    );
    Err(Stop(Exit::ServerNotReached))
}

/// Refuses a decision unless a person runs this command, and not an agent, or nobody can say who.
fn person_only(c: &mut Ctx) -> Result<(), Stop> {
    let why = match super::run_by(&mut c.store, &c.folders).map_err(said)? {
        store::RunBy::Person => return Ok(()),
        store::RunBy::Agent(_) => "Ask your person to run this.",
        store::RunBy::Unknown => {
            "Nothing says who runs it. A person runs this in a terminal, not in the background."
        }
    };
    eprintln!("rondun: this decides something for your person. {why}");
    Err(Stop(Exit::WrongUse))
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
                println!("{}  {}{held}  {}", f.path, word(&f.word), what_line(&f));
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
        What::Get { path, project: p } => {
            let p = project(&mut c, p.as_deref())?;
            let id = file_id(&mut c, &p, &path)?;
            let v = views::get_file(&mut c.store, &c.folders, &p.id, &id).map_err(said)?;
            let coming = presence(&v) == Some(Presence::Coming);
            // In a cloud sandbox, fetched now in the foreground, with the cloud key; else now
            // when this machine is signed in, or by the core.
            let sandbox = coming && move_asked(&mut c, &p, &v.path)?;
            let stopped = if coming && !sandbox {
                pass_one(&mut c, &p)?
            } else {
                None
            };
            let row = c.store.file(&id).map_err(said)?;
            let at = files::folder_of(&c.folders, &p).join(&row.path);
            if row.on_disk && at.is_file() {
                println!("{}: {}: {}", path, Presence::Here.label(), at.display());
            } else if coming && row.presence == Some(Presence::NotHere) {
                // The fetch failed for good (the bytes didn't match, or the version is gone).
                let why = row.fetch_failed.map_or(
                    "It couldn't be fetched. Ask again with rondun files get.",
                    |w| w.label(),
                );
                eprintln!("rondun: {path}: {}. {why}", Presence::NotHere.label());
                return Err(Stop(Exit::Conflict));
            } else if sandbox {
                eprintln!(
                    "rondun: {path}: {}, not all of it yet. Run the same command again to go on.",
                    Presence::Coming.label()
                );
                return Err(Stop(Exit::ServerNotReached));
            } else if let Some(why) = stopped {
                // The pass stopped or failed (no answer, signed out, ...): the core may not
                // fetch it either until that is solved.
                eprintln!(
                    "rondun: {path}: {}. {}",
                    Presence::Coming.label(),
                    why.message
                );
                return Err(Stop(Exit::for_refusal(why.code)));
            } else {
                println!(
                    "{}: {}. The core fetches it.",
                    path,
                    Presence::Coming.label()
                );
            }
            Ok(())
        }
        What::Free { path, project: p } => {
            let p = project(&mut c, p.as_deref())?;
            let id = file_id(&mut c, &p, &path)?;
            views::free_file(&mut c.store, &c.folders, &p.id, &id).map_err(said)?;
            println!("{path}: {}. The team keeps it.", Presence::NotHere.label());
            Ok(())
        }
        What::Put {
            from,
            path,
            project: p,
        } => {
            let p = project(&mut c, p.as_deref())?;
            let from = std::path::absolute(&from).map_err(unexpected)?;
            let path = match path {
                Some(path) => path,
                None => from
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .ok_or_else(|| wrong_use("name the file to copy"))?,
            };
            // A path outside the project is refused before anything is read at it.
            rules::project_file::check_path(&path).map_err(|r| said(FilesError::Refused(r)))?;
            let at = files::folder_of(&c.folders, &p).join(&path);
            // The file at its place already (a sandbox's agent wrote it there): read as it is.
            let in_place = std::fs::canonicalize(&from)
                .ok()
                .is_some_and(|f| std::fs::canonicalize(&at).ok() == Some(f));
            let (row, told) = if in_place {
                files::put::read_in_place(&mut c.store, &c.folders, &p.id, &path, now())
                    .map(|row| (row, Vec::new()))
            } else {
                let body = api::project_media::LocalFilePut {
                    from: from.to_string_lossy().into_owned(),
                    path: path.clone(),
                    seen: seen_now(&mut c, &p, &path)?,
                };
                let by_a_person =
                    super::run_by(&mut c.store, &c.folders).map_err(said)? == store::RunBy::Person;
                let (store, by) = (&mut c.store, rules::project_file::VersionSource::Folder);
                if by_a_person {
                    files::put::put(store, &c.folders, &p.id, &body, by, now())
                        .map(|row| (row, Vec::new()))
                } else {
                    files::put::put_of_agent(store, &c.folders, &p.id, &body, by, now())
                }
            }
            .map_err(said)?;
            let done = say_put(&mut c, &p, row, &at);
            for sentence in told {
                println!("{sentence}");
            }
            done
        }
        What::Setting { fetch_up_to } => {
            let mut s = views::files_settings(&mut c.store).map_err(said)?;
            if let Some(text) = fetch_up_to {
                person_only(&mut c)?;
                let bytes = bytes_of(&text).ok_or_else(|| {
                    wrong_use(&format!("{text:?} isn't a size: say 25MiB, 1GiB or bytes"))
                })?;
                s = views::change_files_settings(
                    &mut c.store,
                    &api::project_media::LocalFilesSettingsChange {
                        seen_version: s.version,
                        fetch_up_to: bytes,
                    },
                )
                .map_err(said)?;
            }
            println!(
                "Fetch a file by itself up to {} (from {} to {}).",
                rules::project_file::size_words(s.fetch_up_to),
                rules::project_file::size_words(s.fetch_up_to_min),
                rules::project_file::size_words(s.fetch_up_to_max)
            );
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
            // No core may be running to make the copies in the repository's checkouts.
            let _ = files::mirror::sync_project_mirrors(&mut c.store, &c.folders, &to);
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

/// What a file is, its size, and whether it is on this machine: "Video, 38 MiB, Not on this
/// machine".
fn what_line(f: &api::project::LocalFileView) -> String {
    let mut parts = Vec::new();
    if let Some(k) = f.stored.as_ref().and_then(|s| s.kind.as_ref()) {
        parts.push(word(k));
    }
    if let Some(size) = f.size {
        parts.push(rules::project_file::size_words(size));
    }
    parts.push(presence(f).unwrap_or(Presence::Here).label().to_owned());
    // The team's newest couldn't be fetched, for good: why.
    if let Some(failed) = f.stored.as_ref().and_then(|s| s.fetch_failed.as_ref()) {
        parts.push(format!("version {}: {}", failed.version, failed.line));
    }
    parts.join(", ")
}

fn presence(f: &api::project::LocalFileView) -> Option<Presence> {
    f.stored
        .as_ref()
        .and_then(|s| s.presence.as_ref())
        .and_then(|p| p.known())
}

fn file_id(c: &mut Ctx, p: &ProjectRow, path: &str) -> Result<String, Stop> {
    Ok(c.store
        .file_at(&p.id, path)
        .map_err(said)?
        .ok_or_else(|| wrong_use(&format!("no file {path} in {}", p.name)))?
        .id)
}

/// What the person sees at `path` now: the SHA-256 of the file in the folder (a big one read as
/// a stream), or of the team's newest version for a file not on this machine.
fn seen_now(c: &mut Ctx, p: &ProjectRow, path: &str) -> Result<Option<String>, Stop> {
    let at = files::folder_of(&c.folders, p).join(path);
    match std::fs::metadata(platform::long_path(&at)) {
        Ok(m) if m.is_file() => {
            let mtime = files::scan::mtime_ns(&m);
            files::bucket::hash_file(&at, m.len(), mtime).map_err(unexpected)
        }
        Ok(_) => Err(wrong_use(&format!("{path} isn't a plain file"))),
        Err(_) => Ok(c
            .store
            .file_at(&p.id, path)
            .map_err(said)?
            .filter(|f| !f.on_disk && f.presence.is_some())
            .and_then(|f| f.head_sha256)),
    }
}

/// A size as a person writes it: `25MiB`, `1 GiB`, `512KiB`, or bytes.
fn bytes_of(text: &str) -> Option<i64> {
    let t = text.trim();
    let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (n, unit) = t.split_at(split);
    let n: i64 = n.parse().ok()?;
    let times: i64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "kib" | "k" => 1_024,
        "mib" | "m" => 1_048_576,
        "gib" | "g" => 1_073_741_824,
        _ => return None,
    };
    n.checked_mul(times)
}

/// How long `rondun files get|put` may move a big file's bytes in a cloud sandbox.
const ASKED_TIME: Duration = Duration::from_secs(30 * 60);

/// In a cloud sandbox: the team server, reached with the cloud key as the hooks reach it.
fn sandbox_server(folders: &platform::Folders) -> Option<local_core::net::Server> {
    let env = |name: &str| std::env::var(name).ok();
    if !files::cloud::in_sandbox(folders, env) {
        return None;
    }
    let url = local_core::config::server_url(folders).ok().flatten()?;
    local_core::net::Server::for_cloud(&url, env(local_core::net::CLOUD_KEY_VARIABLE)).ok()
}

/// In a cloud sandbox, whose passes move no big file's bytes by themselves: a pass of `p`, in
/// the foreground, that moves the bytes of the file at `path` (fetches or sends it), with
/// [`ASKED_TIME`] and how far it is on stderr. `false`: not in a sandbox; nothing ran.
fn move_asked(c: &mut Ctx, p: &ProjectRow, path: &str) -> Result<bool, Stop> {
    let Some(server) = sandbox_server(&c.folders) else {
        return Ok(false);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(unexpected)?;
    let options = files::PassOptions {
        record_deletes: false,
        read_only: p.read_only,
        sandbox: true,
        asked: Some(path.to_owned()),
        progress: Some(tell_progress),
        ..files::PassOptions::core(ASKED_TIME)
    };
    let r = runtime.block_on(files::pass(
        &mut c.store,
        &c.folders,
        &p.id,
        Some(&server),
        &options,
    ));
    if let Some(why) = r.stopped.or(r.failed.map(|f| f.refusal())) {
        eprintln!("rondun: {}", why.message);
        return Err(Stop(Exit::for_refusal(why.code)));
    }
    Ok(true)
}

/// How far a big file's bytes are, on stderr, at most every two seconds and at the end.
fn tell_progress(path: &str, done: i64, total: i64) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let due = last.is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
    if due || done >= total {
        *last = Some(std::time::Instant::now());
        eprintln!(
            "{path}: {} of {}",
            rules::project_file::size_words(done),
            rules::project_file::size_words(total)
        );
    }
}

/// One pass over one project, with the server when this machine is signed in. Says why the
/// pass stopped or failed, if it did.
fn pass_one(c: &mut Ctx, p: &ProjectRow) -> Result<Option<rules::Refusal>, Stop> {
    let Some(server) = signed_in(&c.folders) else {
        return Ok(None);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(unexpected)?;
    let options = files::PassOptions::core(Duration::from_secs(60));
    let r = runtime.block_on(files::pass(
        &mut c.store,
        &c.folders,
        &p.id,
        Some(&server),
        &options,
    ));
    Ok(r.stopped.or(r.failed.map(|f| f.refusal())))
}

/// What `status` says of a project of this machine whose repository is in `there` now, which has
/// this folder.
fn not_in_the_others(
    p: &api::project::LocalProjectView,
    there: &api::project::ProjectRef,
    folder: Option<&str>,
) -> String {
    if p.counts.files == 0 {
        return format!(
            "  Its repository is in the project {} now. No project file is left here, but \
             something else is in this folder, so it stays.",
            there.name
        );
    }
    let saved = if p.repositories.is_empty() {
        ""
    } else {
        ", and neither is what is saved here from now on"
    };
    let Some(team) = &p.share_to else {
        return format!(
            "  Its repository is in the project {} now. These files are not in it{saved}.\n  \
             Move what you still need to {}",
            there.name,
            folder.unwrap_or("that project's folder")
        );
    };
    format!(
        "  The team has its repository in the project {}. These files are not in it{saved}: they \
         are only on this computer.\n  Move them there: {}",
        there.name,
        share_command(p, team)
    )
}

/// What a person runs to share the files of `p` with `team`.
pub(super) fn share_command(
    p: &api::project::LocalProjectView,
    team: &api::project::TeamRef,
) -> String {
    let name = std::path::Path::new(&p.folder)
        .file_name()
        .map_or(p.project.name.clone().into(), |n| n.to_string_lossy());
    format!("rondun files share {name} --team \"{}\"", team.name)
}

/// What `status` says of a project of a team in which something waits for a person's yes, or that
/// asks first.
fn waits_for_a_yes(p: &api::project::LocalProjectView) -> Option<String> {
    let (team, line) = p.waits_for_a_yes()?;
    Some(format!("  {line}\n  Share: {}", share_command(p, &team)))
}

fn status(c: &mut Ctx) -> Result<(), Stop> {
    let all = views::projects(&mut c.store, &c.folders, Surface::Command).map_err(said)?;
    let all = views::projects_answer(all);
    if all.projects.is_empty() {
        println!("No project files on this machine yet.");
        return Ok(());
    }
    let folders: std::collections::BTreeMap<String, String> = all
        .projects
        .iter()
        .map(|p| (p.project.id.as_str().to_owned(), p.folder.clone()))
        .collect();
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
        if n.not_here > 0 {
            println!(
                "  {} kept by the team and not on this machine (rondun files get <path>)",
                n.not_here
            );
        }
        if let Some(why) = &p.stopped {
            println!("  Stopped: {}", why.message);
        }
        if p.is_looked_up() {
            println!(
                "  {}: what is saved now goes along to it, and this folder may be another one then.",
                ProjectLink::LookedUp.label()
            );
        }
        if let Some(there) = &p.repository_now_in {
            let folder = folders.get(there.id.as_str()).map(String::as_str);
            println!("{}", not_in_the_others(&p, there, folder));
        }
        if let Some(line) = waits_for_a_yes(&p) {
            println!("{line}");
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
    for what in files::hidden::seen(&c.folders) {
        println!("Take care: {what}");
    }
    for folder in files::mirror::without_project(&mut c.store, &c.folders).map_err(said)? {
        println!(
            "Take care: the files in {} belong to no project any more and go nowhere. Move what \
             you still need to the project's folder, or delete that folder.",
            folder.display()
        );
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
