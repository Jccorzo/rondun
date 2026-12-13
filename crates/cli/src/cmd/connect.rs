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
        /// Write this repository's files for a tool's cloud sandboxes instead: claude-code,
        /// cursor, codex or antigravity. A change to review and commit.
        #[arg(long, value_name = "TOOL", conflicts_with = "tool")]
        cloud: Option<String>,
        /// With --cloud: the team server, asked for the lowest version it accepts.
        #[arg(long, requires = "cloud", value_name = "URL")]
        server: Option<String>,
        /// With --cloud: pin the release from this SHA256SUMS file instead of downloading it.
        #[arg(long, requires = "cloud", value_name = "FILE")]
        sha256sums: Option<std::path::PathBuf>,
    },
    /// Remove exactly what `connect` added.
    Disconnect {
        tool: Option<String>,
        /// Remove this repository's files for a tool's cloud sandboxes instead.
        #[arg(long, value_name = "TOOL", conflicts_with = "tool")]
        cloud: Option<String>,
    },
    /// Check the hooks, the store, the core, the server and the clock.
    Doctor,
    /// Undo every settings change, remove the login item and the command.
    Uninstall,
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        Command::Connect {
            cloud: Some(tool),
            preview,
            server,
            sha256sums,
            ..
        } => super::cloud::connect(
            &tool,
            super::cloud::ConnectArgs {
                preview,
                server,
                sha256sums,
            },
        ),
        Command::Disconnect {
            cloud: Some(tool), ..
        } => super::cloud::disconnect(&tool),
        Command::Connect { .. } => not_built("connect"),
        Command::Disconnect { .. } => not_built("disconnect"),
        Command::Doctor => not_built("doctor"),
        Command::Uninstall => not_built("uninstall"),
    }
}
