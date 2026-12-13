//! `connect`, `disconnect`, `doctor` and `uninstall` (plan 01, 2 and 4.3). Owner: the
//! settings-writer area.
//!
//! Each command shows the exact change first. `connect` writes only after the person says yes
//! (or passes `--yes`); between the preview and the write, the file is read again under a lock,
//! and if it changed nothing is written.

use super::Exit;

pub(crate) mod gate;
use rules::session::Agent;
use rules::{ClosedList, Millis};
use settings_writer::diff::{self, Line};
use settings_writer::{
    Applied, Change, Error, FilePreview, Journal, Machine, RealDisk, Undone, Writer, agent_named,
};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Show, then write, the hooks in a tool's settings: claude-code, antigravity, codex or
    /// grok-build. Without a tool, every tool installed here.
    Connect {
        tool: Option<String>,
        /// Show the exact change and write nothing.
        #[arg(long)]
        preview: bool,
        /// Write without asking.
        #[arg(long)]
        yes: bool,
        /// Write this repository's files for a tool's cloud sandboxes instead: claude-code,
        /// cursor, codex or antigravity. A change to review and commit.
        #[arg(long, value_name = "TOOL", conflicts_with = "tool")]
        cloud: Option<String>,
        /// With --cloud: the team server, asked for the lowest version it accepts.
        #[arg(long, requires = "cloud", value_name = "URL")]
        server: Option<String>,
        /// With --cloud: pin the release from this SHA256SUMS file instead of downloading it.
        #[arg(long, requires = "cloud", value_name = "FILE")]
        sha256sums: Option<std::path::PathBuf>,
    },
    /// Remove exactly what `connect` added.
    Disconnect {
        tool: Option<String>,
        /// Show what would be removed and write nothing.
        #[arg(long)]
        preview: bool,
        /// Remove this repository's files for a tool's cloud sandboxes instead.
        #[arg(long, value_name = "TOOL", conflicts_with = "tool")]
        cloud: Option<String>,
    },
    /// Check the hooks, the store, the core, the server and the clock.
    Doctor,
    /// Undo every settings change, remove the login item and the command.
    Uninstall {
        /// Undo without asking.
        #[arg(long)]
        yes: bool,
    },
}

pub fn run(cmd: Command) -> Exit {
    // A repository's files for cloud sandboxes (`cmd::cloud`): a change to commit, not the
    // person's own settings.
    let cmd = match cmd {
        Command::Connect {
            cloud: Some(tool),
            preview,
            server,
            sha256sums,
            ..
        } => {
            return super::cloud::connect(
                &tool,
                super::cloud::ConnectArgs {
                    preview,
                    server,
                    sha256sums,
                },
            );
        }
        Command::Disconnect {
            cloud: Some(tool), ..
        } => return super::cloud::disconnect(&tool),
        cmd => cmd,
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(e) => {
            eprintln!("agent-sync: {e}");
            return Exit::Unexpected;
        }
    };
    match cmd {
        Command::Connect {
            tool, preview, yes, ..
        } => connect(&env, tool.as_deref(), preview, yes),
        Command::Disconnect { tool, preview, .. } => disconnect(&env, tool.as_deref(), preview),
        Command::Doctor => doctor(&env),
        Command::Uninstall { yes } => uninstall(&env, yes),
    }
}

/// This machine's folders and the writer's parts.
struct Env {
    folders: platform::Folders,
    machine: Machine,
    disk: RealDisk,
    journal: StoreJournal,
}

impl Env {
    fn from_process() -> std::io::Result<Env> {
        let folders = platform::Folders::from_env()?;
        let vars = platform::Vars::from_process()?;
        let home = vars.home.clone().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "no home folder is set")
        })?;
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let machine = Machine {
            home,
            windows: folders.os() == platform::Os::Windows,
            command: folders.command().to_string_lossy().into_owned(),
            codex_home: var("CODEX_HOME"),
            claude_config_dir: var("CLAUDE_CONFIG_DIR"),
        };
        let store_path = folders.data().join(store::FILE_NAME);
        // The rows kept in the old journal file move into the store first, once.
        import_old_journal(&folders, &store_path, &|from, to| std::fs::rename(from, to))?;
        Ok(Env {
            disk: RealDisk {
                locks: folders.locks(),
            },
            journal: StoreJournal { path: store_path },
            machine,
            folders,
        })
    }

    fn writer(&self) -> Writer<'_> {
        Writer {
            machine: self.machine.clone(),
            disk: &self.disk,
            journal: &self.journal,
            backups: Some(self.folders.backups()),
        }
    }
}

