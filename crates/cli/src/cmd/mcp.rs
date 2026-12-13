//! `agent-sync mcp`: the local stdio MCP server (plan 01, 4.2), with the tools of `api::mcp`.
//! Owner: the local-core area.

use super::Exit;

#[derive(clap::Subcommand)]
pub enum Command {
    /// Run the MCP server on standard input and output (started by the tools).
    Mcp,
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::Mcp => {
            let result = platform::Folders::from_env()
                .map_err(|e| e.to_string())
                .and_then(|folders| local_core::daemon::run_mcp(&folders));
            match result {
                Ok(()) => Exit::Done,
                Err(e) => {
                    // Standard output is the protocol's; errors go to standard error.
                    eprintln!("agent-sync mcp: {e}");
                    Exit::Unexpected
                }
            }
        }
    }
}
