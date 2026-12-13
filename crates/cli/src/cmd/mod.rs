//! One module per area. Each defines its subcommands (`Command`) and `run`. Owners are listed in
//! AGENTS.md ("Parallel work").

pub mod board;
pub mod checkpoint;
pub mod cloud;
pub mod connect;
pub mod core;
pub mod hook;
pub mod mcp;
pub mod team;

use std::process::ExitCode;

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

    /// The exit for a refusal from `rules`.
    pub fn for_refusal(code: rules::Code) -> Exit {
        if code.exit_code() == 3 {
            Exit::Conflict
        } else {
            Exit::WrongUse
        }
    }
}

impl From<Exit> for ExitCode {
    fn from(e: Exit) -> ExitCode {
        ExitCode::from(e.code())
    }
}

/// What a stub command says until its area is built.
pub(crate) fn not_built(what: &str) -> Exit {
    eprintln!("agent-sync {what}: not built yet");
    Exit::Unexpected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_map_to_exit_codes() {
        assert_eq!(Exit::for_refusal(rules::Code::ItemTaken).code(), 3);
        assert_eq!(Exit::for_refusal(rules::Code::BadInput).code(), 2);
    }
}
