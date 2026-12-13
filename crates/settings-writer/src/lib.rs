//! Preview, apply and undo of a tool's settings file (plan 01, section 2 "Changing a tool's
//! settings").
//!
//! Our entry is inserted as text and every other byte stays; undo removes exactly the text we
//! added. The states of a change and the word "connected" are in `rules::setup`. Files are
//! replaced only through `platform`, which retries a busy file on Windows. A file's own line
//! endings are kept.

// Dependency edges of the crate map, used by the code to come.
use platform as _;

pub use rules::setup::{ConnectionWord, SetupState};

pub mod cloud;

#[cfg(test)]
mod tests {
    use rules::ClosedList;

    #[test]
    fn a_change_starts_planned() {
        assert_eq!(super::SetupState::ALL[0].as_str(), "planned");
    }
}
