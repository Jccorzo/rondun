//! Loop warnings and feedback after a takeover.

use api::views::LoopView;
use hot_ui::HotValue;
use rules::ledger::{LoopSignal, LoopState, SAME_COMMAND, SAME_TEST_FAILS, SAME_TOOL_CALLS};

/// "Report this to rondun's owner": a mail draft with a subject and questions, and nothing
/// from a session. The tester adds the owner's address (it is not in this public repository).
pub const REPORT_MAIL: &str = "mailto:?subject=rondun%20pilot%3A%20something%20was%20shared%20by%20mistake&body=What%20was%20shared%2C%20and%20where%20did%20you%20see%20it%3F%20Please%20don%27t%20paste%20the%20content%20itself.";

/// In a pilot, after a confirmed takeover: "Did the restatement list what you said?", once.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct GradeProps {
    pub takeover: String,
    pub question: String,
    /// `(word, label)` per answer, from `rules`.
    pub answers: Vec<(String, String)>,
    pub busy: bool,
    pub error: Option<String>,
}

/// The question for the newest takeover still to grade.
pub fn grade_question(
    ungraded: &[api::TakeoverId],
    busy: Option<&api::TakeoverId>,
    error: Option<&str>,
) -> Option<GradeProps> {
    use rules::ClosedList;
    use rules::ledger::RestatementGrade;
    let t = busy.or(ungraded.first())?;
    Some(GradeProps {
        takeover: t.as_str().to_owned(),
        question: "Did the restatement list what you said?".into(),
        answers: RestatementGrade::ALL
            .iter()
            .map(|g| (g.as_str().to_owned(), g.label().to_owned()))
            .collect(),
        busy: busy.is_some(),
        error: error.map(str::to_owned),
    })
}

/// The one line under a session the core warned about, with its two buttons.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LoopWarningProps {
    pub line: String,
    /// Waiting for the core, then for the read that shows the move.
    pub busy: bool,
    /// The core refused the last press, in its words.
    pub error: Option<String>,
}

/// What the signal says, after "<tool> may be going in circles: ".
fn reason(signal: Option<LoopSignal>) -> String {
    match signal {
        Some(LoopSignal::SameTestFailing) => {
            format!("the same test failed {SAME_TEST_FAILS} times.")
        }
        Some(LoopSignal::SameCommand) => {
            format!("the same command ran {SAME_COMMAND} times.")
        }
        Some(LoopSignal::SameToolCall) => {
            format!("the same tool call ran {SAME_TOOL_CALLS} times.")
        }
        None => "it kept repeating itself.".into(),
    }
}

/// The warning for a session's watch, shown while the core says `warned` with an active signal.
pub fn loop_warning(
    tool: &str,
    watch: Option<&LoopView>,
    busy: bool,
    error: Option<&str>,
) -> Option<LoopWarningProps> {
    let w = watch?;
    let active = w.state.known() == Some(LoopState::Warned) && w.signal.is_some();
    if !active && !busy {
        return None;
    }
    Some(LoopWarningProps {
        line: format!(
            "{tool} may be going in circles: {}",
            reason(w.signal.as_ref().and_then(|s| s.known()))
        ),
        busy,
        error: error.map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_warned_watch_shows_its_line() {
        let mut v = LoopView {
            session: api::SessionId::new("s"),
            state: LoopState::Warned.into(),
            signal: Some(LoopSignal::SameTestFailing.into()),
        };
        let p = loop_warning("Codex", Some(&v), false, None).unwrap();
        assert_eq!(
            p.line,
            "Codex may be going in circles: the same test failed 3 times."
        );
        v.signal = Some(LoopSignal::SameToolCall.into());
        let p = loop_warning("Antigravity", Some(&v), false, None).unwrap();
        assert_eq!(
            p.line,
            "Antigravity may be going in circles: the same tool call ran 5 times."
        );
        // Once the signal expires, a stale warned watch hides unless an action is in flight.
        v.signal = None;
        assert_eq!(loop_warning("Antigravity", Some(&v), false, None), None);
        assert!(loop_warning("Antigravity", Some(&v), true, None).is_some());
        v.signal = Some(LoopSignal::SameTestFailing.into());
        v.state = LoopState::Dismissed.into();
        assert_eq!(loop_warning("Codex", Some(&v), false, None), None);
        assert!(loop_warning("Codex", Some(&v), true, None).is_some());
    }
}
