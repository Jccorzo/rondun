//! A stop belongs to one interruption of a session. Another turn can open a new stop.
use crate::refusal::refuse;
use crate::session::{PauseReason, SessionWord};
use crate::{Code, Millis, Refusal, closed_list};

mod reset;
pub use reset::{PHRASE_MAX, RESET_MAX_AHEAD, reset_at, reset_phrase};

closed_list! {
    pub enum StopKind("stop_kind") {
        Limit = "limit", "usage limit",
        Billing = "billing", "billing",
        Error = "error", "error",
        LeaseRanOut = "lease", "no news",
    }
}

closed_list! {
    pub enum StopState("stop_state") {
        Open = "open", "Stopped",
        Continued = "continued", "Continued elsewhere",
        Resumed = "resumed", "Working again",
        Dropped = "dropped", "Dismissed",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopMove<'a> {
    Continue { takeover: &'a str },
    Resume,
    Drop,
}

pub fn stop_step(from: StopState, action: StopMove<'_>) -> Result<StopState, Refusal> {
    if from != StopState::Open {
        return refuse(Code::WrongState);
    }
    match action {
        StopMove::Continue { takeover } if takeover.trim().is_empty() => refuse(Code::BadInput),
        StopMove::Continue { .. } => Ok(StopState::Continued),
        StopMove::Resume => Ok(StopState::Resumed),
        StopMove::Drop => Ok(StopState::Dropped),
    }
}

/// Use the word read with the current lease, including a pause whose lease ran out.
pub fn stop_of(word: SessionWord, pause: Option<PauseReason>) -> Option<StopKind> {
    match word {
        SessionWord::Stopped => Some(match pause? {
            PauseReason::RateLimit => StopKind::Limit,
            PauseReason::Billing => StopKind::Billing,
            PauseReason::Error => StopKind::Error,
            // A deliberate pause is counted once in the ledger, without a stop notification.
            PauseReason::Person => return None,
        }),
        SessionWord::Quiet => Some(StopKind::LeaseRanOut),
        SessionWord::Working
        | SessionWord::Waiting
        | SessionWord::Ended
        | SessionWord::TakenOver => None,
    }
}

pub fn should_notify(state: StopState, notified_at: Option<Millis>) -> bool {
    state == StopState::Open && notified_at.is_none()
}

/// The line on a stopped card once the limit's reset time has passed.
pub const LIMIT_HAS_RESET: &str = "The limit has reset.";

/// When a limit resets, as the person reads it: "18:00" today, "tomorrow at 09:00", or "on Wed
/// 23 Dec at 09:00". `offset_minutes`: the person's offset from UTC at `now`.
fn reset_when(resets_at: Millis, now: Millis, offset_minutes: i32, at: &str) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let offset = Millis::minutes(i64::from(offset_minutes));
    let day = |t: Millis| (t + offset).0.div_euclid(Millis::DAY.0);
    let local = (resets_at + offset).0.rem_euclid(Millis::DAY.0) / Millis::MINUTE.0;
    let clock = format!("{:02}:{:02}", local / 60, local % 60);
    let (d, n) = (day(resets_at), day(now));
    if d == n {
        clock
    } else if d == n + 1 {
        format!("tomorrow {at}{clock}")
    } else {
        let (_, month, date) = reset::civil_from_days(d);
        format!(
            "on {} {date} {} {at}{clock}",
            DAYS[d.rem_euclid(7) as usize],
            MONTHS[month as usize - 1]
        )
    }
}

/// The line on a stopped card that says when its usage limit resets: "The limit resets at
/// 18:00.", "The limit resets tomorrow at 09:00.", "The limit resets on Wed 23 Dec at 09:00.";
/// [`LIMIT_HAS_RESET`] once the time has passed.
pub fn limit_reset_line(resets_at: Millis, now: Millis, offset_minutes: i32) -> String {
    if !resets_at.is_after(now) {
        return LIMIT_HAS_RESET.to_owned();
    }
    let when = reset_when(resets_at, now, offset_minutes, "at ");
    if when.starts_with(|c: char| c.is_ascii_digit()) {
        format!("The limit resets at {when}.")
    } else {
        format!("The limit resets {when}.")
    }
}

/// The button that puts a stopped card aside until its limit resets: "Wait until 18:00", "Wait
/// until tomorrow 09:00", "Wait until Wed 23 Dec 09:00". `None` once the time has passed.
pub fn wait_until_label(resets_at: Millis, now: Millis, offset_minutes: i32) -> Option<String> {
    if !resets_at.is_after(now) {
        return None;
    }
    let when = reset_when(resets_at, now, offset_minutes, "");
    let when = when.strip_prefix("on ").unwrap_or(&when);
    Some(format!(
        "{} {when}",
        crate::ClosedList::label(crate::attention::AsideWord::WaitUntil)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    #[test]
    fn the_reset_line_says_today_tomorrow_or_the_day() {
        // 2026-12-16 17:00 UTC, a Wednesday; Madrid is UTC+1.
        let now = Millis(1_797_440_400_000);
        let at = |h: i64| now + Millis::hours(h);
        assert_eq!(
            limit_reset_line(at(2), now, 60),
            "The limit resets at 20:00."
        );
        assert_eq!(
            limit_reset_line(at(16), now, 60),
            "The limit resets tomorrow at 10:00."
        );
        assert_eq!(
            limit_reset_line(at(40), now, 60),
            "The limit resets on Fri 18 Dec at 10:00."
        );
        assert_eq!(limit_reset_line(now, now, 60), "The limit has reset.");
        assert_eq!(
            wait_until_label(at(2), now, 60).as_deref(),
            Some("Wait until 20:00")
        );
        assert_eq!(
            wait_until_label(at(16), now, 60).as_deref(),
            Some("Wait until tomorrow 10:00")
        );
        assert_eq!(
            wait_until_label(at(40), now, 60).as_deref(),
            Some("Wait until Fri 18 Dec 10:00")
        );
        assert_eq!(wait_until_label(at(-1), now, 60), None);
        // The day is the person's: 23:30 UTC is already tomorrow in Madrid.
        assert_eq!(
            limit_reset_line(now + Millis::minutes(390), now, 60),
            "The limit resets tomorrow at 00:30."
        );
    }

    #[test]
    fn each_stop_closes_once() {
        for &from in StopState::ALL {
            assert_eq!(should_notify(from, None), from == StopState::Open);
            assert!(!should_notify(from, Some(Millis::ZERO)));
            for (action, to) in [
                (StopMove::Continue { takeover: "t" }, StopState::Continued),
                (StopMove::Resume, StopState::Resumed),
                (StopMove::Drop, StopState::Dropped),
            ] {
                let result = stop_step(from, action);
                if from == StopState::Open {
                    assert_eq!(result.unwrap(), to);
                } else {
                    assert_eq!(result.unwrap_err().code, Code::WrongState);
                }
            }
        }
        assert!(stop_step(StopState::Open, StopMove::Continue { takeover: "" }).is_err());
    }

    #[test]
    fn only_stopped_and_quiet_open_stops() {
        for &word in SessionWord::ALL {
            for (reason, kind) in [
                (None, None),
                (Some(PauseReason::RateLimit), Some(StopKind::Limit)),
                (Some(PauseReason::Billing), Some(StopKind::Billing)),
                (Some(PauseReason::Error), Some(StopKind::Error)),
                (Some(PauseReason::Person), None),
            ] {
                let expected = match word {
                    SessionWord::Stopped => kind,
                    SessionWord::Quiet => Some(StopKind::LeaseRanOut),
                    _ => None,
                };
                assert_eq!(stop_of(word, reason), expected);
            }
        }
    }
}
