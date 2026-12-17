//! Rate limits, counted in the server's database.
//!
//! A limit is a [`RateKind`] (what is counted, and by what subject), a most-allowed count and a
//! window. Windows are fixed, aligned on 1970-01-01T00:00:00Z: a day window is a UTC day. The
//! server keeps one row per kind, hashed subject and window start in `rondun.rate_counters`,
//! and counts with one guarded statement, so two requests at once can't both pass the last
//! place:
//!
//! ```sql
//! INSERT INTO rondun.rate_counters (kind, subject_sha256, window_start, count)
//! VALUES ($kind, $subject, $window_start, 1)
//! ON CONFLICT (kind, subject_sha256, window_start)
//!   DO UPDATE SET count = rate_counters.count + 1 WHERE rate_counters.count < $max
//! RETURNING count
//! ```
//!
//! No row back means the limit is reached: the answer is 429 `rate_limited` with
//! [`refusal`]'s sentence, `retry_after_ms` from [`retry_after`] and the header `Retry-After`
//! from [`retry_after_seconds`]. The subject is hashed (an address, an IP, a browser start), so
//! the table holds nothing readable. Rows whose window ended more than [`LONGEST_WINDOW`] ago can
//! be deleted by any sweep.
//!
//! The limits of one request are counted in the order of the list the module that owns them
//! gives (`email::CODE_START_LIMITS`), and all in the request's transaction: a request refused
//! by a later limit counts in none.

use crate::refusal::{Code, Refusal};
use crate::{Millis, closed_list};

closed_list! {
    /// What a rate counter counts: the column `rate_counters.kind`.
    pub enum RateKind("rate_kind") {
        /// Email codes sent to one address (folded), per minute: one every 60 seconds.
        CodesPerAddressMinute = "codes_per_address_minute", "Codes for one address in a minute",
        /// Email codes sent to one address, per hour.
        CodesPerAddressHour = "codes_per_address_hour", "Codes for one address in an hour",
        /// Email codes sent to one address, per UTC day.
        CodesPerAddressDay = "codes_per_address_day", "Codes for one address in a day",
        /// Email codes asked for from one IP address, per hour.
        CodesPerIpHour = "codes_per_ip_hour", "Codes asked for from one network in an hour",
        /// Email codes for one browser start (the binding cookie), for the cookie's life.
        CodesPerStart = "codes_per_start", "Codes for one sign-in in a browser",
        /// Invitations a team makes per UTC day, link and email alike.
        InvitationsPerTeamDay = "invitations_per_team_day", "Invitations of one team in a day",
        /// Machine sign-ins started from one IP address, per hour.
        SignInStartsPerIpHour = "sign_in_starts_per_ip_hour", "Machine sign-ins started from one network in an hour",
        /// Reads and decisions of the machine-approval page from one IP address, per hour.
        SignInPagePerIpHour = "sign_in_page_per_ip_hour", "Machine approvals asked from one network in an hour",
        /// Every email the server sends, per UTC day: the daily ceiling (`RONDUN_EMAIL_DAILY_MAX`).
        MailPerDay = "mail_per_day", "Emails sent in a day",
    }
}

/// What a counter's subject is. Hashed (SHA-256) before it is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    /// The folded email address (`email::fold`).
    Address,
    /// The request's IP address, as the server's proxy reports it.
    Ip,
    /// The binding cookie's value (`email::BINDING_COOKIE`).
    Start,
    /// The team's id.
    Team,
    /// One counter for the whole server; the subject is the kind's word.
    Server,
}

/// A limit: at most `max` in each `window`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimit {
    pub kind: RateKind,
    pub max: i64,
    pub window: Millis,
}

/// The daily ceiling of all mail when `RONDUN_EMAIL_DAILY_MAX` is not set.
pub const MAIL_PER_DAY_DEFAULT: i64 = 2_000;

/// The longest window of any kind: a counter older than this is never read again.
pub const LONGEST_WINDOW: Millis = Millis::DAY;

impl RateKind {
    /// The kind's limit. `MailPerDay` carries [`MAIL_PER_DAY_DEFAULT`]; the server replaces `max`
    /// with its setting.
    pub const fn limit(self) -> RateLimit {
        let (max, window) = match self {
            RateKind::CodesPerAddressMinute => (1, Millis::MINUTE),
            RateKind::CodesPerAddressHour => (5, Millis::HOUR),
            RateKind::CodesPerAddressDay => (20, Millis::DAY),
            RateKind::CodesPerIpHour => (20, Millis::HOUR),
            RateKind::CodesPerStart => (5, crate::email::BINDING_LIFETIME),
            RateKind::InvitationsPerTeamDay => (50, Millis::DAY),
            RateKind::SignInStartsPerIpHour => (20, Millis::HOUR),
            RateKind::SignInPagePerIpHour => (60, Millis::HOUR),
            RateKind::MailPerDay => (MAIL_PER_DAY_DEFAULT, Millis::DAY),
        };
        RateLimit {
            kind: self,
            max,
            window,
        }
    }

