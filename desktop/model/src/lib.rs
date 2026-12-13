//! One plain struct per desktop screen, with pure update functions: data in, follow-up requests
//! out (desktop/experience.md, section 12.1). No I/O and no GPUI, so its tests run on any system.

// Dependency edges of the crate map, used by the code to come.
use api as _;

pub use rules::words::SessionWord;

#[cfg(test)]
mod tests {
    #[test]
    fn screens_read_the_rules_words() {
        assert_eq!(
            rules::ClosedList::as_str(super::SessionWord::Waiting),
            "waiting"
        );
    }
}
