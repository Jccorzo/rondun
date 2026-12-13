//! `sign-in`, `sign-out`, `join` and `leave` (plan 01, 2 and 3.2). Owner: the team area.

use super::{Exit, not_built};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Connect this machine to the team server with a code you approve in the browser.
    SignIn,
    /// Sign this machine out.
    SignOut,
    /// Move this repository's home to a team.
    Join { team: String },
    /// Leave the team; your own records stay on this machine.
    Leave,
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::SignIn => not_built("sign-in"),
        Command::SignOut => not_built("sign-out"),
        Command::Join { .. } => not_built("join"),
        Command::Leave => not_built("leave"),
    }
}
