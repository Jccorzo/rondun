//! Notes: what sessions suggest and people accept for the whole repository (plan 01, 3.9).
//! Decisions are made by a person in the browser, with the version they saw.

use crate::actions::Surface;
use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// A note's stored state.
    pub enum NoteState("note_state") {
        Suggested = "suggested", "Suggested",
        Accepted = "accepted", "Accepted",
        /// Plan 02 calls this "declined".
        Rejected = "rejected", "Declined",
        Retired = "retired", "Retired",
    }
}

closed_list! {
    /// The word screens show for a note: its state, and `may_be_old` for an accepted note past
    /// its review time.
    pub enum NoteWord("note_word") {
        Suggested = "suggested", "Suggested",
        Accepted = "accepted", "Accepted",
        MayBeOld = "may_be_old", "Accepted, may be old",
        Rejected = "rejected", "Declined",
        Retired = "retired", "Retired",
    }
}

/// A note's word, computed on read.
pub fn note_word(state: NoteState, review_after: Option<Millis>, now: Millis) -> NoteWord {
    match state {
        NoteState::Suggested => NoteWord::Suggested,
        NoteState::Accepted if review_after.is_some_and(|r| !r.is_after(now)) => NoteWord::MayBeOld,
        NoteState::Accepted => NoteWord::Accepted,
        NoteState::Rejected => NoteWord::Rejected,
        NoteState::Retired => NoteWord::Retired,
    }
}

/// How long an accepted note reads `accepted` before it reads `may_be_old`: its
/// `review_after` is the time it was accepted plus this. Plan 01 gives no number.
pub const REVIEW_AFTER: Millis = Millis::days(90);

/// The largest note, in bytes.
pub const BODY_MAX_BYTES: usize = 2048;

/// From this many accepted notes on, the notes screen warns that briefings get long (plan 02,
/// 3.3: "14 notes go into each briefing. Long briefings cost tokens.").
pub const BRIEFING_NOTES_WARN: u32 = 12;

/// The notes screen's warning for this many accepted notes, or `None`.
pub fn briefing_warning(accepted: u32) -> Option<String> {
    (accepted >= BRIEFING_NOTES_WARN).then(|| {
        format!(
            "{accepted} notes go into each briefing. Long briefings cost tokens: retire the ones that are old."
        )
    })
}

/// A move of a note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteMove {
    /// A member decides in the browser, on the version they saw. `suggested → accepted`.
    Accept {
        surface: Surface,
        is_member: bool,
        seen_version: i64,
        current_version: i64,
    },
    /// The same, `suggested → rejected`.
    Reject {
        surface: Surface,
        is_member: bool,
        seen_version: i64,
        current_version: i64,
    },
    /// A member retires an accepted note in the browser. `accepted → retired`.
    Retire { surface: Surface, is_member: bool },
}

/// The one function that moves a note. A repeat that already has its result answers 200.
pub fn note_step(from: NoteState, mv: NoteMove) -> Result<NoteState, Refusal> {
    let (surface, is_member) = match mv {
        NoteMove::Accept {
            surface, is_member, ..
        }
        | NoteMove::Reject {
            surface, is_member, ..
        }
        | NoteMove::Retire { surface, is_member } => (surface, is_member),
    };
    if !is_member {
        return refuse(Code::NotMember);
    }
    if surface != Surface::Browser {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            "A person decides on notes in the browser.",
        ));
    }
    match (from, mv) {
        (
            NoteState::Suggested,
            NoteMove::Accept {
                seen_version,
                current_version,
                ..
            },
        ) => {
            crate::refusal::check_version(seen_version, current_version)?;
            Ok(NoteState::Accepted)
        }
        (
            NoteState::Suggested,
            NoteMove::Reject {
                seen_version,
                current_version,
                ..
            },
        ) => {
            crate::refusal::check_version(seen_version, current_version)?;
            Ok(NoteState::Rejected)
        }
        (NoteState::Accepted, NoteMove::Accept { .. }) => Ok(NoteState::Accepted),
        (NoteState::Rejected, NoteMove::Reject { .. }) => Ok(NoteState::Rejected),
        (NoteState::Accepted, NoteMove::Retire { .. }) => Ok(NoteState::Retired),
        (NoteState::Retired, NoteMove::Retire { .. }) => Ok(NoteState::Retired),
        _ => refuse(Code::WrongState),
    }
}

