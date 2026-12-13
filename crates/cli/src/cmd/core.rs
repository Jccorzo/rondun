//! `agent-sync core`: the background process of `local-core` (plan 01, 2). Owner: the
//! local-core area.

use super::{Exit, not_built};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Run the core (started by the desktop app, or by a hook to send the outbox).
    Core,
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::Core => not_built("core"),
    }
}