/// The settings changes in the local store's `setup_changes` table. Each call opens the store and
/// does its load, change and save in one write that holds the store's lock.
pub struct StoreJournal {
    pub path: PathBuf,
}

/// How long `connect` keeps trying a busy store (hooks hold its lock for milliseconds).
const JOURNAL_TRIES: u32 = 10;

fn to_row(c: &Change) -> store::SetupChangeRow {
    store::SetupChangeRow {
        id: c.id.clone(),
        tool: c.tool.clone(),
        file: c.file.clone(),
        sha_before: c.sha_before.clone(),
        pieces: c.pieces.clone(),
        created: c.created.clone(),
        created_file: c.created_file,
        backup: c.backup.clone(),
        state: c.state,
        changed_ms: c.changed_ms,
    }
}

fn from_row(r: &store::SetupChangeRow) -> Change {
    Change {
        id: r.id.clone(),
        tool: r.tool.clone(),
        file: r.file.clone(),
        sha_before: r.sha_before.clone(),
        pieces: r.pieces.clone(),
        created: r.created.clone(),
        created_file: r.created_file,
        backup: r.backup.clone(),
        state: r.state,
        changed_ms: r.changed_ms,
    }
}

impl Journal for StoreJournal {
    fn update(&self, f: &mut dyn FnMut(&mut Vec<Change>)) -> std::io::Result<()> {
        let mut store = store::Store::open(&self.path).map_err(std::io::Error::other)?;
        let mut tries = 0;
        loop {
            let result = store.update_setup_changes(now(), &mut |rows| {
                let mut changes: Vec<Change> = rows.iter().map(from_row).collect();
                f(&mut changes);
                *rows = changes.iter().map(to_row).collect();
            });
            match result {
                Err(store::StoreError::Busy) if tries < JOURNAL_TRIES => tries += 1,
                other => return other.map_err(std::io::Error::other),
            }
        }
    }
}

