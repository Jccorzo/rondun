//! Launch and old process states for a takeover, and what a person may choose for a start:
//! the model and the effort.
use crate::session::Agent;
use crate::{ClosedList, Code, Refusal, closed_list, refusal::refuse};

closed_list! {
    pub enum LaunchState("launch_state") {
        Preparing = "preparing", "Preparing",
        Running = "running", "Running",
        Ended = "ended", "Ended",
    }
}

pub enum LaunchMove {
    Start,
    End,
}

pub fn launch_step(from: LaunchState, action: LaunchMove) -> Result<LaunchState, Refusal> {
    match (from, action) {
        (LaunchState::Preparing, LaunchMove::Start) => Ok(LaunchState::Running),
        (LaunchState::Preparing | LaunchState::Running, LaunchMove::End) => Ok(LaunchState::Ended),
        _ => refuse(Code::WrongState),
    }
}

closed_list! {
    pub enum StopOld("stop_old") {
        None = "none", "No process to stop",
        Pending = "pending", "Waiting to stop",
        Done = "done", "Stopped",
        Gone = "gone", "Already gone",
    }
}

pub enum StopOldMove {
    Request,
    Stopped,
    Gone,
}

pub fn stop_old_step(from: StopOld, action: StopOldMove) -> Result<StopOld, Refusal> {
    match (from, action) {
        (StopOld::None, StopOldMove::Request) => Ok(StopOld::Pending),
        (StopOld::Pending, StopOldMove::Stopped) => Ok(StopOld::Done),
        (StopOld::Pending, StopOldMove::Gone) => Ok(StopOld::Gone),
        _ => refuse(Code::WrongState),
    }
}

closed_list! {
    /// How hard the started model works, for a tool that can be told so when it starts.
    pub enum Effort("launch_effort") {
        Low = "low", "Low",
        Medium = "medium", "Medium",
        High = "high", "High",
        Xhigh = "xhigh", "Extra high",
        Max = "max", "Max",
    }
}

/// The efforts `agent`'s tool can be started with. Empty for a tool with no such setting on
/// its command line that rondun knows: it keeps its own.
pub fn efforts(agent: Agent) -> &'static [Effort] {
    match agent {
        Agent::ClaudeCode => &[
            Effort::Low,
            Effort::Medium,
            Effort::High,
            Effort::Xhigh,
            Effort::Max,
        ],
        Agent::Codex => &[Effort::Low, Effort::Medium, Effort::High, Effort::Xhigh],
        Agent::Antigravity | Agent::Cursor => &[],
    }
}

/// Whether `agent`'s tool can be started with a model named on its command line.
pub fn takes_model(agent: Agent) -> bool {
    matches!(agent, Agent::ClaudeCode | Agent::Codex)
}

/// The models a screen offers for `agent`: what the tool is given, then what people read.
/// Only names that stay true from one release of the tool to the next, which is Claude
/// Code's aliases. Codex's names change with each release, so none is listed; any name
/// that passes [`check_model`] can still be sent.
pub fn models(agent: Agent) -> &'static [(&'static str, &'static str)] {
    match agent {
        Agent::ClaudeCode => &[
            ("fable", "Fable"),
            ("opus", "Opus"),
            ("sonnet", "Sonnet"),
            ("haiku", "Haiku"),
        ],
        Agent::Codex | Agent::Antigravity | Agent::Cursor => &[],
    }
}

/// The longest model name taken.
pub const MODEL_MAX: usize = 100;

/// A model's name as a tool is given it: one word of letters, digits and `. _ - : / @ [ ]`
/// that does not start with `-`, so it can never be read as another flag.
pub fn check_model(name: &str) -> Result<(), Refusal> {
    let word = !name.is_empty()
        && name.len() <= MODEL_MAX
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-:/@[]".contains(c));
    if word {
        Ok(())
    } else {
        Err(Refusal::with_message(
            Code::BadInput,
            "A model's name is one word of letters, digits and . _ - : / @ [ ].",
        ))
    }
}

/// What the person chose for one start. `None` leaves the tool's own setting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<Effort>,
}

impl Choice {
    /// Nothing chosen: the tool starts as it would by itself.
    pub fn is_default(&self) -> bool {
        self.model.is_none() && self.effort.is_none()
    }

    /// "Opus, High", "Opus", "High effort"; `None` when nothing is chosen. A model the list
    /// of `agent` doesn't name is shown as it was typed.
    pub fn words(&self, agent: Agent) -> Option<String> {
        let model = self.model.as_deref().map(|m| {
            models(agent)
                .iter()
                .find(|(word, _)| *word == m)
                .map_or(m, |(_, label)| label)
        });
        match (model, self.effort) {
            (Some(m), Some(e)) => Some(format!("{m}, {}", e.label())),
            (Some(m), None) => Some(m.to_owned()),
            (None, Some(e)) => Some(format!("{} effort", e.label())),
            (None, None) => None,
        }
    }
}

