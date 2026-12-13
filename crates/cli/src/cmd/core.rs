//! `agent-sync core`: the background process of `local-core` (plan 01, 2). Owner: the
//! local-core area.

use super::Exit;
use local_core::daemon::{CoreEnd, run_core};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Run the core (started by the desktop app, or by a hook to send the outbox).
    Core,
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::Core => {
            let folders = match platform::Folders::from_env() {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("agent-sync core: {e}");
                    return Exit::Unexpected;
                }
            };
            match run_core(&folders) {
                Ok(CoreEnd::Stopped) => Exit::Done,
                Ok(CoreEnd::AlreadyRunning) => {
                    eprintln!("agent-sync core: a core is already running for you");
                    Exit::Done
                }
                Err(e) => {
                    eprintln!("agent-sync core: {e}");
                    Exit::Unexpected
                }
            }
        }
    }
}
