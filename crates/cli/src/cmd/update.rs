//! `agent-sync update` (plan 01, "Start, update, uninstall"). Shared, like `main.rs`.
//!
//! The same updater as the desktop app's (the `update` crate): it reads the signed list of
//! versions under release.conf's `DOWNLOAD_BASE`, downloads the newer command into a part file
//! beside the installed one, checks its SHA-256 and ed25519 signature, and puts it in place, each
//! step under the command folder's update lock. Every start of the command first finishes an
//! update a crash or a running copy left half way ([`finish_installed`]). Until the product has
//! its domain and its signing key, the command says so and changes nothing
//! (docs/owner-steps.md).

use super::Exit;
use rules::update::{Update, UpdateFailure};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Download and put in place a newer version of the command, if there is one.
    Update,
}

/// Finishes an update of the installed command, if one was left half way. Quiet: a hook runs
/// this too, and a tool shows what a hook prints. Does nothing while another copy updates.
pub fn finish_installed() {
    if let Ok(folders) = platform::Folders::from_env() {
        let _ = platform::finish_update(&folders.command());
    }
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::Update => {
            let folders = match platform::Folders::from_env() {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("agent-sync update: {e}");
                    return Exit::Unexpected;
                }
            };
            let command = folders.command();
            if let Err(e) = platform::finish_update(&command) {
                eprintln!("agent-sync update: {}: {e}", command.display());
                return Exit::Unexpected;
            }
            if !command.is_file() {
                println!(
                    "No command is installed at {}. Run the installer.",
                    command.display()
                );
                return Exit::Done;
            }
            let current = api::THIS_VERSION;
            let base = settings_writer::cloud::ReleasePlaces::get().download_base;
            let feed = match update::Feed::published(&base) {
                Ok(f) => f,
                Err(why) => {
                    println!("The command is in place: {}.", command.display());
                    println!("This copy is agent-sync {current}. {why}");
                    return Exit::Done;
                }
            };
            let want = update::Want {
                program: "agent-sync".into(),
                target: update::this_target(),
                current: current.to_string(),
                path: command,
            };
            let end = update::run(&feed, &want, |state| {
                if !state.is_done() {
                    println!("{}", state.says(current));
                }
            });
            let text = end.says(current);
            match end {
                Update::Idle | Update::Replaced { .. } => {
                    println!("{text}");
                    Exit::Done
                }
                Update::Busy => {
                    eprintln!("agent-sync update: {text}");
                    Exit::Conflict
                }
                Update::Failed(UpdateFailure::List(_) | UpdateFailure::Download(_)) => {
                    eprintln!("agent-sync update: {text}");
                    Exit::ServerNotReached
                }
                _ => {
                    eprintln!("agent-sync update: {text}");
                    Exit::Unexpected
                }
            }
        }
    }
}
