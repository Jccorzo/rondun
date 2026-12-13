//! Time, as whole milliseconds since the Unix epoch.
//!
//! The rules never read a clock. Each caller passes `now` from its home's one clock: the
//! machine's for a local repository, Postgres `now()` for a team repository (plan 01, 3).

use core::ops::{Add, Sub};

/// Milliseconds since 1970-01-01T00:00:00Z, or a length of time in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Millis(pub i64);

impl Millis {
    pub const ZERO: Millis = Millis(0);
    pub const SECOND: Millis = Millis(1_000);
    pub const MINUTE: Millis = Millis(60_000);
    pub const HOUR: Millis = Millis(3_600_000);
    pub const DAY: Millis = Millis(86_400_000);

    pub const fn minutes(n: i64) -> Millis {
        Millis(n * 60_000)
    }

    pub const fn hours(n: i64) -> Millis {
        Millis(n * 3_600_000)
    }

    pub const fn days(n: i64) -> Millis {
        Millis(n * 86_400_000)
    }

    /// `true` when `self`, a deadline, is still ahead of `now`. A deadline equal to `now` has
    /// passed, as in the SQL `lease_until > now()`.
    pub fn is_after(self, now: Millis) -> bool {
        self.0 > now.0
    }
}

impl Add for Millis {
    type Output = Millis;
    fn add(self, rhs: Millis) -> Millis {
        Millis(self.0.saturating_add(rhs.0))
    }
}

impl Sub for Millis {
    type Output = Millis;
    fn sub(self, rhs: Millis) -> Millis {
        Millis(self.0.saturating_sub(rhs.0))
    }
}
