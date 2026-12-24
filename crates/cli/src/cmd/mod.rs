//! One module per area. Each defines its subcommands (`Command`) and `run`. Owners are listed in
//! AGENTS.md ("Parallel work").

pub mod board;
pub mod checkpoint;
pub mod cloud;
pub mod connect;
pub mod core;
pub mod fence;
pub mod files;
pub mod hook;
pub mod mcp;
pub mod pilot;
pub mod team;
pub mod update;

use std::process::ExitCode;

/// Who runs this command: a person, an agent, or nobody can say. The one place that looks, for a
/// commit's session and for what only a person decides.
fn run_by(store: &mut store::Store, folders: &platform::Folders) -> store::Result<store::RunBy> {
    let now = local_core::daemon::system_now();
    // A session's start or end that the store had no time for says whose the command is.
    let _ = store.drain_spool(&folders.spool(), now);
    store.run_by(&platform::above(std::process::id()), now)
}

/// How the command ends (plan 01, 4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// 0
    Done,
    /// 1
    Unexpected,
    /// 2
    WrongUse,
    /// 3: a 409 from the local store or the server.
    Conflict,
    /// 4
    ServerNotReached,
}

impl Exit {
    pub fn code(self) -> u8 {
        match self {
            Exit::Done => 0,
            Exit::Unexpected => 1,
            Exit::WrongUse => 2,
            Exit::Conflict => 3,
            Exit::ServerNotReached => 4,
        }
    }

    /// The exit for a refusal or failure code from `rules`.
    pub fn for_refusal(code: rules::Code) -> Exit {
        match code.exit_code() {
            1 => Exit::Unexpected,
            3 => Exit::Conflict,
            4 => Exit::ServerNotReached,
            _ => Exit::WrongUse,
        }
    }
}

impl From<Exit> for ExitCode {
    fn from(e: Exit) -> ExitCode {
        ExitCode::from(e.code())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_map_to_exit_codes() {
        assert_eq!(Exit::for_refusal(rules::Code::ItemTaken).code(), 3);
        assert_eq!(Exit::for_refusal(rules::Code::BadInput).code(), 2);
        assert_eq!(Exit::for_refusal(rules::Code::NoAnswer).code(), 4);
        assert_eq!(Exit::for_refusal(rules::Code::LocalStore).code(), 1);
        for &code in <rules::Code as rules::ClosedList>::ALL {
            assert_eq!(i32::from(Exit::for_refusal(code).code()), code.exit_code());
        }
    }
}
