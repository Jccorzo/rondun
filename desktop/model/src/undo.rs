//! The one undo of the Sessions screen: after an answer given from a card, a line at the bottom
//! of the screen says what happened, with [Undo], for [`UNDO_FOR`].
//!
//! Two kinds of answer can be undone. One that is done at once and can be taken back
//! ([`Done`]: a card put aside, which Undo brings back, or two sessions linked). And one that can't be taken back once
//! it is sent ([`Held`]: sharing a project with a team, an answer to the two versions of a
//! file, an answer to a team's copy of a repository, moving repositories): it is held, the card leaves at once, and the request is sent only when the time is
//! over. Undo within the time means nothing was sent. Answers that open a terminal or a screen
//! run at once and have no undo.
//!
//! The same line says what happened to a change of a plan ([`Told`]) when there is nothing to
//! undo: why it was not saved, until the person closes the line or does the next thing.
//!
//! The machine lives here, in the desktop model, and not in `rules`: it is only about this
//! screen's timing, the server never sees it, and what it holds is the app's own request.
//! Its words come from `rules::attention` and `rules::project_file`.

use api::local::LinkDecision;
use api::{ProjectFileId, ProjectId, RepositoryId, SessionId, TeamId};
use rules::Millis;
use rules::attention::{Card, TeamCopyAnswer};
use rules::moves::MoveHistory;
use rules::project_file::CopyAnswer;

use crate::plans::{PlanChanged, PlanFile};

/// How long the line shows and a held answer waits before it is sent.
pub const UNDO_FOR: Millis = Millis(6_000);

/// An answer that can't be taken back once sent, held until its time is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Held {
    /// [Share with <team>] on a share offer.
    Share { project: ProjectId, team: TeamId },
    /// [Keep mine], [Keep theirs] or [Keep both] on the two versions of a file: the copy, and
    /// the path of the file it was meant for.
    Resolve {
        project: ProjectId,
        copy: ProjectFileId,
        path: String,
        answer: CopyAnswer,
    },
    /// [Work on it in <team>] or [Keep on this machine] on the card of a repository a team
    /// already has, or "switch to the team's copy" after a move it refused: `team` names the
    /// team for `Team`.
    TeamCopy {
        repository: RepositoryId,
        answer: TeamCopyAnswer,
        team: Option<TeamId>,
    },
    /// The one list's [Move]: the repositories ticked, to `team`; `history` for a team, `None`
    /// for the person's own workspace, which always takes everything.
    Move {
        team: TeamId,
        repositories: Vec<RepositoryId>,
        history: Option<MoveHistory>,
    },
}

/// An answer done at once, and what Undo asks to take it back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Done {
    /// A card put aside: Undo brings it back.
    Aside { card: Card, subject: String },
    /// Two sessions linked, from the session `on`: Undo takes the link back.
    Linked { on: SessionId, link: LinkDecision },
    /// The lines of a plan changed: Undo gives its file the old content back.
    PlanOrder(Box<PlanChanged>),
}

/// What happened to a change of a plan, when there is nothing to undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub line: String,
    pub plan: PlanFile,
    /// `false`: it was not saved. That stays until it is closed.
    pub saved: bool,
}

/// How long a line still shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shows {
    Until(Millis),
    /// The person points at it, or it has the focus: this much is left after that.
    Rest(Millis),
    /// Until it is closed, or the next thing happens.
    Stays,
}

impl Shows {
    fn is_over(self, now: Millis) -> bool {
        matches!(self, Shows::Until(until) if !until.is_after(now))
    }

    fn pointed(self, on: bool, now: Millis) -> Shows {
        match self {
            Shows::Until(until) if on => Shows::Rest(until - now),
            Shows::Rest(rest) if !on => Shows::Until(now + rest),
            shows => shows,
        }
    }
}

/// The states of the undo.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Undo {
    /// No answer given from a card yet.
    #[default]
    Nothing,
    /// An answer not sent yet; it is sent when `until` comes.
    Held {
        held: Held,
        line: String,
        until: Millis,
    },
    /// An answer done; Undo can take it back while its line shows.
    Done {
        done: Done,
        line: String,
        shows: Shows,
    },
    /// Only said.
    Told { told: Told, shows: Shows },
    /// The last one is over: sent, undone, closed, or its time ran out.
    Over,
}

