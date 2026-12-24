//! When a usage limit resets, read from the words a tool gave when it stopped a turn: "resets
//! 6pm", "resets at 6pm (Europe/Madrid)", "try again at Dec 17th, 2026 6:00 PM", "Resets in
//! 3h22m19s", "reset after 2h", "try again in 3 hours". "Try again later" says no time, and
//! gives none. Nothing is guessed: words that don't say a time plainly give none.
//!
//! Time is passed in. A clock time is read in the person's own time zone, whose offset from UTC
//! at `now` the caller passes (the rules never read the environment), unless the words say UTC.
//! A clock time without a date is the next such time after `now`.

use crate::Millis;

/// A reset further ahead than this is not believed.
pub const RESET_MAX_AHEAD: Millis = Millis::days(8);
/// The most of a message [`reset_phrase`] keeps.
pub const PHRASE_MAX: usize = 80;
/// The most a time zone in brackets after a clock time may hold.
const ZONE_MAX: usize = 40;

/// The words a reset time follows.
const LEADS: &[&str] = &["resets", "reset", "try again", "retry", "available again"];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// A date the words gave: the year when they said it, the month and the day.
type Date = (Option<i64>, u32, u32);

/// What the words said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum When {
    /// A clock time, with its date when the words gave one (year, month, day); `utc` when the
    /// words said the time is UTC.
    Clock {
        date: Option<Date>,
        hour: u32,
        minute: u32,
        utc: bool,
    },
    /// A length of time from now.
    In(Millis),
}

/// The part of `text` that says when the limit resets, such as "resets at 6pm (Europe/Madrid)",
/// so a hook keeps no more of a message than that. `None` when no part says a time.
pub fn reset_phrase(text: &str) -> Option<&str> {
    let (start, end, _) = find(text)?;
    let phrase = &text[start..end];
    (phrase.len() <= PHRASE_MAX).then_some(phrase)
}

/// When the limit resets, read from `text` (a whole message, or its [`reset_phrase`]).
/// `offset_minutes`: the person's offset from UTC at `now`. `None` when the text says no time,
/// or one that has passed or is more than [`RESET_MAX_AHEAD`] away.
pub fn reset_at(text: &str, now: Millis, offset_minutes: i32) -> Option<Millis> {
    let (_, _, when) = find(text)?;
    let at = match when {
        When::In(length) => now + length,
        When::Clock {
            date,
            hour,
            minute,
            utc,
        } => {
            let offset = if utc {
                Millis::ZERO
            } else {
                Millis::minutes(i64::from(offset_minutes))
            };
            let local_now = now + offset;
            let in_day = Millis::hours(i64::from(hour)) + Millis::minutes(i64::from(minute));
            let local = match date {
                None => {
                    let today = Millis(local_now.0.div_euclid(Millis::DAY.0) * Millis::DAY.0);
                    let at = today + in_day;
                    if at.is_after(local_now) {
                        at
                    } else {
                        at + Millis::DAY
                    }
                }
                Some((year, month, day)) => {
                    let this_year = civil_from_days(local_now.0.div_euclid(Millis::DAY.0)).0;
                    let at = |y: i64| Some(Millis::days(days_from_civil(y, month, day)?) + in_day);
                    match year {
                        Some(y) => at(y)?,
                        // No year: this year's, or next year's once this year's has passed.
                        None => at(this_year)
                            .filter(|t| t.is_after(local_now))
                            .or_else(|| at(this_year + 1))?,
                    }
                }
            };
            local - offset
        }
    };
    (at.is_after(now) && !at.is_after(now + RESET_MAX_AHEAD)).then_some(at)
}

