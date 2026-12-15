//! Weekly counts with no session text.
use crate::{Millis, closed_list};

closed_list! {
    pub enum TallyKind("tally_kind") {
        KeptUncommitted = "kept_uncommitted", "Uncommitted turns kept",
        EditWarning = "edit_warning", "Edit warnings",
        LoopWarning = "loop_warning", "Loop warnings",
        LoopPaused = "loop_paused", "Loops paused",
        RestatedRight = "restated_right", "Right",
        RestatedPartly = "restated_partly", "Partly right",
        RestatedWrong = "restated_wrong", "Wrong",
    }
}

/// The ISO year of a week is the calendar year of its Thursday.
pub fn week_of(at: Millis) -> String {
    fn january(year: i64) -> i64 {
        let y = year - 1;
        y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)
    }
    // The Unix epoch was a Thursday. A Gregorian cycle lasts 146097 days.
    let days = at.0.div_euclid(Millis::DAY.0);
    let thursday = january(1970) + (days + 3).div_euclid(7) * 7;
    let mut year = (400 * thursday).div_euclid(146097) + 1;
    if january(year) > thursday {
        year -= 1;
    }
    if january(year + 1) <= thursday {
        year += 1;
    }
    let week = 1 + (thursday - january(year)) / 7;
    format!("{year:04}-W{week:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn iso_year_changes_on_monday() {
        assert_eq!(week_of(Millis(-1)), "1970-W01");
        let monday = Millis(1_799_020_800_000);
        assert_eq!(week_of(monday - Millis(1)), "2026-W53");
        assert_eq!(week_of(monday), "2027-W01");
        assert_eq!(week_of(Millis(1_609_459_200_000)), "2020-W53");
    }
}