/// What moves the undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoEvent {
    /// A new answer to hold, with the line that says so. It finishes the one before.
    Hold(Held, String),
    /// A new answer done, with the line that says so. It finishes the one before.
    Did(Done, String),
    /// Something to say. It finishes the one before.
    Tell(Told),
    /// The person points at the line, or it has the focus; or no longer. A held answer is sent
    /// at its time all the same.
    Point(bool),
    /// The line is closed, or the next thing begins. A held answer stays.
    Close,
    /// [Undo], or Cmd+Z while the line shows.
    Undo,
    /// The clock moved.
    Tick,
}

/// What the app does after a step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoEffect {
    /// Send the held answer now.
    Send(Held),
    /// Take the done answer back.
    TakeBack(Done),
}

impl Undo {
    /// The line to show at `now` and whether it is about a held answer; `None` when nothing
    /// can be undone.
    pub fn line(&self, now: Millis) -> Option<&str> {
        match self {
            Undo::Held { line, until, .. } if until.is_after(now) => Some(line),
            Undo::Done { line, shows, .. } if !shows.is_over(now) => Some(line),
            Undo::Told { told, shows } if !shows.is_over(now) => Some(&told.line),
            _ => None,
        }
    }

    /// What is only said.
    pub fn told(&self) -> Option<&Told> {
        match self {
            Undo::Told { told, .. } => Some(told),
            _ => None,
        }
    }

    /// The held answer, while it waits.
    pub fn held(&self) -> Option<&Held> {
        match self {
            Undo::Held { held, .. } => Some(held),
            _ => None,
        }
    }
}

/// The one step of the undo. Time is passed in: an answer whose time is over is finished first
/// (a held one is sent), whatever the event.
///
/// If the app quits while an answer is held, it is dropped with the app: nothing was sent, and
/// the card is there the next time the app opens. That is decided here: a held answer is only
/// in this state, never written anywhere.
pub fn undo_step(state: &Undo, event: UndoEvent, now: Millis) -> (Undo, Vec<UndoEffect>) {
    let mut effects = Vec::new();
    let current = match state {
        Undo::Held { held, until, .. } if !until.is_after(now) => {
            effects.push(UndoEffect::Send(held.clone()));
            Undo::Over
        }
        Undo::Done { shows, .. } | Undo::Told { shows, .. } if shows.is_over(now) => Undo::Over,
        s => s.clone(),
    };
    let next = match event {
        UndoEvent::Tick => current,
        UndoEvent::Undo => match current {
            // Nothing was sent: the card is back because nothing holds it any more.
            Undo::Held { .. } => Undo::Over,
            Undo::Done { done, .. } => {
                effects.push(UndoEffect::TakeBack(done));
                Undo::Over
            }
            s => s,
        },
        UndoEvent::Hold(held, line) => {
            finish(current, &mut effects);
            Undo::Held {
                held,
                line,
                until: now + UNDO_FOR,
            }
        }
        UndoEvent::Did(done, line) => {
            finish(current, &mut effects);
            Undo::Done {
                done,
                line,
                shows: Shows::Until(now + UNDO_FOR),
            }
        }
        UndoEvent::Tell(told) => {
            finish(current, &mut effects);
            let shows = match told.saved {
                true => Shows::Until(now + UNDO_FOR),
                false => Shows::Stays,
            };
            Undo::Told { told, shows }
        }
        UndoEvent::Point(on) => match current {
            Undo::Done { done, line, shows } => Undo::Done {
                done,
                line,
                shows: shows.pointed(on, now),
            },
            Undo::Told { told, shows } => Undo::Told {
                told,
                shows: shows.pointed(on, now),
            },
            s => s,
        },
        UndoEvent::Close => match current {
            Undo::Done { .. } | Undo::Told { .. } => Undo::Over,
            s => s,
        },
    };
    (next, effects)
}

