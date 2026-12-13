//! Files (07-project-files.md, section 10.2): where this machine's project files are, whether
//! they are safe, and what needs the person.
//!
//! Every word comes from the core's answers and `rules`' labels. The state of each button a
//! person presses (a folder decision, the follow switch, sharing, restoring a version) is one
//! [`Act`], moved only by [`Act::step`]:
//!
//! - it stays busy until the core answered **and** a fresh read made after that answer is on
//!   screen, so the screen never shows what the core didn't say;
//! - a refusal or a 409 is said beside that one button; the data shown stays the core's, so
//!   nothing else is rolled back;
//! - an answer to a request that isn't the newest one for that button is dropped.

use crate::load::Failure;

/// How a pressed button ended, once the core's fresh state is on screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The core did it. Nothing more is said: the screen shows the core's new state.
    Done,
    /// The core refused it; nothing changed.
    Refused(Failure),
    /// 409: what the person saw had moved on. The screen shows it as it is now.
    Moved(Failure),
}

impl Outcome {
    fn of(result: Result<(), Failure>) -> Outcome {
        match result {
            Ok(()) => Outcome::Done,
            Err(f) if f.status == 409 => Outcome::Moved(f),
            Err(f) => Outcome::Refused(f),
        }
    }

    /// The sentence beside the button, if any.
    pub fn sentence(&self) -> Option<String> {
        match self {
            Outcome::Done => None,
            Outcome::Refused(f) => Some(format!("{} Nothing was changed.", f.message)),
            Outcome::Moved(_) => Some(
                "This changed on this computer while you looked. It is shown as it is now; nothing was done."
                    .into(),
            ),
        }
    }
}

/// One button's state. `A` is what was asked (a folder decision, a follow switch, a version).
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Act<A> {
    #[default]
    Idle,
    /// Sent to the core; busy.
    Sent { ask: A, generation: u64 },
    /// The core answered; still busy until the read made after it (`read`) is on screen.
    Showing { ask: A, read: u64, outcome: Outcome },
    /// Ended with something to say; the data on screen is the core's.
    Said { ask: A, outcome: Outcome },
}

/// A move of an [`Act`].
#[derive(Clone, Debug, PartialEq)]
pub enum ActMove<A> {
    /// The person pressed the button; the request has this generation.
    Send { ask: A, generation: u64 },
    /// The core answered request `generation`; the screen's data was asked for again as `read`.
    Answered {
        generation: u64,
        result: Result<(), Failure>,
        read: u64,
    },
    /// The screen's data is settled up to the read `generation` (shown, or failed).
    Read { generation: u64 },
}

impl<A: Clone> Act<A> {
    /// The one place an [`Act`] moves.
    pub fn step(self, mv: ActMove<A>) -> Act<A> {
        match (self, mv) {
            // A busy button takes no second press.
            (busy @ (Act::Sent { .. } | Act::Showing { .. }), ActMove::Send { .. }) => busy,
            (Act::Idle | Act::Said { .. }, ActMove::Send { ask, generation }) => {
                Act::Sent { ask, generation }
            }
            (
                Act::Sent { ask, generation },
                ActMove::Answered {
                    generation: g,
                    result,
                    read,
                },
            ) if g == generation => Act::Showing {
                ask,
                read,
                outcome: Outcome::of(result),
            },
            (Act::Showing { ask, read, outcome }, ActMove::Read { generation })
                if generation >= read =>
            {
                match outcome {
                    Outcome::Done => Act::Idle,
                    outcome => Act::Said { ask, outcome },
                }
            }
            // Anything else is an answer or a read this button doesn't wait for.
            (act, _) => act,
        }
    }

    /// Whether the button is busy.
    pub fn busy(&self) -> bool {
        matches!(self, Act::Sent { .. } | Act::Showing { .. })
    }

    /// What is asked while busy.
    pub fn asked(&self) -> Option<&A> {
        match self {
            Act::Sent { ask, .. } | Act::Showing { ask, .. } => Some(ask),
            _ => None,
        }
    }

    /// The sentence beside the button.
    pub fn sentence(&self) -> Option<String> {
        match self {
            Act::Said { outcome, .. } => outcome.sentence(),
            _ => None,
        }
    }

    /// The request this act waits for, if any.
    pub fn generation(&self) -> Option<u64> {
        match self {
            Act::Sent { generation, .. } => Some(*generation),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(status: u16) -> Failure {
        Failure {
            message: "The folder is still missing.".into(),
            code: Some("bad_input".into()),
            status,
        }
    }

    #[test]
    fn a_button_stays_busy_until_the_read_after_the_answer_is_shown() {
        let a: Act<&str> = Act::Idle.step(ActMove::Send {
            ask: "put_back",
            generation: 4,
        });
        assert!(a.busy());
        // An older read settling changes nothing: it was asked before the answer.
        let a = a.step(ActMove::Read { generation: 3 });
        assert!(a.busy());
        let a = a.step(ActMove::Answered {
            generation: 4,
            result: Ok(()),
            read: 5,
        });
        assert!(a.busy(), "the core answered, but its new state isn't shown yet");
        let a = a.step(ActMove::Read { generation: 4 });
        assert!(a.busy());
        let a = a.step(ActMove::Read { generation: 5 });
        assert_eq!(a, Act::Idle, "done, and nothing is said beyond the core's state");
    }

    #[test]
    fn an_answer_to_an_older_press_is_dropped() {
        let a: Act<&str> = Act::Idle
            .step(ActMove::Send {
                ask: "on",
                generation: 2,
            })
            .step(ActMove::Answered {
                generation: 1,
                result: Ok(()),
                read: 3,
            });
        assert_eq!(
            a,
            Act::Sent {
                ask: "on",
                generation: 2
            }
        );
    }

    #[test]
    fn a_busy_button_takes_no_second_press() {
        let a: Act<&str> = Act::Idle
            .step(ActMove::Send {
                ask: "on",
                generation: 2,
            })
            .step(ActMove::Send {
                ask: "off",
                generation: 3,
            });
        assert_eq!(a.asked(), Some(&"on"));
        assert_eq!(a.generation(), Some(2));
    }

    #[test]
    fn a_refusal_and_a_409_are_said_once_the_fresh_state_is_shown() {
        for (status, moved) in [(400, false), (409, true)] {
            let a: Act<&str> = Act::Idle
                .step(ActMove::Send {
                    ask: "deleted",
                    generation: 1,
                })
                .step(ActMove::Answered {
                    generation: 1,
                    result: Err(refused(status)),
                    read: 2,
                });
            assert!(a.busy());
            let a = a.step(ActMove::Read { generation: 2 });
            assert!(!a.busy());
            let s = a.sentence().expect("something is said");
            assert_eq!(s.contains("while you looked"), moved, "{s}");
            assert!(!s.to_lowercase().contains("saved"), "never claims success: {s}");
            // A new press starts again.
            let a = a.step(ActMove::Send {
                ask: "deleted",
                generation: 3,
            });
            assert!(a.busy());
            assert_eq!(a.sentence(), None);
        }
    }
}
