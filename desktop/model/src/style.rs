//! The one function that gives a session word its mark, its words and its tone
//! (desktop/experience.md, section 6: "No view decides a colour"). The chip, the lane, the menu
//! rows and the notification all call [`state_style`]. A tone names a theme token; only
//! `desktop-views`' `brand.rs` turns it into a colour.

use api::OpenWord;
use hot_ui::HotValue;
use rules::ClosedList;
use rules::session::PauseReason;
use rules::words::{SessionWord, UNKNOWN_WORD_HINT};

use crate::clock::{Offset, hh_mm};

/// The shape drawn beside a state. Compiled widgets draw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub enum Mark {
    /// A filled dot that pulses (still when reduced motion is on).
    Pulse,
    /// A hollow ring: the agent waits for its person.
    Ring,
    /// A filled square: stopped.
    Square,
    /// A dashed ring: no news.
    Dashed,
    /// Two dots joined: continued in another session.
    Joint,
    /// A small dash: ended.
    Dash,
    /// A question mark: a word this version doesn't know.
    Unknown,
}

/// The theme token of a state: `sync.ok`, `sync.wait`, `sync.stop`, `sync.warn`, `sync.off`,
/// or ink. The brand's rules: green only means "true right now"; no news is grey, not amber
/// (amber is for overlaps); ended and continued work is history, drawn in ink.
#[derive(Clone, Copy, Debug, PartialEq, Eq, HotValue)]
pub enum Tone {
    Ok,
    Wait,
    Stop,
    Warn,
    Off,
    Ink,
}

/// How a session's state looks: mark, the word, an optional detail line, and the tone.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct StateStyle {
    pub mark: Mark,
    /// "Working", "Stopped: usage limit", "No news since 15:31".
    pub word: String,
    /// "Update the app to see this properly" for an unknown word, else empty.
    pub hint: String,
    pub tone: Tone,
    /// Whether this state needs the person: it puts the row in "Needs you".
    pub needs_you: bool,
}

/// What [`state_style`] reads of a session.
#[derive(Clone, Copy, Debug)]
pub struct StateFacts<'a> {
    pub word: &'a OpenWord<SessionWord>,
    pub pause_reason: Option<&'a OpenWord<PauseReason>>,
    pub last_event_at: rules::Millis,
    pub offset: Offset,
}

/// The mark, word and tone of a session's state.
pub fn state_style(f: StateFacts<'_>) -> StateStyle {
    let Some(word) = f.word.known() else {
        return StateStyle {
            mark: Mark::Unknown,
            word: f.word.as_str().to_owned(),
            hint: UNKNOWN_WORD_HINT.to_owned(),
            tone: Tone::Off,
            needs_you: false,
        };
    };
    let (mark, tone, needs_you) = match word {
        SessionWord::Working => (Mark::Pulse, Tone::Ok, false),
        SessionWord::Waiting => (Mark::Ring, Tone::Wait, false),
        SessionWord::Stopped => (Mark::Square, Tone::Stop, true),
        SessionWord::Quiet => (Mark::Dashed, Tone::Off, true),
        SessionWord::TakenOver => (Mark::Joint, Tone::Ink, false),
        SessionWord::Ended => (Mark::Dash, Tone::Ink, false),
    };
    let text = match word {
        SessionWord::Stopped => match f.pause_reason {
            Some(r) => format!("{}: {}", word.label(), reason_text(r)),
            None => word.label().to_owned(),
        },
        SessionWord::Quiet => format!(
            "{} since {}",
            word.label(),
            hh_mm(f.last_event_at, f.offset)
        ),
        _ => word.label().to_owned(),
    };
    StateStyle {
        mark,
        word: text,
        hint: String::new(),
        tone,
        needs_you,
    }
}

fn reason_text(r: &OpenWord<PauseReason>) -> String {
    match r.known() {
        Some(r) => r.label().to_owned(),
        None => r.as_str().replace('_', " "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(word: OpenWord<SessionWord>, reason: Option<PauseReason>) -> StateStyle {
        let reason = reason.map(OpenWord::from);
        state_style(StateFacts {
            word: &word,
            pause_reason: reason.as_ref(),
            last_event_at: rules::Millis(1_797_163_200_000 - 29 * 60_000),
            offset: Offset(0),
        })
    }

    #[test]
    fn every_word_has_one_style() {
        let mut marks = Vec::new();
        for w in SessionWord::ALL {
            let s = style((*w).into(), None);
            assert!(!s.word.is_empty());
            assert!(s.hint.is_empty());
            marks.push(s.mark);
        }
        marks.dedup();
        assert_eq!(
            marks.len(),
            SessionWord::ALL.len(),
            "each word its own mark"
        );
        assert_eq!(
            style(SessionWord::Stopped.into(), Some(PauseReason::RateLimit)).word,
            "Stopped: usage limit"
        );
        assert_eq!(
            style(SessionWord::Quiet.into(), None).word,
            "No news since 11:31"
        );
        assert!(style(SessionWord::Quiet.into(), None).needs_you);
        assert!(!style(SessionWord::Waiting.into(), None).needs_you);
    }

    #[test]
    fn an_unknown_word_is_shown_as_it_is() {
        let s = style(OpenWord::Unknown("dreaming".into()), None);
        assert_eq!(s.word, "dreaming");
        assert_eq!(s.hint, UNKNOWN_WORD_HINT);
        assert_eq!(s.mark, Mark::Unknown);
    }
}
