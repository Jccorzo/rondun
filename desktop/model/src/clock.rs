//! Times as people read them. The app passes the system's offset from UTC; nothing here reads a
//! clock.

pub use rules::Millis;

/// The local wall clock's offset from UTC, in minutes, as the app read it at start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offset(pub i32);

/// `14:05`: hours and minutes of `at` on the local wall clock.
pub fn hh_mm(at: Millis, offset: Offset) -> String {
    let local = at.0 + i64::from(offset.0) * 60_000;
    let minutes = local.div_euclid(60_000).rem_euclid(24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// `2026-12-15`: local civil date of `at`, in ISO `YYYY-MM-DD` format.
pub fn iso_date(at: Millis, offset: Offset) -> String {
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = day(at, offset) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// "14:05" when `at` is on the day of `now`, else "2026-12-12 14:05", in local time.
pub fn when(at: Millis, now: Millis, offset: Offset) -> String {
    if day(at, offset) == day(now, offset) {
        return hh_mm(at, offset);
    }
    format!("{} {}", iso_date(at, offset), hh_mm(at, offset))
}

/// The local day of `at`, as a number of days since 1970-01-01: two moments on the same day
/// have the same number.
pub fn day(at: Millis, offset: Offset) -> i64 {
    (at.0 + i64::from(offset.0) * 60_000).div_euclid(86_400_000)
}

/// `40 s`, `12 min`, `2 h 5 min`, `3 d 4 h`: how long, in short words.
pub fn length(of: Millis) -> String {
    let (d, h, m, s) = parts(of);
    match (d, h, m) {
        (0, 0, 0) => format!("{s} s"),
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, 0, _) => format!("{d} d"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

/// `40s`, `12m`, `2h 5m`, `3d 4h`: [`length`] in the fewest letters, for a narrow column.
pub fn short_length(of: Millis) -> String {
    let (d, h, m, s) = parts(of);
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// Whole days, hours, minutes and seconds of a length; a negative one is zero.
fn parts(of: Millis) -> (i64, i64, i64, i64) {
    let s = of.0.max(0) / 1000;
    (s / 86_400, s % 86_400 / 3600, s % 3600 / 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_of_another_day_carries_its_date() {
        // 2026-12-13 12:00 UTC.
        let now = Millis(1_797_163_200_000);
        assert_eq!(when(now, now, Offset(0)), "12:00");
        assert_eq!(
            when(Millis(now.0 - 86_400_000), now, Offset(0)),
            "2026-12-12 12:00"
        );
        assert_eq!(when(Millis(0), now, Offset(60)), "1970-01-01 01:00");
    }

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
        assert_eq!(length(Millis::hours(50) + Millis::minutes(3)), "2 d 2 h");
        assert_eq!(length(Millis::hours(72)), "3 d");
        assert_eq!(length(Millis(-5)), "0 s");
        assert_eq!(short_length(Millis(40_000)), "40s");
        assert_eq!(short_length(Millis::minutes(12)), "12m");
        assert_eq!(short_length(Millis::hours(2) + Millis::minutes(5)), "2h 5m");
        assert_eq!(short_length(Millis::hours(3)), "3h");
        assert_eq!(short_length(Millis::hours(50)), "2d 2h");
        assert_eq!(short_length(Millis::hours(48)), "2d");
    }
}