    /// What the counter is keyed by.
    pub const fn subject(self) -> Subject {
        match self {
            RateKind::CodesPerAddressMinute
            | RateKind::CodesPerAddressHour
            | RateKind::CodesPerAddressDay => Subject::Address,
            RateKind::CodesPerIpHour
            | RateKind::SignInStartsPerIpHour
            | RateKind::SignInPagePerIpHour => Subject::Ip,
            RateKind::CodesPerStart => Subject::Start,
            RateKind::InvitationsPerTeamDay => Subject::Team,
            RateKind::MailPerDay => Subject::Server,
        }
    }
}

/// The start of the window `now` is in: windows are aligned on 1970-01-01T00:00:00Z.
pub fn window_start(window: Millis, now: Millis) -> Millis {
    Millis(now.0 - now.0.rem_euclid(window.0))
}

/// How long until the window `now` is in ends, when a refused request may be sent again. Always
/// more than zero.
pub fn retry_after(window: Millis, now: Millis) -> Millis {
    window_start(window, now) + window - now
}

/// Whether one more fits, with `count` already counted in the window.
pub fn admits(limit: RateLimit, count: i64) -> bool {
    count < limit.max
}

/// The HTTP header `Retry-After`: whole seconds, rounded up, at least 1.
pub fn retry_after_seconds(wait: Millis) -> i64 {
    ((wait.0 + 999) / 1000).max(1)
}

/// A wait in words, rounded up: "a minute", "8 minutes", "3 hours".
pub fn wait_words(wait: Millis) -> String {
    let minutes = (wait.0.max(1) + Millis::MINUTE.0 - 1) / Millis::MINUTE.0;
    if minutes <= 1 {
        WAIT_A_MINUTE.to_owned()
    } else if minutes < 120 {
        crate::words::fill(WAIT_MINUTES, &[("n", &minutes.to_string())])
    } else {
        let hours = (minutes + 59) / 60;
        crate::words::fill(WAIT_HOURS, &[("n", &hours.to_string())])
    }
}

/// [`wait_words`] up to a minute.
pub const WAIT_A_MINUTE: &str = "a minute";
/// [`wait_words`] from 2 to 119 minutes.
pub const WAIT_MINUTES: &str = "{n} minutes";
/// [`wait_words`] from 2 hours.
pub const WAIT_HOURS: &str = "{n} hours";

/// The sentence of a limit, with `{wait}` from [`wait_words`].
pub fn sentence(kind: RateKind) -> &'static str {
    match kind {
        RateKind::CodesPerAddressMinute
        | RateKind::CodesPerAddressHour
        | RateKind::CodesPerAddressDay => TOO_MANY_CODES_ADDRESS,
        RateKind::CodesPerIpHour => TOO_MANY_CODES_NETWORK,
        RateKind::CodesPerStart => TOO_MANY_CODES_START,
        RateKind::InvitationsPerTeamDay => TOO_MANY_INVITATIONS,
        RateKind::SignInStartsPerIpHour | RateKind::SignInPagePerIpHour => TOO_MANY_SIGN_INS,
        RateKind::MailPerDay => crate::email::EMAIL_PAUSED,
    }
}

/// Too many codes for one address.
pub const TOO_MANY_CODES_ADDRESS: &str =
    "Too many codes were sent to this address. Try again in {wait}.";
/// Too many codes from one network.
pub const TOO_MANY_CODES_NETWORK: &str =
    "Too many codes were asked for from your network. Try again in {wait}.";
/// Too many codes for one start in this browser.
pub const TOO_MANY_CODES_START: &str = "You asked for too many codes. Start again in {wait}.";
/// A team's invitations of the day.
pub const TOO_MANY_INVITATIONS: &str = "This team made 50 invitations today. Try again in {wait}.";
/// Too many machine sign-ins or approvals from one network.
pub const TOO_MANY_SIGN_INS: &str = "Too many sign-ins from your network. Try again in {wait}.";

