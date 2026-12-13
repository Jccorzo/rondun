//! `board`, `claim` and `release` (plan 01, 4.3), read from and written to the local store.
//! Owner: the store area.

use super::{Exit, not_built};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Who is on what.
    Board,
    /// Take an item, by issue number or id.
    Claim { item: String },
    /// Let go of the item this session holds.
    Release,
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::Board => not_built("board"),
        Command::Claim { .. } => not_built("claim"),
        Command::Release => not_built("release"),
    }
}