/// Moves the rows of the settings writer's old file, `<data>/setup-changes.json`, into the
/// store, once. Under the file's old lock: read it, add its rows in one write (a row already in
/// the store is left as it is), and only after that write commits, rename the file to
/// `setup-changes.imported-<ms>.json`. A crash before the rename imports the same rows again
/// next time, which adds nothing. Returns how many rows were added.
pub fn import_old_journal(
    folders: &platform::Folders,
    store_path: &Path,
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<usize> {
    let file = folders.data().join(OLD_JOURNAL);
    if !file.exists() {
        return Ok(0);
    }
    let _held = platform::FileLock::acquire(
        &folders.locks().join("setup-changes.lock"),
        std::time::Duration::from_secs(5),
    )?;
    let bytes = match std::fs::read(&file) {
        Ok(b) => b,
        // Another process imported it while this one waited for the lock.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let rows: Vec<store::SetupChangeRow> = settings_writer::journal::decode(&bytes)?
        .iter()
        .map(to_row)
        .collect();
    let added = store::Store::open(store_path)
        .and_then(|mut s| s.import_setup_changes(&rows, now()))
        .map_err(std::io::Error::other)?;
    let done = folders
        .data()
        .join(format!("setup-changes.imported-{}.json", now().0));
    rename(&file, &done)?;
    Ok(added)
}

/// The settings writer's old journal file, read once by [`import_old_journal`].
const OLD_JOURNAL: &str = "setup-changes.json";

fn now() -> Millis {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    Millis(i64::try_from(ms).unwrap_or(i64::MAX))
}

/// The tool named on the command line, or every tool whose folder exists here.
fn chosen(tool: Option<&str>, only: impl Fn(Agent) -> bool) -> Result<Vec<Agent>, Exit> {
    match tool {
        Some(word) => match agent_named(word) {
            Some(a) => Ok(vec![a]),
            None => {
                eprintln!(
                    "agent-sync: no tool named {word:?}. Name one of: claude-code, antigravity, codex, grok-build"
                );
                Err(Exit::WrongUse)
            }
        },
        None => Ok(settings_writer::AGENTS
            .into_iter()
            .filter(|a| only(*a))
            .collect()),
    }
}

/// Whether a tool seems installed: the folder of one of its files exists.
fn installed(env: &Env, agent: Agent) -> bool {
    settings_writer::targets(agent, &env.machine)
        .iter()
        .any(|t| {
            t.file
                .strip_prefix(&env.machine.home)
                .ok()
                .and_then(|rel| rel.components().next())
                .is_some_and(|top| env.machine.home.join(top).is_dir())
        })
}

fn label(agent: Agent) -> &'static str {
    agent.label()
}

fn print_diff(lines: &[Line]) {
    print!("{}", indent(&diff::render(lines)));
}

fn indent(text: &str) -> String {
    text.lines().map(|l| format!("    {l}\n")).collect()
}

fn print_preview(env: &Env, p: &FilePreview) {
    let path = p.target.file.display();
    if p.already {
        println!(
            "  {}: {path}\n    already connected; nothing to change.",
            p.target.label
        );
        return;
    }
    if p.creates_file() {
        println!("  {}: {path} (a new file)", p.target.label);
    } else {
        println!("  {}: {path}", p.target.label);
    }
    print_diff(&p.diff());
    println!("    What each hook does:");
    for h in p.hooks(&env.machine.command) {
        println!("      {} ({}): {}", h.event, h.does, h.line);
    }
}

/// Asks on the terminal; anything but yes is no.
fn ask(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    if std::io::stdin().lock().read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Whether to write: `--yes`, or a yes on the terminal. Without a terminal, `--yes` is needed.
fn confirmed(yes: bool, question: &str) -> Result<bool, Exit> {
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("agent-sync: nothing was written. Run again with --yes to write this change.");
        return Err(Exit::WrongUse);
    }
    Ok(ask(question))
}

fn exit_for(e: &Error) -> Exit {
    if e.is_conflict() {
        Exit::Conflict
    } else {
        Exit::Unexpected
    }
}

/// The worse of two exits: a conflict over nothing, anything over a conflict.
fn worse(a: Exit, b: Exit) -> Exit {
    let rank = |e: Exit| match e {
        Exit::Done => 0,
        Exit::Conflict => 1,
        _ => 2,
    };
    if rank(b) > rank(a) { b } else { a }
}

fn connect(env: &Env, tool: Option<&str>, preview_only: bool, yes: bool) -> Exit {
    let exit = connect_tools(env, tool, preview_only, yes);
    if exit == Exit::Done {
        git_hook(preview_only, yes)
    } else {
        exit
    }
}

/// In a git repository, offers the `prepare-commit-msg` hook that names the agent session of a
/// commit (`settings_writer::git_hook`); asks first, as for the tools' settings.
fn git_hook(preview_only: bool, yes: bool) -> Exit {
    use settings_writer::git_hook;
    let Ok(here) = std::env::current_dir() else {
        return Exit::Done;
    };
    let Ok(dir) = git_hook::hooks_dir(&here) else {
        return Exit::Done;
    };
    let Some(what) = git_hook::preview(&dir) else {
        return Exit::Done;
    };
    println!("This repository's git hooks:");
    println!("  {what}: commits your agents make here name their session (Agent-Sync-Session).");
    if preview_only {
        return Exit::Done;
    }
    // A hook in the repository's own folder is asked for on its own, at a terminal: `--yes`
    // answers for the tools' settings, not for this.
    let _ = yes;
    if !std::io::stdin().is_terminal() {
        println!("  Run `agent-sync connect` here in a terminal to add it.");
        return Exit::Done;
    }
    if !ask("Add this git hook?") {
        println!("No git hook was added.");
        return Exit::Done;
    }
    let bin = std::env::current_exe().unwrap_or_else(|_| "agent-sync".into());
    match git_hook::install(&dir, &bin) {
        Ok(_) => {
            println!("Added {}.", dir.join(git_hook::HOOK).display());
            Exit::Done
        }
        Err(e) => {
            eprintln!("agent-sync: the git hook wasn't added: {e}");
            Exit::Unexpected
        }
    }
}

/// In a git repository, removes our `prepare-commit-msg` hook and puts back what was there.
fn remove_git_hook(preview_only: bool) {
    use settings_writer::git_hook;
    let Some(dir) = std::env::current_dir()
        .ok()
        .and_then(|h| git_hook::hooks_dir(&h).ok())
    else {
        return;
    };
    if git_hook::state(&dir) == git_hook::HookState::Absent {
        return;
    }
    if preview_only {
        println!(
            "This repository's git hook {} would be removed.",
            dir.join(git_hook::HOOK).display()
        );
        return;
    }
    match git_hook::uninstall(&dir) {
        Ok(_) => println!(
            "Removed the git hook {}; what was there before is back.",
            dir.join(git_hook::HOOK).display()
        ),
        Err(e) => eprintln!("agent-sync: the git hook wasn't removed: {e}"),
    }
}

fn connect_tools(env: &Env, tool: Option<&str>, preview_only: bool, yes: bool) -> Exit {
    let w = env.writer();
    if let Err(e) = w.settle(now()) {
        eprintln!("agent-sync: {e}");
        return Exit::Unexpected;
    }
    let agents = match chosen(tool, |a| installed(env, a)) {
        Ok(a) if a.is_empty() => vec![Agent::ClaudeCode],
        Ok(a) => a,
        Err(e) => return e,
    };
    let mut exit = Exit::Done;
    let mut previews = Vec::new();
    for agent in agents {
        println!("{}:", label(agent));
        let p = w.preview(agent);
        for f in &p.files {
            match f {
                Ok(f) => print_preview(env, f),
                Err(e) => {
                    println!("  {e}");
                    exit = worse(exit, exit_for(e));
                }
            }
        }
        if agent == Agent::Codex {
            println!("  Codex asks you to approve new hooks: run /hooks in Codex once after this.");
        }
        previews.push(p);
    }
    let to_write = previews
        .iter()
        .flat_map(|p| p.files.iter().flatten())
        .any(|f| !f.already);
    if preview_only || !to_write {
        if preview_only && to_write {
            println!("Nothing was written (--preview).");
        }
        return exit;
    }
    match confirmed(yes, "Write these changes?") {
        Ok(true) => {}
        Ok(false) => {
            println!("Nothing was written.");
            return exit;
        }
        Err(e) => return e,
    }
    for p in &previews {
        for (f, r) in p.files.iter().flatten().zip(w.apply(p, now())) {
            match r {
                Ok(Applied::Written { .. }) => println!("Wrote {}.", f.target.file.display()),
                Ok(Applied::Already) => {}
                Err(e) => {
                    println!("{e}");
                    exit = worse(exit, exit_for(&e));
                }
            }
        }
    }
    exit
}

fn undo_word(how: &Undone) -> &'static str {
    match how {
        Undone::NotConnected => "not connected; nothing to remove",
        Undone::Exact => "our entries removed; the rest of the file is as it was",
        Undone::ByContent => {
            "our entries removed (the tool had rewritten the file, so they were found by content)"
        }
        Undone::Deleted => "the file we created removed",
        Undone::AlreadyGone => "our entries were already gone",
    }
}