/// The guard for suggesting: 1 to 2048 bytes. The first state is `suggested`.
pub fn suggest(body: &str) -> Result<NoteState, Refusal> {
    check_body(body)?;
    Ok(NoteState::Suggested)
}

/// A note's text: 1 to 2048 bytes. Checked when a session suggests it, and when a person edits it
/// as they accept it ("Edit, then accept", plan 02, 3.3).
pub fn check_body(body: &str) -> Result<(), Refusal> {
    if body.is_empty() || body.len() > BODY_MAX_BYTES {
        return Err(Refusal::with_message(
            Code::BadInput,
            "A note has 1 to 2048 bytes.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_accepted_notes_give_a_warning() {
        assert_eq!(briefing_warning(BRIEFING_NOTES_WARN - 1), None);
        assert!(
            briefing_warning(14)
                .unwrap()
                .starts_with("14 notes go into each briefing.")
        );
    }

    fn accept(surface: Surface, seen: i64) -> NoteMove {
        NoteMove::Accept {
            surface,
            is_member: true,
            seen_version: seen,
            current_version: 2,
        }
    }

    #[test]
    fn notes_are_decided_in_the_browser_on_the_version_seen() {
        assert_eq!(
            note_step(NoteState::Suggested, accept(Surface::Browser, 2)),
            Ok(NoteState::Accepted)
        );
        assert_eq!(
            note_step(NoteState::Suggested, accept(Surface::Browser, 1))
                .unwrap_err()
                .code,
            Code::Stale
        );
        for surface in [Surface::App, Surface::Command, Surface::Agent] {
            assert_eq!(
                note_step(NoteState::Suggested, accept(surface, 2))
                    .unwrap_err()
                    .code,
                Code::NotAllowed
            );
        }
        assert_eq!(
            note_step(NoteState::Accepted, accept(Surface::Browser, 1)),
            Ok(NoteState::Accepted)
        );
        let reject = NoteMove::Reject {
            surface: Surface::Browser,
            is_member: true,
            seen_version: 2,
            current_version: 2,
        };
        assert_eq!(
            note_step(NoteState::Accepted, reject).unwrap_err().code,
            Code::WrongState
        );
        let retire = NoteMove::Retire {
            surface: Surface::Browser,
            is_member: true,
        };
        assert_eq!(
            note_step(NoteState::Accepted, retire),
            Ok(NoteState::Retired)
        );
        assert_eq!(
            note_step(NoteState::Suggested, retire).unwrap_err().code,
            Code::WrongState
        );
        let outsider = NoteMove::Retire {
            surface: Surface::Browser,
            is_member: false,
        };
        assert_eq!(
            note_step(NoteState::Accepted, outsider).unwrap_err().code,
            Code::NotMember
        );
    }

    #[test]
    fn an_accepted_note_past_review_may_be_old() {
        assert_eq!(
            note_word(NoteState::Accepted, Some(Millis(5)), Millis(5)),
            NoteWord::MayBeOld
        );
        assert_eq!(
            note_word(NoteState::Accepted, Some(Millis(6)), Millis(5)),
            NoteWord::Accepted
        );
        assert_eq!(
            note_word(NoteState::Suggested, Some(Millis(1)), Millis(5)),
            NoteWord::Suggested
        );
        assert!(suggest("").is_err());
        assert_eq!(
            suggest("Run migrations with --locked"),
            Ok(NoteState::Suggested)
        );
    }
}
