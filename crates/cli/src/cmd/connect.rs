//! `connect`, `disconnect`, `doctor` and `uninstall` (plan 01, 2 and 4.3). Owner: the
//! settings-writer area.

use super::{Exit, not_built};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Show, then write, the hooks in a tool's settings.
    Connect {
        tool: Option<String>,
        /// Show the exact change and write nothing.
        #[arg(long)]
        preview: bool,
    },
    /// Remove exactly what `connect` added.
    Disconnect { tool: Option<String> },
    /// Check the hooks, the store, the core, the server and the clock.
    Doctor,
    /// Undo every settings change, remove the login item and the command.
    Uninstall,
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::Connect { .. } => not_built("connect"),
        Command::Disconnect { .. } => not_built("disconnect"),
        Command::Doctor => not_built("doctor"),
        Command::Uninstall => not_built("uninstall"),
    }
}