/// The first place in `text` that says a reset time: its start, its end, and what it says.
fn find(text: &str) -> Option<(usize, usize, When)> {
    let low = text.to_ascii_lowercase();
    let s = low.as_str();
    let mut found: Option<(usize, usize, When)> = None;
    for lead in LEADS {
        for (start, _) in s.match_indices(lead) {
            if found.is_some_and(|(f, ..)| f <= start) {
                break;
            }
            let Some(after) = word(s, start, lead) else {
                continue;
            };
            if let Some((end, when)) = after_lead(s, after) {
                found = Some((start, end, when));
                break;
            }
        }
    }
    found
}

/// What follows a lead word: "in 3 hours", "after 2h", "at 6pm", "on Dec 17 at 6pm", "6pm".
fn after_lead(s: &str, at: usize) -> Option<(usize, When)> {
    let mut i = spaces(s, at);
    if s[i..].starts_with(':') {
        i = spaces(s, i + 1);
    }
    if let Some(next) = word(s, i, "in").or_else(|| word(s, i, "after")) {
        return length(s, spaces(s, next)).map(|(end, l)| (end, When::In(l)));
    }
    if let Some(next) = word(s, i, "at").or_else(|| word(s, i, "on")) {
        i = spaces(s, next);
    }
    absolute(s, i)
}

/// "3h22m19s", "2h", "3 hours", "an hour and 20 minutes".
fn length(s: &str, at: usize) -> Option<(usize, Millis)> {
    let mut i = at;
    let mut total = Millis::ZERO;
    let mut end = None;
    loop {
        let mut j = spaces(s, i);
        if s[j..].starts_with(',') {
            j = spaces(s, j + 1);
        }
        if end.is_some()
            && let Some(next) = word(s, j, "and")
        {
            j = spaces(s, next);
        }
        let (n, after) = match number(s, j) {
            Some(x) => x,
            None => match word(s, j, "an").or_else(|| word(s, j, "a")) {
                Some(next) => (1, spaces(s, next)),
                None => break,
            },
        };
        let unit_at = if after > j && s[after..].starts_with(' ') {
            spaces(s, after)
        } else {
            after
        };
        let unit_end = unit_at
            + s[unit_at..]
                .bytes()
                .take_while(u8::is_ascii_alphabetic)
                .count();
        let unit = match &s[unit_at..unit_end] {
            "d" | "day" | "days" => Millis::DAY,
            "h" | "hr" | "hrs" | "hour" | "hours" => Millis::HOUR,
            "m" | "min" | "mins" | "minute" | "minutes" => Millis::MINUTE,
            "s" | "sec" | "secs" | "second" | "seconds" => Millis::SECOND,
            _ => break,
        };
        total = total + Millis(unit.0.checked_mul(n)?);
        i = unit_end;
        end = Some(unit_end);
    }
    let end = end?;
    (total.is_after(Millis::ZERO)).then_some((end, total))
}

/// A date and a clock time, or a clock time alone.
fn absolute(s: &str, at: usize) -> Option<(usize, When)> {
    let (date, i) = match date(s, at) {
        Some((d, next)) => {
            let mut i = spaces(s, next);
            if s[i..].starts_with(',') {
                i = spaces(s, i + 1);
            }
            if let Some(next) = word(s, i, "at") {
                i = spaces(s, next);
            }
            (Some(d), i)
        }
        None => (None, at),
    };
    let (end, hour, minute, utc) = clock(s, i)?;
    Some((
        end,
        When::Clock {
            date,
            hour,
            minute,
            utc,
        },
    ))
}

