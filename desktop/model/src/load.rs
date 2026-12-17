//! The one request state every screen uses (desktop/experience.md, 12.1; plan 02, 2.3).
//!
//! A screen's data is one [`Load`]: `Idle`, `Waiting` with the generation of its newest
//! request, `Shown`, or `Failed`. While a new request waits, the last answer stays on screen.
//! [`Load::answer`] drops an answer whose generation is older than the newest request: the only
//! place that guard lives. What the person sees about freshness is computed when read
//! ([`Load::look`]), from the time passed in.

use rules::Millis;

/// After this long without an answer, "Still loading".
pub const SLOW_AFTER: Millis = Millis(5_000);
/// After this long without a fresh answer, the data is dimmed with "Last updated …".
pub const STALE_AFTER: Millis = Millis(30_000);

/// An answer that was shown, with the generation of its request and when it arrived.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown<T> {
    pub data: T,
    pub generation: u64,
    /// The app's clock when the answer arrived.
    pub at: Millis,
}

/// Why a request failed, as the screen says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// What failed, in one sentence.
    pub message: String,
    /// The refusal code when the core sent one.
    pub code: Option<String>,
    pub status: u16,
}

impl Failure {
    pub fn lost() -> Failure {
        Failure {
            message: "The core stopped answering before this request was answered.".into(),
            code: None,
            status: 0,
        }
    }
}

/// A screen's request and data.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Load<T> {
    #[default]
    Idle,
    Waiting {
        generation: u64,
        since: Millis,
        last: Option<Shown<T>>,
        /// Why the request before this one failed, when it did. A request that is asked again
        /// after a failure is not a first load.
        retry_of: Option<Failure>,
    },
    Shown(Shown<T>),
    Failed {
        generation: u64,
        failure: Failure,
        last: Option<Shown<T>>,
    },
}

/// What a screen shows about its data, decided when read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Nothing yet: grey shapes; `slow` after 5 seconds adds "Still loading".
    Loading { slow: bool },
    /// A fresh answer.
    Fresh,
    /// No fresh answer for 30 seconds: the same data, dimmed, "Last updated …".
    Stale { since: Millis },
    /// The last request failed and nothing was shown before.
    Failed,
}

impl<T> Load<T> {
    /// A new request with `generation` (larger than every earlier one) was sent at `now`.
    pub fn request(self, generation: u64, now: Millis) -> Load<T> {
        let (last, retry_of) = match self {
            Load::Idle => (None, None),
            Load::Waiting { last, retry_of, .. } => (last, retry_of),
            Load::Failed { last, failure, .. } => (last, Some(failure)),
            Load::Shown(s) => (Some(s), None),
        };
        Load::Waiting {
            generation,
            since: now,
            last,
            retry_of,
        }
    }

    /// An answer to the request `generation`. Dropped (the state is returned unchanged) when a
    /// newer request was sent or a newer answer is shown.
    pub fn answer(self, generation: u64, result: Result<T, Failure>, now: Millis) -> Load<T> {
        if generation < self.generation() {
            return self;
        }
        match result {
            Ok(data) => Load::Shown(Shown {
                data,
                generation,
                at: now,
            }),
            Err(failure) => Load::Failed {
                generation,
                failure,
                last: self.into_last(),
            },
        }
    }

    /// The newest generation this load has seen: requested, shown or failed.
    pub fn generation(&self) -> u64 {
        match self {
            Load::Idle => 0,
            Load::Waiting { generation, .. } | Load::Failed { generation, .. } => *generation,
            Load::Shown(s) => s.generation,
        }
    }

    /// The data on screen: the newest answer shown, even while a newer request waits.
    pub fn data(&self) -> Option<&T> {
        self.last().map(|s| &s.data)
    }

    /// Mutable reference to the data on screen, if any has been shown.
    pub fn data_mut(&mut self) -> Option<&mut T> {
        match self {
            Load::Idle => None,
            Load::Waiting { last, .. } | Load::Failed { last, .. } => {
                last.as_mut().map(|s| &mut s.data)
            }
            Load::Shown(s) => Some(&mut s.data),
        }
    }

    /// The answer on screen, to change in place (a row a refusal carried).
    pub fn last_mut(&mut self) -> Option<&mut Shown<T>> {
        match self {
            Load::Idle => None,
            Load::Waiting { last, .. } | Load::Failed { last, .. } => last.as_mut(),
            Load::Shown(s) => Some(s),
        }
    }

    pub fn last(&self) -> Option<&Shown<T>> {
        match self {
            Load::Idle => None,
            Load::Waiting { last, .. } | Load::Failed { last, .. } => last.as_ref(),
            Load::Shown(s) => Some(s),
        }
    }

