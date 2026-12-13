//! When the core asks the server again (plan 01, 4.4): after 1 second, then twice as long each
//! time, up to 5 minutes, and at once when the network returns.
//!
//! The waiting state is one value, `failures`. A request that reached the server (any answer
//! but "no answer") sets it back to zero, so the next try is immediate.

use rules::Millis;

/// The first wait after a failure.
pub const FIRST_RETRY: Millis = Millis::SECOND;

/// How many tries in a row failed, and when the last one ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Backoff {
    failures: u32,
    last_failure_at: Option<Millis>,
}

impl Backoff {
    /// A try reached the server: the next one may go at once.
    pub fn reached(&mut self) {
        *self = Backoff::default();
    }

    /// A try got no answer at `now`.
    pub fn failed(&mut self, now: Millis) {
        self.failures = self.failures.saturating_add(1);
        self.last_failure_at = Some(now);
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// How long to wait after the last failure: 1 s, 2 s, 4 s, … at most [`crate::MAX_RETRY`].
    pub fn wait(&self) -> Millis {
        if self.failures == 0 {
            return Millis::ZERO;
        }
        let shift = (self.failures - 1).min(20);
        Millis((FIRST_RETRY.0 << shift).min(crate::MAX_RETRY.0))
    }

    /// When the next try may go. `None`: now.
    pub fn next_at(&self) -> Option<Millis> {
        self.last_failure_at.map(|at| at + self.wait())
    }

    /// Whether a try may go at `now`.
    pub fn due(&self, now: Millis) -> bool {
        self.next_at().is_none_or(|at| !at.is_after(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_double_up_to_five_minutes_and_reset_when_the_server_answers() {
        let mut b = Backoff::default();
        let t = Millis(1_000_000);
        assert!(b.due(t));
        let mut waits = Vec::new();
        for _ in 0..12 {
            b.failed(t);
            waits.push(b.wait().0 / 1000);
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 64, 128, 256, 300, 300, 300]);
        assert!(!b.due(t + Millis::minutes(4)));
        assert!(b.due(t + Millis::minutes(5)));
        b.reached();
        assert_eq!(b.wait(), Millis::ZERO);
        assert!(b.due(t));
    }
}