/// "Dec 17th, 2026", "december 17", "2026-12-17": (year, month, day) and where it ends.
fn date(s: &str, at: usize) -> Option<(Date, usize)> {
    // 2026-12-17, then a space or a T before the time.
    if let Some((y, i)) = number(s, at)
        && i - at == 4
        && s[i..].starts_with('-')
        && let Some((m, i)) = number(s, i + 1)
        && s[i..].starts_with('-')
        && let Some((d, i)) = number(s, i + 1)
    {
        let i = if s[i..].starts_with('t') { i + 1 } else { i };
        return Some(((Some(y), m as u32, d as u32), i));
    }
    let name_end = at + s[at..].bytes().take_while(u8::is_ascii_alphabetic).count();
    let name = &s[at..name_end];
    let month = MONTHS
        .iter()
        .position(|m| name.len() >= 3 && m.starts_with(&name[..3]) && month_name(name, m))?;
    let mut i = spaces(s, name_end);
    if s[i..].starts_with('.') {
        i = spaces(s, i + 1);
    }
    let (day, mut i) = number(s, i)?;
    for suffix in ["st", "nd", "rd", "th"] {
        if let Some(next) = tail(s, i, suffix) {
            i = next;
            break;
        }
    }
    let mut j = spaces(s, i);
    if s[j..].starts_with(',') {
        j = spaces(s, j + 1);
    }
    let mut year = None;
    if let Some((y, next)) = number(s, j)
        && next - j == 4
        && !s[next..].starts_with(':')
    {
        year = Some(y);
        i = next;
    }
    Some(((year, month as u32 + 1, day as u32), i))
}

/// Whether `name` is the month `short` ("dec"), written short or whole.
fn month_name(name: &str, short: &str) -> bool {
    const WHOLE: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    name == short
        || (name == "sept" && short == "sep")
        || WHOLE.iter().any(|w| *w == name && w.starts_with(short))
}

/// "6pm", "6:30 pm", "18:00", "12am", "18:00:00z", with "UTC" after it or a zone in brackets:
/// where it ends, the hour, the minute, and whether it is UTC. A bare number is no time.
fn clock(s: &str, at: usize) -> Option<(usize, u32, u32, bool)> {
    let (h, mut i) = number(s, at)?;
    if i - at > 2 {
        return None;
    }
    let mut minute = None;
    if s[i..].starts_with(':')
        && let Some((m, next)) = number(s, i + 1)
        && next - (i + 1) == 2
    {
        minute = Some(m);
        i = next;
        // Seconds are dropped.
        if s[i..].starts_with(':')
            && let Some((_, next)) = number(s, i + 1)
            && next - (i + 1) == 2
        {
            i = next;
        }
    }
    let j = spaces(s, i);
    let half = ["am", "a.m.", "pm", "p.m."]
        .iter()
        .find_map(|w| match w.ends_with('.') {
            true => s[j..]
                .starts_with(w)
                .then(|| (w.starts_with('p'), j + w.len())),
            false => tail(s, j, w).map(|next| (w.starts_with('p'), next)),
        });
    let hour = match (half, minute) {
        (Some((pm, next)), _) => {
            if !(1..=12).contains(&h) {
                return None;
            }
            i = next;
            (h % 12) as u32 + if pm { 12 } else { 0 }
        }
        (None, Some(_)) if h <= 23 => h as u32,
        _ => return None,
    };
    let minute = minute.unwrap_or(0);
    if minute > 59 {
        return None;
    }
    let mut utc = false;
    if let Some(next) = tail(s, i, "z") {
        utc = true;
        i = next;
    }
    let j = spaces(s, i);
    if let Some(next) = word(s, j, "utc").or_else(|| word(s, j, "gmt")) {
        utc = true;
        i = next;
    }
    let j = spaces(s, i);
    if s[j..].starts_with('(')
        && let Some(close) = s[j..].find(')')
        && close <= ZONE_MAX
    {
        let zone = s[j + 1..j + close].trim();
        utc |= zone == "utc" || zone == "gmt";
        i = j + close + 1;
    }
    Some((i, hour, minute as u32, utc))
}

/// The end of `w` when `s` has it at `at` with no letter or digit after it, as a word that may
/// follow a number directly ("6pm", "17th").
fn tail(s: &str, at: usize, w: &str) -> Option<usize> {
    let end = at + w.len();
    let after = s.get(end..)?.chars().next();
    (s[at..].starts_with(w) && !after.is_some_and(|c| c.is_ascii_alphanumeric())).then_some(end)
}