    fn into_last(self) -> Option<Shown<T>> {
        match self {
            Load::Idle => None,
            Load::Waiting { last, .. } | Load::Failed { last, .. } => last,
            Load::Shown(s) => Some(s),
        }
    }

    pub fn is_waiting(&self) -> bool {
        matches!(self, Load::Waiting { .. })
    }

    pub fn failure(&self) -> Option<&Failure> {
        match self {
            Load::Failed { failure, .. } => Some(failure),
            _ => None,
        }
    }

    /// While a request waits: why the one before it failed, if it did.
    pub fn retry_of(&self) -> Option<&Failure> {
        match self {
            Load::Waiting { retry_of, .. } => retry_of.as_ref(),
            _ => None,
        }
    }

    /// What the screen shows about this data at `now`.
    pub fn look(&self, now: Millis) -> Look {
        match (self, self.last()) {
            // Asked again after a failure, with nothing to show: still failed until it
            // answers, so a list that is polled doesn't go back to grey shapes each time.
            (
                Load::Waiting {
                    retry_of: Some(_), ..
                },
                None,
            ) => Look::Failed,
            (Load::Waiting { since, .. }, None) => Look::Loading {
                slow: !(*since + SLOW_AFTER).is_after(now),
            },
            (Load::Idle, _) => Look::Loading { slow: false },
            (Load::Failed { .. }, None) => Look::Failed,
            (_, Some(shown)) if !(shown.at + STALE_AFTER).is_after(now) => {
                Look::Stale { since: shown.at }
            }
            (_, Some(_)) => Look::Fresh,
            (Load::Shown(_), None) => unreachable!("a shown load has data"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: Millis = Millis(1_000_000);

    #[test]
    fn an_older_answer_never_replaces_a_newer_one() {
        let l: Load<&str> = Load::Idle.request(1, T0).request(2, T0);
        let l = l.answer(2, Ok("new"), T0);
        let l = l.answer(1, Ok("old"), T0);
        assert_eq!(l.data(), Some(&"new"));
        // An old failure doesn't replace it either.
        let l = l.answer(1, Err(Failure::lost()), T0);
        assert_eq!(
            l,
            Load::Shown(Shown {
                data: "new",
                generation: 2,
                at: T0
            })
        );
    }

    #[test]
    fn an_older_answer_to_a_waiting_load_is_dropped() {
        let l: Load<&str> = Load::Idle.request(1, T0).request(2, T0);
        let l = l.answer(1, Ok("old"), T0);
        assert!(l.is_waiting());
        assert_eq!(l.data(), None);
    }

    #[test]
    fn the_last_answer_stays_while_a_new_request_waits_or_fails() {
        let l: Load<&str> = Load::Idle.request(1, T0).answer(1, Ok("a"), T0);
        let l = l.request(2, T0);
        assert_eq!(l.data(), Some(&"a"));
        let l = l.answer(2, Err(Failure::lost()), T0);
        assert_eq!(l.data(), Some(&"a"));
        assert!(l.failure().is_some());
    }

    #[test]
    fn a_retry_of_a_failure_never_shown_stays_failed_until_it_answers() {
        let f: Load<&str> = Load::Idle
            .request(1, T0)
            .answer(1, Err(Failure::lost()), T0);
        let again = f.request(2, T0);
        assert!(again.is_waiting());
        assert_eq!(again.look(T0), Look::Failed);
        assert_eq!(again.retry_of(), Some(&Failure::lost()));
        // Asked once more while it waits: the same.
        let again = again.request(3, T0);
        assert_eq!(again.look(T0), Look::Failed);
        let shown = again.answer(3, Ok("a"), T0);
        assert_eq!(shown.look(T0), Look::Fresh);
        assert_eq!(shown.request(4, T0).retry_of(), None);
    }

    #[test]
    fn freshness_is_decided_when_read() {
        let l: Load<&str> = Load::Idle.request(1, T0);
        assert_eq!(l.look(T0), Look::Loading { slow: false });
        assert_eq!(l.look(T0 + SLOW_AFTER), Look::Loading { slow: true });
        let l = l.answer(1, Ok("a"), T0);
        assert_eq!(l.look(T0 + Millis(29_999)), Look::Fresh);
        assert_eq!(l.look(T0 + STALE_AFTER), Look::Stale { since: T0 });
        let f: Load<&str> = Load::Idle
            .request(1, T0)
            .answer(1, Err(Failure::lost()), T0);
        assert_eq!(f.look(T0), Look::Failed);
    }
}
