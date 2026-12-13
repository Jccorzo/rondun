//! The local wall clock's offset from UTC (desktop/experience.md, D9 in docs/open-questions.md).
//!
//! The offset depends on the moment (summer time), and the person may change the time zone while
//! a program runs, so it is asked for each moment, never kept: [`utc_offset_minutes`] reads the
//! system's zone again on every call.

use std::io;

/// Minutes to add to UTC to get the local wall clock at `at_ms` (milliseconds since the Unix
/// epoch): `60` in Paris in winter, `-240` in New York in summer.
pub fn utc_offset_minutes(at_ms: i64) -> io::Result<i32> {
    let minutes = crate::sys::utc_offset_seconds(at_ms.div_euclid(1000))? / 60;
    // No zone on Earth is further than 14 hours from UTC; anything else is a broken answer.
    if minutes.abs() > 14 * 60 {
        return Err(io::Error::other(format!(
            "the system gave a UTC offset of {minutes} minutes"
        )));
    }
    Ok(minutes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now_ms() -> i64 {
        let d = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        i64::try_from(d.as_millis()).unwrap()
    }

    #[test]
    fn the_offset_is_a_real_zones() {
        let m = utc_offset_minutes(now_ms()).unwrap();
        assert!(m.abs() <= 14 * 60, "{m}");
        assert_eq!(m % 15, 0, "every zone is a whole quarter hour: {m}");
    }

    /// The same answer `date +%z` gives, where there is a `date`.
    #[cfg(unix)]
    #[test]
    fn the_offset_is_the_one_date_prints() {
        let out = std::process::Command::new("date")
            .arg("+%z")
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let text = text.trim();
        let sign = if text.starts_with('-') { -1 } else { 1 };
        let hours: i32 = text[1..3].parse().unwrap();
        let minutes: i32 = text[3..5].parse().unwrap();
        // Run twice around `date`, so a change of summer time in between can't fail the test.
        let before = utc_offset_minutes(now_ms()).unwrap();
        let after = utc_offset_minutes(now_ms()).unwrap();
        let printed = sign * (hours * 60 + minutes);
        assert!(printed == before || printed == after, "{text} vs {before}");
    }

    /// Summer time is a change of offset at a moment, read for each moment. Runs in a child
    /// process with `TZ` set, so the test's own zone doesn't matter.
    #[cfg(unix)]
    #[test]
    fn summer_time_is_read_for_each_moment() {
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(exe)
            .args([
                "--exact",
                "time::tests::new_york_child",
                "--ignored",
                "--nocapture",
            ])
            .env("TZ", "America/New_York")
            .env("AGENT_SYNC_TEST_CHILD", "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{text}");
        assert!(text.contains("1 passed"), "the child test ran: {text}");
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "run by summer_time_is_read_for_each_moment, with TZ set"]
    fn new_york_child() {
        if std::env::var("AGENT_SYNC_TEST_CHILD").as_deref() != Ok("1") {
            // Run by hand without TZ: nothing to check.
            return;
        }
        // 2026-01-15T12:00:00Z and 2026-07-15T12:00:00Z.
        assert_eq!(utc_offset_minutes(1_768_478_400_000).unwrap(), -300);
        assert_eq!(utc_offset_minutes(1_784_116_800_000).unwrap(), -240);
    }
}
