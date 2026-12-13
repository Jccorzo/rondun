//! Times as people read them. The app passes the system's offset from UTC; nothing here reads a
//! clock.

use rules::Millis;

/// The local wall clock's offset from UTC, in minutes, as the app read it at start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offset(pub i32);

/// `14:05`: hours and minutes of `at` on the local wall clock.
pub fn hh_mm(at: Millis, offset: Offset) -> String {
    let local = at.0 + i64::from(offset.0) * 60_000;
    let minutes = local.div_euclid(60_000).rem_euclid(24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The local day of `at`, as a number of days since 1970-01-01: two moments on the same day
/// have the same number.
pub fn day(at: Millis, offset: Offset) -> i64 {
    (at.0 + i64::from(offset.0) * 60_000).div_euclid(86_400_000)
}

/// `40 s`, `12 min`, `2 h 5 min`: how long, in short words.
pub fn length(of: Millis) -> String {
    let s = of.0.max(0) / 1000;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", s / 60)
    } else if s % 3600 / 60 == 0 {
        format!("{} h", s / 3600)
    } else {
        format!("{} h {} min", s / 3600, s % 3600 / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_on_the_local_clock() {
        // 2026-12-13T12:00:00Z
        let noon = Millis(1_797_163_200_000);
        assert_eq!(hh_mm(noon, Offset(0)), "12:00");
        assert_eq!(hh_mm(noon, Offset(-300)), "07:00");
        assert_eq!(hh_mm(noon + Millis::minutes(5), Offset(60)), "13:05");
        assert_eq!(
            day(noon, Offset(0)),
            day(noon + Millis::hours(11), Offset(0))
        );
        assert_ne!(
            day(noon, Offset(0)),
            day(noon + Millis::hours(12), Offset(0))
        );
        assert_eq!(length(Millis(40_000)), "40 s");
        assert_eq!(length(Millis::minutes(12)), "12 min");
        assert_eq!(length(Millis::hours(2) + Millis::minutes(5)), "2 h 5 min");
        assert_eq!(length(Millis::hours(3)), "3 h");
    }
}
