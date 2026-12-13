//! The `agent-sync` command (plan 01, 4.3). This file only parses and dispatches: each area's
//! commands live in their own module under `cmd/`, so parallel work touches different files.

mod cmd;

// Dependency edges of the crate map, used by the commands to come.
use adapters as _;
use local_core as _;
use settings_writer as _;

use clap::Parser;
use std::process::ExitCode;

/// agent-sync: see who works on what, get a warning before two agents touch one file, and
/// continue work in another tool or on another machine.
#[derive(Parser)]
#[command(name = "agent-sync", version = api::THIS_VERSION)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    #[command(flatten)]
    Hook(cmd::hook::Command),
    #[command(flatten)]
    Connect(cmd::connect::Command),
    #[command(flatten)]
    Board(cmd::board::Command),
    #[command(flatten)]
    Checkpoint(cmd::checkpoint::Command),
    #[command(flatten)]
    Team(cmd::team::Command),
    #[command(flatten)]
    Mcp(cmd::mcp::Command),
    #[command(flatten)]
    Core(cmd::core::Command),
    #[command(flatten)]
    Update(cmd::update::Command),
    #[command(flatten)]
    Files(cmd::files::Command),
}

fn main() -> ExitCode {
    // Wrong use exits 2 (plan 01, 4.3); clap's own exit code for it is 2 as well.
    let cli = Cli::parse();
    // An update left half way (a crash, or a running copy on Windows) is finished first, so
    // this run and the next ones use one whole program.
    cmd::update::finish_installed();
    let exit = match cli.command {
        Command::Hook(c) => cmd::hook::run(c),
        Command::Connect(c) => cmd::connect::run(c),
        Command::Board(c) => cmd::board::run(c),
        Command::Checkpoint(c) => cmd::checkpoint::run(c),
        Command::Team(c) => cmd::team::run(c),
        Command::Mcp(c) => cmd::mcp::run(c),
        Command::Core(c) => cmd::core::run(c),
        Command::Update(c) => cmd::update::run(c),
        Command::Files(c) => cmd::files::run(c),
    };
    exit.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn every_command_of_plan_01_parses() {
        for line in [
            "agent-sync hook start --agent claude-code",
            "agent-sync connect claude-code --preview",
            "agent-sync disconnect claude-code",
            "agent-sync doctor",
            "agent-sync uninstall",
            "agent-sync board",
            "agent-sync claim 42",
            "agent-sync release",
            "agent-sync continue 42 --with antigravity",
            "agent-sync checkpoint show",
            "agent-sync checkpoint delete",
            "agent-sync join my-team",
            "agent-sync leave",
            "agent-sync sign-in",
            "agent-sync sign-out",
            "agent-sync mcp",
            "agent-sync core",
            "agent-sync update",
            "agent-sync files",
            "agent-sync files status",
            "agent-sync files list --prefix plans/",
            "agent-sync files history notes.md",
            "agent-sync files restore notes.md --version 1",
            "agent-sync files sync",
            "agent-sync files share shop --team acme",
            "agent-sync files follow shop on",
            "agent-sync files folder shop put-back",
            "agent-sync files folder shop deleted",
            "agent-sync files project shop",
            "agent-sync files shortcut add brand/design/",
            "agent-sync files shortcut remove brand/design/",
        ] {
            let args: Vec<&str> = line.split(' ').collect();
            assert!(Cli::try_parse_from(&args).is_ok(), "{line}");
        }
    }
}
