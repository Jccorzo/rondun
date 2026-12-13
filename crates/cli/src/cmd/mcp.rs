//! `agent-sync mcp`: the local stdio MCP server (plan 01, 4.2), with the tools of `api::mcp`.
//! Owner: the MCP area.

use super::{Exit, not_built};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Run the MCP server on standard input and output (started by the tools).
    Mcp,
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::Mcp => not_built("mcp"),
    }
}