/// Shows and then makes the undo of each tool. With `confirm`, asks first.
fn undo_tools(env: &Env, agents: &[Agent], preview_only: bool, confirm: Option<bool>) -> Exit {
    let w = env.writer();
    if let Err(e) = w.settle(now()) {
        eprintln!("agent-sync: {e}");
        return Exit::Unexpected;
    }
    let mut exit = Exit::Done;
    let mut any = false;
    for agent in agents {
        for r in w.undo_preview(*agent) {
            match r {
                Ok(u) if u.how == Undone::NotConnected => {}
                Ok(u) => {
                    any = true;
                    println!("{}: {}", u.target.label, u.target.file.display());
                    print_diff(&u.diff());
                }
                Err(e) => {
                    any = true;
                    println!("{e}");
                    exit = worse(exit, exit_for(&e));
                }
            }
        }
    }
    if !any {
        println!("No tool is connected; nothing to remove.");
        return exit;
    }
    if preview_only {
        println!("Nothing was written (--preview).");
        return exit;
    }
    if let Some(yes) = confirm {
        match confirmed(yes, "Remove these entries?") {
            Ok(true) => {}
            Ok(false) => {
                println!("Nothing was written.");
                return Exit::Done;
            }
            Err(e) => return e,
        }
    }
    for agent in agents {
        let files = settings_writer::targets(*agent, &env.machine);
        for (t, r) in files.iter().zip(w.undo(*agent, now())) {
            match r {
                Ok(Undone::NotConnected) => {}
                Ok(how) => println!("{}: {}.", t.file.display(), undo_word(&how)),
                Err(e) => {
                    println!("{e}");
                    exit = worse(exit, exit_for(&e));
                }
            }
        }
    }
    exit
}

