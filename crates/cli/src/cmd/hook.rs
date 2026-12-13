//! `agent-sync hook <event> --agent <agent>`: what each tool's hooks run (plan 01, section 5).
//! Owner: the adapters area. On any failure it lets the tool work: it never exits with a code
//! the tool reads as "block", except for a refused edit.

use super::Exit;

#[derive(clap::Subcommand)]
pub enum Command {
    /// Run by a tool's hook: read the event, record it, answer the tool.
    Hook {
        /// The tool's own event name, such as `PreToolUse`, or a common event.
        event: String,
        /// Which tool runs the hook.
        #[arg(long)]
        agent: String,
    },
}

pub fn run(cmd: Command) -> Exit {
    match cmd {
        // Until the adapters are built, a hook does nothing and lets the tool continue.
        Command::Hook { .. } => Exit::Done,
    }
}