/// The refusal of a request past `kind`'s limit at `now`: `rate_limited` (for `MailPerDay`,
/// `email_off`, because waiting a little doesn't help), and the wait, which the answer carries
/// as `retry_after_ms`.
pub fn refusal(kind: RateKind, window: Millis, now: Millis) -> (Refusal, Millis) {
    let wait = retry_after(window, now);
    let code = if kind == RateKind::MailPerDay {
        Code::EmailOff
    } else {
        Code::RateLimited
    };
    let message = crate::words::fill(sentence(kind), &[("wait", &wait_words(wait))]);
    (Refusal::with_message(code, message), wait)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    #[test]
    fn the_limits_are_the_plans() {
        let l = |k: RateKind| {
            let l = k.limit();
            (l.max, l.window)
        };
        assert_eq!(l(RateKind::CodesPerAddressMinute), (1, Millis::MINUTE));
        assert_eq!(l(RateKind::CodesPerAddressHour), (5, Millis::HOUR));
        assert_eq!(l(RateKind::CodesPerAddressDay), (20, Millis::DAY));
        assert_eq!(l(RateKind::CodesPerIpHour), (20, Millis::HOUR));
        assert_eq!(l(RateKind::CodesPerStart), (5, Millis::minutes(15)));
        assert_eq!(l(RateKind::InvitationsPerTeamDay), (50, Millis::DAY));
        assert_eq!(l(RateKind::MailPerDay), (2_000, Millis::DAY));
        for k in RateKind::ALL {
            assert!(k.limit().window.0 <= LONGEST_WINDOW.0, "{k}");
            assert_eq!(k.limit().kind, *k);
            assert!(sentence(*k).contains("{wait}") || *k == RateKind::MailPerDay);
        }
    }

    #[test]
    fn windows_are_aligned_and_the_wait_is_until_the_window_ends() {
        let day = Millis::DAY;
        let noon = Millis::days(100) + Millis::hours(12);
        assert_eq!(window_start(day, noon), Millis::days(100));
        assert_eq!(retry_after(day, noon), Millis::hours(12));
        assert_eq!(window_start(day, Millis::days(100)), Millis::days(100));
        assert_eq!(retry_after(day, Millis::days(100)), day);
        let m = Millis::MINUTE;
        assert_eq!(window_start(m, Millis(61_500)), Millis(60_000));
        assert_eq!(retry_after(m, Millis(61_500)), Millis(58_500));
        // Before 1970 still aligns down.
        assert_eq!(window_start(m, Millis(-1)), Millis(-60_000));
        // A request 60 s after the last one is always in a later minute window.
        for t in [0, 1, 59_999, 30_000] {
            assert_ne!(
                window_start(m, Millis(t)),
                window_start(m, Millis(t + 60_000))
            );
        }
    }

    #[test]
    fn admits_counts_up_to_the_most() {
        let l = RateKind::CodesPerAddressHour.limit();
        assert!(admits(l, 0));
        assert!(admits(l, 4));
        assert!(!admits(l, 5));
        assert!(!admits(l, 6));
    }

    #[test]
    fn waits_are_rounded_up_in_words_and_seconds() {
        assert_eq!(wait_words(Millis(1)), "a minute");
        assert_eq!(wait_words(Millis::MINUTE), "a minute");
        assert_eq!(wait_words(Millis(60_001)), "2 minutes");
        assert_eq!(wait_words(Millis::minutes(8)), "8 minutes");
        assert_eq!(wait_words(Millis::minutes(119)), "119 minutes");
        assert_eq!(wait_words(Millis::minutes(120)), "2 hours");
        assert_eq!(wait_words(Millis::minutes(121)), "3 hours");
        assert_eq!(retry_after_seconds(Millis(1)), 1);
        assert_eq!(retry_after_seconds(Millis(0)), 1);
        assert_eq!(retry_after_seconds(Millis(1_000)), 1);
        assert_eq!(retry_after_seconds(Millis(1_001)), 2);
    }

    #[test]
    fn a_refusal_says_how_long_to_wait() {
        let now = Millis::hours(10) + Millis::minutes(52);
        let (r, wait) = refusal(RateKind::CodesPerAddressHour, Millis::HOUR, now);
        assert_eq!(r.code, Code::RateLimited);
        assert_eq!(wait, Millis::minutes(8));
        assert_eq!(
            r.message,
            "Too many codes were sent to this address. Try again in 8 minutes."
        );
        let (r, _) = refusal(RateKind::MailPerDay, Millis::DAY, now);
        assert_eq!(r.code, Code::EmailOff);
        assert_eq!(r.message, crate::email::EMAIL_PAUSED);
    }
}