fn disconnect(env: &Env, tool: Option<&str>, preview_only: bool) -> Exit {
    let w = env.writer();
    let connected = w.connected_agents();
    let agents = match chosen(tool, |a| connected.contains(&a)) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let exit = undo_tools(env, &agents, preview_only, None);
    if tool.is_none() {
        remove_git_hook(preview_only);
    }
    exit
}

fn uninstall(env: &Env, yes: bool) -> Exit {
    let w = env.writer();
    let agents = w.connected_agents();
    println!("1. Undo every settings change:");
    let exit = undo_tools(env, &agents, false, Some(yes));
    if exit != Exit::Done {
        println!(
            "The command stays until every change is undone. Fix the files above, then run this again."
        );
        return exit;
    }
    if !w.connected_agents().is_empty() {
        return Exit::Done;
    }
    println!("2. Remove the command:");
    let command = env.folders.command();
    match std::fs::remove_file(&command) {
        Ok(()) => println!("   Removed {}.", command.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("   {} isn't there.", command.display())
        }
        Err(e) => println!(
            "   {} couldn't be removed ({e}). Delete it by hand once no tool runs it.",
            command.display()
        ),
    }
    println!(
        "3. The login item belongs to the desktop app; remove the app to remove it. Sign this machine out of its team with `agent-sync sign-out` before removing the command, if it joined one."
    );
    println!(
        "4. Your data is kept in {}. Delete that folder yourself if you don't want it.",
        env.folders.data().display()
    );
    Exit::Done
}

fn doctor(env: &Env) -> Exit {
    let w = env.writer();
    let mut problems = 0;
    if let Err(e) = w.settle(now()) {
        println!("settings journal: {e}");
        problems += 1;
    }
    println!("Hooks:");
    for agent in settings_writer::AGENTS {
        for s in w.status(agent) {
            // Events since the change come from the store, which `doctor` doesn't read yet.
            let word = s.word(false);
            let path = s.target.file.display();
            let detail = match &s.found {
                Err(why) => {
                    problems += 1;
                    format!(" ({why})")
                }
                Ok(_) if word == settings_writer::ConnectionWord::Changed => {
                    problems += 1;
                    " (run `agent-sync disconnect` and connect again, or repair it by hand)".into()
                }
                Ok(_) if word == settings_writer::ConnectionWord::NeedsApproval => {
                    " (approve it with /hooks in Codex)".into()
                }
                Ok(_) => String::new(),
            };
            let state = s
                .change
                .as_ref()
                .map(|c| format!(", change {} {}", c.id, c.state.as_str()))
                .unwrap_or_default();
            println!(
                "  {} ({}): {}{detail}{state}",
                s.target.label,
                path,
                word.label()
            );
        }
    }
    let command = env.folders.command();
    let connected = !w.connected_agents().is_empty();
    if command.is_file() {
        println!("Command: {}", command.display());
    } else if connected {
        problems += 1;
        println!(
            "Command: {} is missing. The hooks do nothing until it is back; run the installer, or `agent-sync uninstall`.",
            command.display()
        );
    } else {
        println!("Command: {} isn't installed there.", command.display());
    }
    println!("Data folder: {}", show(env.folders.data()));
    println!("Merge gate:");
    let secrets = platform::secrets::system(&env.folders);
    let net = local_core::net::NetConfig::from_env();
    let cwd = std::env::current_dir().unwrap_or_default();
    let findings = match (&secrets, &net) {
        (Ok(secrets), Ok(net)) => gate::report(
            &env.folders,
            secrets.as_ref(),
            net,
            &cwd,
            &gate::Gh::default(),
        ),
        (Err(e), _) => vec![gate::Finding {
            level: gate::Level::Fail,
            text: e.to_string(),
        }],
        (_, Err(e)) => vec![gate::Finding {
            level: gate::Level::Fail,
            text: e.to_string(),
        }],
    };
    for f in findings {
        let mark = match f.level {
            gate::Level::Good => "ok",
            gate::Level::Warn => "warning",
            gate::Level::Fail => {
                problems += 1;
                "problem"
            }
        };
        println!("  {mark}: {}", f.text);
    }
    println!("Store, core and clock: not checked by this version.");
    if problems == 0 {
        Exit::Done
    } else {
        Exit::Unexpected
    }
}

