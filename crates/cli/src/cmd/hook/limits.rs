//! How long a hook may take. Every limit counted from a hook's start is set here ([`Limits::of`])
//! and kept by one clock ([`Deadline`]), which the watchdog waits for.

use rules::session::HookEvent;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long the hook waits for its input.
pub(crate) const READ_WAIT: Duration = Duration::from_millis(500);

/// How long the hook has at least, once it printed an answer with messages, to note in the store
/// that they were given. Enough for a second try after one that waited the store's whole
/// [`store::LOCK_WAIT`].
pub(crate) const NOTE_WAIT: Duration = Duration::from_millis(1200);

/// Between two tries of a step that is repeated.
const RETRY_PAUSE: Duration = Duration::from_millis(25);

/// One event's limits, from the hook's start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    /// The tool has its answer by then: "nothing to say" when the hook has none yet. A step with
    /// a time of its own, such as a sandbox's request, moves this later ([`Deadline::extend_to`]).
    pub(crate) answer: Duration,
    /// No step moves the end past this. `None`: each step's own time is the limit.
    pub(crate) latest: Option<Duration>,
}

impl Limits {
    pub(crate) const fn of(event: HookEvent) -> Limits {
        match event {
            // Claude Code gives all session end hooks 1.5 seconds together, Codex 1 second.
            HookEvent::End => Limits {
                answer: Duration::from_millis(700),
                latest: None,
            },
            // The tools stop this one after 5 seconds (`settings_writer`) and discard what it
            // printed: a message in it would be lost, and counted as given.
            HookEvent::AfterTools => Limits {
                answer: Duration::from_millis(2000),
                latest: Some(Duration::from_millis(4500)),
            },
            _ => Limits {
                answer: Duration::from_millis(2000),
                latest: None,
            },
        }
    }

    /// The limits before the input is read, from the tool's own name of the event: only a
    /// session's end has to be known this early.
    pub(crate) fn named(event: &str) -> Limits {
        Limits::of(match event {
            "SessionEnd" | "sessionEnd" | "end" => HookEvent::End,
            _ => HookEvent::Start,
        })
    }
}

/// When the watchdog answers for the hook and ends it: at first the event's `answer` limit, then
/// later for a step with a time of its own.
#[derive(Clone)]
pub(crate) struct Deadline(Arc<Mutex<State>>);

#[derive(Clone, Copy)]
struct State {
    started: Instant,
    at: Instant,
    latest: Option<Duration>,
}

impl Deadline {
    pub(crate) fn new(started: Instant, limits: Limits) -> Deadline {
        Deadline(Arc::new(Mutex::new(State {
            started,
            at: started + limits.answer,
            latest: limits.latest,
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn get(&self) -> Instant {
        self.state().at
    }

    /// The input is read and says which event this is: its `latest` holds from now on.
    pub(crate) fn is_for(&self, event: HookEvent) {
        self.state().latest = Limits::of(event).latest;
    }

    /// Moves the deadline to `at`, never earlier than it is and never past the event's `latest`.
    pub(crate) fn extend_to(&self, at: Instant) {
        let mut s = self.state();
        let at = s.latest.map_or(at, |latest| at.min(s.started + latest));
        s.at = s.at.max(at);
    }

    /// Whether the deadline, as it is now, has passed.
    pub(crate) fn is_over(&self) -> bool {
        Instant::now() >= self.get()
    }

    /// Repeats `step` until it is done, or the deadline has come.
    pub(crate) fn retry(&self, mut step: impl FnMut() -> bool) {
        while !step() {
            let left = self.get().saturating_duration_since(Instant::now());
            if left <= RETRY_PAUSE {
                return;
            }
            std::thread::sleep(RETRY_PAUSE);
        }
    }

    /// Returns once the deadline, as it is then, has passed.
    pub(crate) fn wait(&self) {
        loop {
            let now = Instant::now();
            let at = self.get();
            if now >= at {
                return;
            }
            std::thread::sleep(at - now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::ClosedList;
    use rules::session::Thread;
    use std::path::PathBuf;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_deadline_only_moves_later() {
        let started = Instant::now();
        let limits = Limits {
            answer: ms(20),
            latest: None,
        };
        let d = Deadline::new(started, limits);
        d.extend_to(started);
        assert_eq!(d.get(), started + ms(20));
        d.extend_to(started + ms(40));
        d.wait();
        assert!(Instant::now() >= started + ms(40));
    }

    #[test]
    fn a_hook_after_a_tool_ends_before_the_tool_stops_it() {
        let started = Instant::now();
        let d = Deadline::new(started, Limits::named("PostToolBatch"));
        d.is_for(HookEvent::AfterTools);
        d.extend_to(started + ms(3500));
        assert_eq!(d.get(), started + ms(3500));
        d.extend_to(started + ms(9000));
        assert_eq!(d.get(), started + ms(4500));
        // A prompt's request has its own time, whenever it starts.
        let d = Deadline::new(started, Limits::named("UserPromptSubmit"));
        d.is_for(HookEvent::Prompt);
        d.extend_to(started + ms(9000));
        assert_eq!(d.get(), started + ms(9000));
    }

    #[test]
    fn a_step_is_repeated_until_it_is_done_or_the_deadline_comes() {
        let limits = Limits {
            answer: ms(200),
            latest: None,
        };
        let d = Deadline::new(Instant::now(), limits);
        let mut tries = 0;
        d.retry(|| {
            tries += 1;
            tries == 3
        });
        assert!(tries == 3 && !d.is_over());
        d.retry(|| false);
        assert!(d.get().saturating_duration_since(Instant::now()) <= RETRY_PAUSE);
    }

    #[test]
    fn an_end_event_is_known_by_its_name() {
        for name in ["SessionEnd", "sessionEnd", "end"] {
            assert_eq!(Limits::named(name), Limits::of(HookEvent::End));
        }
        assert_eq!(Limits::named("Stop").answer, ms(2000));
        assert_eq!(HookEvent::End.as_str(), "end");
    }

    /// The time each tool gives a hook, as `connect` writes it, is longer than the hook takes.
    #[test]
    fn every_tool_waits_longer_than_the_limits() {
        let machine = settings_writer::Machine {
            home: PathBuf::from("/home/someone"),
            windows: false,
            command: "/usr/bin/rondun".into(),
            codex_home: None,
            claude_config_dir: None,
            opencode_dir: None,
        };
        let mut seen = 0;
        for agent in settings_writer::AGENTS {
            for target in settings_writer::targets(agent, &machine) {
                for hook in target.hooks {
                    let gives = Duration::from_secs(hook.timeout.unsigned_abs());
                    let limits = Limits::of(hook.does);
                    // An answer with messages can come at the last moment.
                    let gives_messages = rules::message::given_at(hook.does, Thread::Main);
                    let note = if gives_messages { NOTE_WAIT } else { ms(0) };
                    let most = limits.latest.unwrap_or(limits.answer + note);
                    assert!(most < gives, "{} {}", target.label, hook.event);
                    seen += 1;
                }
            }
        }
        assert!(seen > 20, "{seen}");
    }
}