/// A new answer finishes the one before: a held one is sent now, a done one stays done.
fn finish(state: Undo, effects: &mut Vec<UndoEffect>) {
    if let Undo::Held { held, .. } = state {
        effects.push(UndoEffect::Send(held));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Millis = Millis(1_000_000);

    fn share() -> Held {
        Held::Share {
            project: ProjectId::new("p1"),
            team: TeamId::new("t1"),
        }
    }

    fn aside() -> Done {
        Done::Aside {
            card: Card::YourTurn,
            subject: "s1".into(),
        }
    }

    #[test]
    fn a_held_answer_is_sent_when_its_time_is_over_and_not_before() {
        let (s, e) = undo_step(&Undo::Nothing, UndoEvent::Hold(share(), "x".into()), T);
        assert!(e.is_empty());
        assert_eq!(s.line(T), Some("x"));
        let (s, e) = undo_step(&s, UndoEvent::Tick, T + Millis(5_999));
        assert!(e.is_empty());
        assert!(s.held().is_some());
        let (s, e) = undo_step(&s, UndoEvent::Tick, T + UNDO_FOR);
        assert_eq!(e, [UndoEffect::Send(share())]);
        assert_eq!(s, Undo::Over);
        assert_eq!(s.line(T + UNDO_FOR), None);
        // Undo after that does nothing.
        let (s, e) = undo_step(&s, UndoEvent::Undo, T + UNDO_FOR);
        assert!(e.is_empty());
        assert_eq!(s, Undo::Over);
    }

    #[test]
    fn undo_in_time_sends_nothing_or_takes_back() {
        let (s, _) = undo_step(&Undo::Nothing, UndoEvent::Hold(share(), "x".into()), T);
        let (s, e) = undo_step(&s, UndoEvent::Undo, T + Millis(3_000));
        assert!(e.is_empty());
        assert_eq!(s, Undo::Over);
        let (s, _) = undo_step(&s, UndoEvent::Did(aside(), "y".into()), T);
        let (s, e) = undo_step(&s, UndoEvent::Undo, T + Millis(1));
        assert_eq!(e, [UndoEffect::TakeBack(aside())]);
        assert_eq!(s, Undo::Over);
    }

    #[test]
    fn a_new_answer_finishes_the_one_before() {
        let (s, _) = undo_step(&Undo::Nothing, UndoEvent::Hold(share(), "x".into()), T);
        let (s, e) = undo_step(&s, UndoEvent::Did(aside(), "y".into()), T + Millis(10));
        assert_eq!(e, [UndoEffect::Send(share())]);
        assert_eq!(s.line(T + Millis(10)), Some("y"));
        // A done answer stays done when another comes.
        let (s, e) = undo_step(&s, UndoEvent::Did(aside(), "z".into()), T + Millis(20));
        assert!(e.is_empty());
        assert_eq!(s.line(T + Millis(20)), Some("z"));
        // An undo when the time is over takes nothing back.
        let (_, e) = undo_step(&s, UndoEvent::Undo, T + Millis(20) + UNDO_FOR);
        assert!(e.is_empty());
    }

    #[test]
    fn a_line_stays_while_the_person_points_at_it() {
        let (s, _) = undo_step(&Undo::Nothing, UndoEvent::Did(aside(), "x".into()), T);
        let (s, _) = undo_step(&s, UndoEvent::Point(true), T + Millis(5_000));
        let (s, _) = undo_step(&s, UndoEvent::Tick, T + Millis(60_000));
        assert_eq!(s.line(T + Millis(60_000)), Some("x"));
        // What was left of its time runs on after that.
        let (s, _) = undo_step(&s, UndoEvent::Point(false), T + Millis(60_000));
        assert_eq!(s.line(T + Millis(60_999)), Some("x"));
        assert_eq!(s.line(T + Millis(61_000)), None);
        // A held answer is sent at its time.
        let (s, _) = undo_step(&s, UndoEvent::Hold(share(), "y".into()), T);
        let (s, _) = undo_step(&s, UndoEvent::Point(true), T);
        let (_, e) = undo_step(&s, UndoEvent::Tick, T + UNDO_FOR);
        assert_eq!(e, [UndoEffect::Send(share())]);
    }

    #[test]
    fn what_was_not_saved_stays_until_it_is_closed() {
        let told = |saved| {
            UndoEvent::Tell(Told {
                line: "x".into(),
                plan: PlanFile::new("p1".into(), "f1".into()),
                saved,
            })
        };
        let later = T + Millis(600_000);
        let (s, _) = undo_step(&Undo::Nothing, told(false), T);
        let (s, _) = undo_step(&s, UndoEvent::Tick, later);
        assert_eq!(s.line(later), Some("x"));
        assert_eq!(undo_step(&s, UndoEvent::Close, later).0, Undo::Over);
        let (s, _) = undo_step(&Undo::Nothing, told(true), T);
        assert_eq!(s.line(T + UNDO_FOR), None);
        // Closing a line drops no held answer.
        let (s, _) = undo_step(&s, UndoEvent::Hold(share(), "y".into()), T);
        assert!(undo_step(&s, UndoEvent::Close, T).0.held().is_some());
    }
}
