//! `checkpoint show|delete` and `continue` (plan 01, 3.7 and 6). Owner: the checkpoint area.

use super::{Exit, not_built};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Saved work.
    #[command(subcommand)]
    Checkpoint(CheckpointCommand),
    /// Continue an item's work here, from this machine or a teammate's.
    Continue {
        item: String,
        /// The tool to continue in.
        #[arg(long = "with")]
        with: Option<String>,
    },
}

#[derive(clap::Subcommand)]
pub enum CheckpointCommand {
    Show,
    Delete,
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::Checkpoint(CheckpointCommand::Show) => not_built("checkpoint show"),
        Command::Checkpoint(CheckpointCommand::Delete) => not_built("checkpoint delete"),
        Command::Continue { .. } => not_built("continue"),
    }
}
