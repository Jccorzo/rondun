//! The project files at a hook (plan 07, 4.5 and 6.4). Owner: the files-hook area.
//!
//! - The line an agent is told about the files (`rules::project::briefing_line`): at a session's
//!   start and after a compaction, and for a tool whose start event carries nothing, once, at
//!   the first event that carries text.
//! - In a cloud sandbox, the files step of `local_core::files::cloud`, after the tool has its
//!   answer, within the step's own deadline.
//!
//! Nothing here may stop the tool: every failure ends the step quietly, and the hook exits 0.

use super::Deadline;
use super::repo::Repo;
use adapters::{Event, Reply};
use std::time::Instant;

/// `reply` with the files' line added to the text the agent gets: after the text already there,
/// after an empty line.
pub fn with_line(mut reply: Reply, line: Option<String>) -> Reply {
    let Some(line) = line.filter(|l| !l.is_empty()) else {
        return reply;
    };
    reply.context = Some(match reply.context.take().filter(|t| !t.is_empty()) {
        Some(text) => format!("{}\n\n{line}", text.trim_end_matches('\n')),
        None => line,
    });
    reply
}

/// The files' part of one event. Calls `say` exactly once, as early as it can, with the line
/// for the agent when this event gets one.
pub fn at_event(
    _ev: &Event,
    _repo: &Repo,
    _carries: bool,
    _started: Instant,
    _deadline: &Deadline,
    say: impl FnOnce(Option<String>),
) {
    say(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_goes_after_the_text_already_there() {
        let r = with_line(Reply::default(), Some("files".into()));
        assert_eq!(r.context.as_deref(), Some("files"));
        let r = Reply {
            context: Some("held\n".into()),
            ..Reply::default()
        };
        let r = with_line(r, Some("files".into()));
        assert_eq!(r.context.as_deref(), Some("held\n\nfiles"));
        let r = with_line(Reply::default(), None);
        assert_eq!(r.context, None);
    }
}
