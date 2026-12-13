//! Each coding tool's hook JSON to one common event, and the answer back into the tool's format
//! (plan 01, section 5). Plain functions: no rules, no I/O.
//!
//! Paths in a tool's event are text with a declared style (`posix` or `windows`), never
//! `std::path::Path`; they become repository paths with `/` before claims and the overlap check.

pub use rules::session::Agent;

/// How many tools have adapters.
pub const TOOL_COUNT: usize = 4;

#[cfg(test)]
mod tests {
    use rules::ClosedList;

    #[test]
    fn claude_code_is_a_known_agent() {
        assert_eq!(
            super::Agent::parse("claude-code"),
            Some(super::Agent::ClaudeCode)
        );
    }
}
