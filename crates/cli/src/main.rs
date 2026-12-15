//! The `rondun` command (plan 01, 4.3). This file only parses and dispatches: each area's
//! commands live in their own module under `cmd/`, so parallel work touches different files.

mod cmd;

// Dependency edges of the crate map, used by the commands to come.
use adapters as _;
use local_core as _;
use settings_writer as _;

use clap::Parser;
use std::process::ExitCode;

/// rondun: see who works on what, get a warning before two agents touch one file, and
/// continue work in another tool or on another machine.
#[derive(Parser)]
#[command(name = "rondun", version = api::THIS_VERSION)]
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
    #[command(flatten)]
    Fence(cmd::fence::Command),
    #[command(flatten)]
    Pilot(cmd::pilot::Command),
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
        Command::Fence(c) => cmd::fence::run(c),
        Command::Files(c) => cmd::files::run(c),
        Command::Pilot(c) => cmd::pilot::run(c),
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
            "rondun hook start --agent claude-code",
            "rondun connect claude-code --preview",
            "rondun disconnect claude-code",
            "rondun doctor",
            "rondun uninstall",
            "rondun board",
            "rondun claim 42",
            "rondun release",
            "rondun continue 42 --with antigravity",
            "rondun checkpoint show",
            "rondun checkpoint delete",
            "rondun join my-team",
            "rondun leave",
            "rondun team create my-team",
            "rondun sign-in",
            "rondun sign-out",
            "rondun mcp",
            "rondun core",
            "rondun update",
            "rondun files",
            "rondun files status",
            "rondun files list --prefix plans/",
            "rondun files history notes.md",
            "rondun files restore notes.md --version 1",
            "rondun files sync",
            "rondun files share shop --team acme",
            "rondun files follow shop on",
            "rondun files folder shop put-back",
            "rondun files folder shop deleted",
            "rondun files project shop",
            "rondun files shortcut add brand/design/",
            "rondun files shortcut remove brand/design/",
        ] {
            let args: Vec<&str> = line.split(' ').collect();
            assert!(Cli::try_parse_from(&args).is_ok(), "{line}");
        }
    }
}
