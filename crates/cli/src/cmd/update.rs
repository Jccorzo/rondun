//! `agent-sync update` (plan 01, "Start, update, uninstall"). Shared, like `main.rs`.
//!
//! A new version is put in place by `platform::replace_program`: a checked copy beside the
//! command, a stamp file keyed by its version, then renames. Every start of the command
//! finishes an update a crash or a running copy left half way ([`finish_installed`]); this
//! command does the same and says what is in place. Downloading a version is the desktop
//! app's updater for now: the release source and its signing key don't exist yet
//! (docs/owner-steps.md).

use super::Exit;

#[derive(clap::Subcommand)]
pub enum Command {
    /// Finish an update left half way, and say which version is in place.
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
            if command.is_file() {
                println!("The command is in place: {}.", command.display());
            } else {
                println!(
                    "No command is installed at {}. Run the installer.",
                    command.display()
                );
            }
            println!(
                "This copy is agent-sync {}. New versions come from the desktop app, or from the installer.",
                api::THIS_VERSION
            );
            Exit::Done
        }
    }
}