fn show(p: &Path) -> String {
    if p.is_dir() {
        p.display().to_string()
    } else {
        format!("{} (not created yet)", p.display())
    }
}

#[cfg(test)]
mod store_journal {
    use super::*;
    use rules::setup::SetupState;

    struct Temp {
        dir: PathBuf,
        folders: platform::Folders,
    }

    impl Temp {
        fn new() -> Temp {
            let dir = std::env::temp_dir().join(format!("as-journal-{}", store::new_id()));
            let vars = platform::Vars {
                agent_sync_home: Some(dir.join("as")),
                home: Some(dir.clone()),
                ..platform::Vars::default()
            };
            let folders = platform::Folders::resolve(platform::Os::current(), &vars).unwrap();
            folders.create().unwrap();
            Temp { dir, folders }
        }

        fn store_path(&self) -> PathBuf {
            self.folders.data().join(store::FILE_NAME)
        }

        fn old_file(&self) -> PathBuf {
            self.folders.data().join(OLD_JOURNAL)
        }

        fn rows(&self) -> Vec<Change> {
            StoreJournal {
                path: self.store_path(),
            }
            .rows()
            .unwrap()
        }

        fn imported_files(&self) -> usize {
            std::fs::read_dir(self.folders.data())
                .unwrap()
                .filter(|e| {
                    e.as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with("setup-changes.imported-")
                })
                .count()
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn change(id: &str, tool: &str, state: SetupState) -> Change {
        Change {
            id: id.into(),
            tool: tool.into(),
            file: format!("/home/ana/.{tool}/settings.json"),
            sha_before: "b".repeat(64),
            pieces: vec![",\n  \"hooks\": {}".into()],
            created: vec![vec!["hooks".into()]],
            created_file: false,
            backup: (state == SetupState::Applied).then(|| format!("/backups/{id}.bak")),
            state,
            changed_ms: Millis(1_800_000_000_000),
        }
    }

    fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::rename(from, to)
    }

    /// The process stops after the import's write and before the rename: the next run finds
    /// the file again, adds nothing, and renames it.
    #[test]
    fn a_crash_before_the_rename_imports_once() {
        let t = Temp::new();
        let old = vec![
            change("a", "claude-code", SetupState::Applied),
            change("b", "codex", SetupState::Undone),
        ];
        std::fs::write(t.old_file(), settings_writer::journal::encode(&old)).unwrap();
        let crash = |_: &Path, _: &Path| Err(std::io::Error::other("killed"));
        assert!(import_old_journal(&t.folders, &t.store_path(), &crash).is_err());
        assert_eq!(t.rows(), old);
        assert!(t.old_file().exists());
        // Meanwhile a change moves; the old file must not move it back.
        StoreJournal {
            path: t.store_path(),
        }
        .update(&mut |rows| rows[0].state = SetupState::Undone)
        .unwrap();
        assert_eq!(
            import_old_journal(&t.folders, &t.store_path(), &rename).unwrap(),
            0
        );
        assert!(!t.old_file().exists());
        assert_eq!(t.imported_files(), 1);
        let states: Vec<SetupState> = t.rows().iter().map(|r| r.state).collect();
        assert_eq!(states, vec![SetupState::Undone, SetupState::Undone]);
        // Nothing left to import.
        assert_eq!(
            import_old_journal(&t.folders, &t.store_path(), &rename).unwrap(),
            0
        );
    }