/// The end of `w` when `s` has it at `at` as a whole word.
fn word(s: &str, at: usize, w: &str) -> Option<usize> {
    let before = s[..at].chars().next_back();
    let end = at + w.len();
    let after = s.get(end..)?.chars().next();
    (s[at..].starts_with(w)
        && !before.is_some_and(|c| c.is_ascii_alphanumeric())
        && !after.is_some_and(|c| c.is_ascii_alphanumeric()))
    .then_some(end)
}

/// A number of at most six digits at `at`, and where it ends.
fn number(s: &str, at: usize) -> Option<(i64, usize)> {
    let n = s[at..].bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 || n > 6 {
        return None;
    }
    Some((s[at..at + n].parse().ok()?, at + n))
}

fn spaces(s: &str, at: usize) -> usize {
    at + s[at..]
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count()
}

/// Days since 1970-01-01 of a date; `None` for a date that doesn't exist.
pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> Option<i64> {
    if !(1..=12).contains(&m) || d == 0 {
        return None;
    }
    let (m, d) = (i64::from(m), i64::from(d));
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (civil_from_days(days) == (y, m as u32, d as u32)).then_some(days)
}

/// The date of a day since 1970-01-01: (year, month, day).
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-16 17:00 UTC, a Wednesday.
    const NOW: Millis = Millis(1_797_440_400_000);
    const MADRID: i32 = 60;

    fn at(text: &str) -> Option<Millis> {
        reset_at(text, NOW, MADRID)
    }

    /// `days` from today at `h:m` local time (Madrid, UTC+1).
    fn local(days: i64, h: i64, m: i64) -> Millis {
        let local_now = NOW + Millis::minutes(i64::from(MADRID));
        let today = Millis(local_now.0.div_euclid(Millis::DAY.0) * Millis::DAY.0);
        today + Millis::days(days) + Millis::hours(h) + Millis::minutes(m)
            - Millis::minutes(i64::from(MADRID))
    }

    #[test]
    fn the_clock_of_now_is_what_the_tests_think() {
        assert_eq!(civil_from_days(NOW.0 / Millis::DAY.0), (2026, 12, 16));
        assert_eq!(NOW.0 % Millis::DAY.0, Millis::hours(17).0);
    }

    #[test]
    fn a_clock_time_is_the_next_such_time() {
        // 18:00 in Madrid now; 19:00 is later today, 6 pm tomorrow.
        assert_eq!(
            at("You've hit your limit · resets 7pm"),
            Some(local(0, 19, 0))
        );
        assert_eq!(at("resets 6pm"), Some(local(1, 18, 0)));
        assert_eq!(
            at("Claude usage limit reached. Your limit resets at 9pm (Europe/Madrid)."),
            Some(local(0, 21, 0))
        );
        assert_eq!(at("resets at 9:30 pm"), Some(local(0, 21, 30)));
        assert_eq!(at("RESETS AT 9:30PM"), Some(local(0, 21, 30)));
        assert_eq!(at("resets at 21:30"), Some(local(0, 21, 30)));
        assert_eq!(at("resets at 12pm"), Some(local(1, 12, 0)));
        assert_eq!(at("resets 12am"), Some(local(1, 0, 0)));
        // UTC said: 20:00 UTC is 21:00 in Madrid.
        assert_eq!(at("resets at 20:00 UTC"), Some(local(0, 21, 0)));
        assert_eq!(at("resets at 8pm (UTC)"), Some(local(0, 21, 0)));
    }

    #[test]
    fn a_date_and_a_time() {
        assert_eq!(
            at("You've hit your usage limit. Try again at Dec 17th, 2026 6:00 PM."),
            Some(local(1, 18, 0))
        );
        assert_eq!(
            at("try again at December 18 at 9:15 am"),
            Some(local(2, 9, 15))
        );
        assert_eq!(at("try again at 2026-12-17 08:00"), Some(local(1, 8, 0)));
        assert_eq!(
            at("try again at 2026-12-17T08:00:00Z"),
            Some(local(1, 9, 0))
        );
        // A date in the past, or too far ahead: none.
        assert_eq!(at("try again at Dec 15th, 2026 6:00 PM"), None);
        assert_eq!(at("try again at Dec 30th, 2026 6:00 PM"), None);
        assert_eq!(at("try again at Feb 30, 2027 6:00 PM"), None);
    }

    #[test]
    fn a_length_of_time_from_now() {
        let after = |l: Millis| Some(NOW + l);
        assert_eq!(
            at("Resets in 3h22m19s"),
            after(Millis::hours(3) + Millis::minutes(22) + Millis(19_000))
        );
        assert_eq!(
            at("RESOURCE_EXHAUSTED: Your quota will reset after 2h."),
            after(Millis::hours(2))
        );
        assert_eq!(
            at("usage_limit_reached: You've hit your usage limit. Try again in 3 hours."),
            after(Millis::hours(3))
        );
        assert_eq!(
            at("try again in an hour and 20 minutes"),
            after(Millis::minutes(80))
        );
        assert_eq!(at("retry after 45 min"), after(Millis::minutes(45)));
        assert_eq!(at("try again in 2 days"), after(Millis::days(2)));
        assert_eq!(at("try again in 9 days"), None, "more than 8 days ahead");
        assert_eq!(at("resets in 0s"), None);
    }

    #[test]
    fn no_time_is_no_time() {
        for text in [
            "You've hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/settings/usage to purchase more credits or try again later.",
            "rate_limit",
            "429 Too Many Requests",
            "",
            "resets soon",
            "resets 6",
            "resets at 25:00",
            "resets at 13pm",
            "resets at 6:75 pm",
            "try again in a few minutes",
            "presets at 6pm",
            "the reset button at 6pm",
            "retry 3 times",
            "resets at Dec 17",
        ] {
            assert_eq!(at(text), None, "{text:?}");
        }
    }

    #[test]
    fn just_before_midnight_12am_is_a_minute_away() {
        let now = local(0, 23, 59);
        assert_eq!(reset_at("resets 12am", now, MADRID), Some(local(1, 0, 0)));
        assert_eq!(
            reset_at("resets 11:59pm", now, MADRID),
            Some(local(1, 23, 59))
        );
        // At the very minute: the next day's.
        let midnight = local(1, 0, 0);
        assert_eq!(
            reset_at("resets 12am", midnight, MADRID),
            Some(local(2, 0, 0))
        );
        // A year's end, with no year: next year's date.
        let new_year = Millis::days(days_from_civil(2026, 12, 31).unwrap()) + Millis::hours(23);
        assert_eq!(
            reset_at("try again at Jan 1st 1:00 AM", new_year, 0),
            Some(new_year + Millis::hours(2))
        );
    }

    #[test]
    fn the_phrase_is_only_the_words_about_the_time() {
        assert_eq!(
            reset_phrase(
                "Claude usage limit reached. Your limit resets at 9pm (Europe/Madrid). Upgrade for more."
            ),
            Some("resets at 9pm (Europe/Madrid)")
        );
        assert_eq!(
            reset_phrase(
                "API error (status 429 Too Many Requests): usage_limit_reached: You've hit your usage limit. Try again in 3 hours."
            ),
            Some("Try again in 3 hours")
        );
        assert_eq!(reset_phrase("try again later"), None);
        // The phrase reads the same as the whole text.
        let text = "Usage limit. Try again at Dec 17th, 2026 6:00 PM. Thanks";
        let phrase = reset_phrase(text).unwrap();
        assert_eq!(phrase, "Try again at Dec 17th, 2026 6:00 PM");
        assert_eq!(at(phrase), at(text));
        // Text that isn't ASCII around it stays whole.
        assert_eq!(
            reset_phrase("Límite alcanzado — resets 7pm ✓"),
            Some("resets 7pm")
        );
    }
}