/// The one place that says how each tool is told the model and the effort: the arguments
/// that go before the prompt. Refuses a model's name that isn't one word, and a choice the
/// tool has no setting for.
pub fn choice_args(agent: Agent, choice: &Choice) -> Result<Vec<String>, Refusal> {
    let mut args = Vec::new();
    if let Some(model) = &choice.model {
        check_model(model)?;
        if !takes_model(agent) {
            return Err(Refusal::with_message(
                Code::BadInput,
                format!("{} can't be started with a model from here.", agent.label()),
            ));
        }
        args.extend(["--model".to_owned(), model.clone()]);
    }
    if let Some(effort) = choice.effort {
        if !efforts(agent).contains(&effort) {
            return Err(Refusal::with_message(
                Code::BadInput,
                format!(
                    "{} can't be started with {} effort from here.",
                    agent.label(),
                    effort.label()
                ),
            ));
        }
        match agent {
            // Codex has no flag of its own for it; this is its config key.
            Agent::Codex => args.extend([
                "--config".to_owned(),
                format!("model_reasoning_effort=\"{}\"", effort.as_str()),
            ]),
            _ => args.extend(["--effort".to_owned(), effort.as_str().to_owned()]),
        }
    }
    Ok(args)
}

#[cfg(test)]
mod choice_tests {
    use super::*;

    fn choice(model: Option<&str>, effort: Option<Effort>) -> Choice {
        Choice {
            model: model.map(str::to_owned),
            effort,
        }
    }

    #[test]
    fn nothing_chosen_adds_nothing_for_every_tool() {
        for a in Agent::ALL {
            assert_eq!(choice_args(*a, &Choice::default()), Ok(vec![]));
        }
        assert!(Choice::default().is_default());
        assert_eq!(Choice::default().words(Agent::ClaudeCode), None);
    }

    #[test]
    fn each_tool_is_told_in_its_own_words() {
        let c = choice(Some("opus"), Some(Effort::High));
        assert_eq!(
            choice_args(Agent::ClaudeCode, &c).unwrap(),
            ["--model", "opus", "--effort", "high"]
        );
        assert_eq!(
            choice_args(Agent::Codex, &c).unwrap(),
            [
                "--model",
                "opus",
                "--config",
                "model_reasoning_effort=\"high\""
            ]
        );
        assert_eq!(c.words(Agent::ClaudeCode).as_deref(), Some("Opus, High"));
        // A name the list doesn't have is shown as typed.
        assert_eq!(c.words(Agent::Codex).as_deref(), Some("opus, High"));
        assert_eq!(
            choice(None, Some(Effort::Xhigh))
                .words(Agent::Codex)
                .as_deref(),
            Some("Extra high effort")
        );
    }

    #[test]
    fn a_choice_the_tool_has_no_setting_for_is_refused() {
        for a in [Agent::Antigravity, Agent::Cursor] {
            assert!(efforts(a).is_empty() && !takes_model(a) && models(a).is_empty());
            for c in [choice(Some("x"), None), choice(None, Some(Effort::Low))] {
                assert_eq!(choice_args(a, &c).unwrap_err().code, Code::BadInput);
            }
        }
        // Codex has no "max".
        let max = choice(None, Some(Effort::Max));
        assert_eq!(
            choice_args(Agent::Codex, &max).unwrap_err().code,
            Code::BadInput
        );
        assert!(choice_args(Agent::ClaudeCode, &max).is_ok());
    }

    #[test]
    fn every_listed_model_and_effort_can_be_sent() {
        for a in Agent::ALL {
            for (word, _) in models(*a) {
                assert!(choice_args(*a, &choice(Some(word), None)).is_ok());
            }
            for e in efforts(*a) {
                assert!(choice_args(*a, &choice(None, Some(*e))).is_ok());
            }
        }
    }

    #[test]
    fn a_model_is_one_plain_word() {
        for ok in [
            "opus",
            "claude-opus-4-7",
            "sonnet[1m]",
            "gpt-5.5",
            "us.anthropic.claude-x:0",
        ] {
            assert_eq!(check_model(ok), Ok(()), "{ok}");
        }
        let long = "a".repeat(MODEL_MAX + 1);
        for bad in [
            "",
            "--dangerously-skip",
            "-m",
            "two words",
            "a;rm",
            "a'b",
            "$(x)",
            &long,
        ] {
            assert!(check_model(bad).is_err(), "{bad:?}");
            let c = choice(Some(bad), None);
            assert!(choice_args(Agent::ClaudeCode, &c).is_err(), "{bad:?}");
        }
    }
}
