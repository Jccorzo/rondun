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

closed_list! {
    /// After a takeover, in a pilot: did the restatement list what the person said?
    pub enum RestatementGrade("restatement_grade") {
        Right = "right", "Right",
        Partly = "partly", "Partly",
        Wrong = "wrong", "Wrong",
    }
}

impl RestatementGrade {
    /// The tally an answer adds.
    pub fn tally(self) -> TallyKind {
        match self {
            RestatementGrade::Right => TallyKind::RestatedRight,
            RestatementGrade::Partly => TallyKind::RestatedPartly,
            RestatementGrade::Wrong => TallyKind::RestatedWrong,
        }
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

pub const SAME_TEST_FAILS: u32 = 3;
pub const NO_CHANGE_FOR: Millis = Millis::minutes(20);
pub const TOOLS_WITHOUT_CHANGE: u32 = 15;
pub const SAME_COMMAND: u32 = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoopFacts {
    pub failing_repeats: u32,
    pub failing_fingerprint: Option<[u8; 32]>,
    pub same_command_repeats: u32,
    pub tool_calls_since_change: u32,
    pub last_change_at: Millis,
    pub last_tool_at: Option<Millis>,
}

closed_list! {
    pub enum LoopSignal("loop_signal") {
        SameTestFailing="same_test_failing","The same test keeps failing",
        NoChange="no_change","Tools keep running without an edit",
        SameCommand="same_command","The same command keeps running",
    }
}
closed_list! {
    pub enum LoopState("loop_state") {
        Clear="clear","No warning",
        Warned="warned","Warned",
        Dismissed="dismissed","Dismissed",
        Pausing="pausing","Pausing",
        Paused="paused","Paused",
    }
}

/// An idle tool should not trigger a warning just because time passed.
pub fn loop_signal(f: &LoopFacts, now: Millis) -> Option<LoopSignal> {
    let last = f.last_tool_at?;
    if last > now || last < f.last_change_at || now - last >= NO_CHANGE_FOR {
        return None;
    }
    if f.failing_fingerprint.is_some() && f.failing_repeats >= SAME_TEST_FAILS {
        Some(LoopSignal::SameTestFailing)
    } else if f.same_command_repeats >= SAME_COMMAND {
        Some(LoopSignal::SameCommand)
    } else if f.tool_calls_since_change >= TOOLS_WITHOUT_CHANGE
        && now - f.last_change_at >= NO_CHANGE_FOR
    {
        Some(LoopSignal::NoChange)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopMove {
    Warn,
    Dismiss,
    Pause,
    Stopped,
    Changed,
    Resume,
}

pub fn loop_step(from: LoopState, action: LoopMove) -> Result<LoopState, crate::Refusal> {
    use LoopState::*;
    match (from, action) {
        (Clear, LoopMove::Warn) => Ok(Warned),
        (Warned, LoopMove::Dismiss) => Ok(Dismissed),
        (Warned, LoopMove::Pause) => Ok(Pausing),
        (Pausing, LoopMove::Stopped) => Ok(Paused),
        (Clear | Warned | Dismissed, LoopMove::Changed) | (Paused, LoopMove::Resume) => Ok(Clear),
        _ => Err(crate::Refusal::new(crate::Code::WrongState)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signals_start_at_the_threshold_and_expire_when_idle() {
        let now = NO_CHANGE_FOR;
        let mut f = LoopFacts {
            failing_fingerprint: Some([1; 32]),
            failing_repeats: SAME_TEST_FAILS - 1,
            same_command_repeats: SAME_COMMAND - 1,
            tool_calls_since_change: TOOLS_WITHOUT_CHANGE - 1,
            last_tool_at: Some(now - Millis(1)),
            ..Default::default()
        };
        assert_eq!(loop_signal(&f, now), None);
        f.tool_calls_since_change += 1;
        assert_eq!(loop_signal(&f, now - Millis(1)), None);
        assert_eq!(loop_signal(&f, now), Some(LoopSignal::NoChange));
        f.same_command_repeats += 1;
        assert_eq!(loop_signal(&f, now), Some(LoopSignal::SameCommand));
        f.failing_repeats += 1;
        assert_eq!(loop_signal(&f, now), Some(LoopSignal::SameTestFailing));
        assert_eq!(loop_signal(&f, now + NO_CHANGE_FOR), None);
    }

    #[test]
    fn warning_is_once_per_loop_and_pausing_must_finish() {
        use crate::ClosedList;
        use LoopMove::*;
        use LoopState::*;
        let moves = [
            (Clear, Warn, Warned),
            (Warned, Dismiss, Dismissed),
            (Warned, Pause, Pausing),
            (Pausing, Stopped, Paused),
            (Clear, Changed, Clear),
            (Dismissed, Changed, Clear),
            (Warned, Changed, Clear),
            (Paused, Resume, Clear),
        ];
        for &state in LoopState::ALL {
            for action in [Warn, Dismiss, Pause, Stopped, Changed, Resume] {
                let expected = moves
                    .iter()
                    .find(|(s, a, _)| *s == state && *a == action)
                    .map(|(_, _, to)| *to);
                assert_eq!(loop_step(state, action).ok(), expected);
            }
        }
    }

    #[test]
    fn iso_year_changes_on_monday() {
        assert_eq!(week_of(Millis(-1)), "1970-W01");
        let monday = Millis(1_799_020_800_000);
        assert_eq!(week_of(monday - Millis(1)), "2026-W53");
        assert_eq!(week_of(monday), "2027-W01");
        assert_eq!(week_of(Millis(1_609_459_200_000)), "2020-W53");
    }
}