    /// The import stops half way, on a row the table refuses: nothing is kept and the file
    /// stays where it is, for the next run.
    #[test]
    fn a_failed_import_keeps_nothing_and_leaves_the_file() {
        let t = Temp::new();
        let mut bad = change("c", "notepad", SetupState::Applied);
        bad.backup = None;
        let old = vec![change("a", "claude-code", SetupState::Applied), bad];
        std::fs::write(t.old_file(), settings_writer::journal::encode(&old)).unwrap();
        assert!(import_old_journal(&t.folders, &t.store_path(), &rename).is_err());
        assert!(t.rows().is_empty());
        assert!(t.old_file().exists());
        assert_eq!(t.imported_files(), 0);
    }

    #[test]
    fn the_writer_moves_rows_in_the_store() {
        let t = Temp::new();
        let j = StoreJournal {
            path: t.store_path(),
        };
        j.update(&mut |rows| rows.push(change("a", "claude-code", SetupState::Planned)))
            .unwrap();
        j.update(&mut |rows| rows[0].state = SetupState::Dropped)
            .unwrap();
        assert_eq!(j.rows().unwrap()[0].state, SetupState::Dropped);
        // A move rules::setup has not is refused, and the row stays.
        assert!(
            j.update(&mut |rows| rows[0].state = SetupState::Applied)
                .is_err()
        );
        assert_eq!(j.rows().unwrap()[0].state, SetupState::Dropped);
    }
}

#[cfg(test)]
mod cloud_agents_md {
    use clap::Parser;
    use rules::ClosedList;
    use rules::session::Agent;
    use settings_writer::cloud::{self, Options, ReleasePlaces, SESSION_FROM_BRANCH, Step};

    /// The command between backticks after "Then run" in the `AGENTS.md` that `connect --cloud`
    /// writes. Before, it was `checkpoint --agent <tool>`, which this command line refuses.
    fn command_in_agents_md(agent: Agent) -> String {
        let options = Options {
            pin: None,
            server_url: None,
        };
        let steps = cloud::connect(agent, &options, &ReleasePlaces::get(), &|_| None);
        let text = steps
            .iter()
            .find_map(|s| match s {
                Step::Write { path, text } if path == "AGENTS.md" => Some(text.clone()),
                _ => None,
            })
            .expect("an AGENTS.md section");
        let after = text.split("Then run `").nth(1).expect("a command to run");
        after[..after.find('`').unwrap()].to_owned()
    }

    #[test]
    fn clouds_without_hooks_are_told_a_command_that_exists() {
        for agent in [Agent::Codex, Agent::Antigravity] {
            let line = command_in_agents_md(agent);
            // The shell fills in the branch; any branch name will do here.
            let line = line.replace(SESSION_FROM_BRANCH, "codex/fix-login");
            let args: Vec<&str> = line.split(' ').collect();
            assert_eq!(args[0], "~/.agent-sync/bin/agent-sync", "{line}");
            let parsed = crate::Cli::try_parse_from(
                std::iter::once("agent-sync").chain(args[1..].iter().copied()),
            )
            .unwrap_or_else(|e| panic!("`{line}` doesn't parse: {e}"));
            let crate::Command::Checkpoint(crate::cmd::checkpoint::Command::Checkpoint(
                crate::cmd::checkpoint::CheckpointCommand::Save {
                    session, agent: a, ..
                },
            )) = parsed.command
            else {
                panic!("`{line}` isn't checkpoint save");
            };
            assert_eq!(session, "codex/fix-login");
            assert_eq!(a, agent.as_str());
        }
    }
}
