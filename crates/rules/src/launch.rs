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
    /// How hard the started model works. Each tool takes some of these ([`efforts`]).
    pub enum Effort("launch_effort") {
        None = "none", "None",
        Minimal = "minimal", "Minimal",
        Low = "low", "Low",
        Medium = "medium", "Medium",
        High = "high", "High",
        Xhigh = "xhigh", "Extra high",
        Max = "max", "Max",
    }
}

/// The efforts `agent`'s tool can be started with, as the tool itself lists them (its help,
/// or for Grok Build its message for a wrong level). A tool may still refuse one for the
/// model in use. It says so itself, in the terminal it started in.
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
        Agent::Antigravity => &[
            Effort::None,
            Effort::Low,
            Effort::Medium,
            Effort::High,
            Effort::Xhigh,
            Effort::Max,
        ],
        Agent::Cursor => Effort::ALL,
        Agent::OpenCode => &[],
    }
}

/// The models a screen offers for `agent` by name: what the tool is given, then what people
/// read. Only names that stay true from one release of the tool to the next, which is Claude
/// Code's aliases. The other tools' models change with each release and each account
/// ([`models_command`] lists them), so none is listed; any name that passes [`check_model`]
/// can still be sent.
pub fn models(agent: Agent) -> &'static [(&'static str, &'static str)] {
    match agent {
        Agent::ClaudeCode => &[
            ("fable", "Fable"),
            ("opus", "Opus"),
            ("sonnet", "Sonnet"),
            ("haiku", "Haiku"),
        ],
        Agent::Codex | Agent::Antigravity | Agent::Cursor | Agent::OpenCode => &[],
    }
}

/// The command that prints the models `agent`'s tool can be started with, for a tool that
/// has one. A screen shows it as a hint; rondun never runs it.
pub fn models_command(agent: Agent) -> Option<&'static str> {
    match agent {
        Agent::Antigravity => Some("agy models"),
        Agent::Cursor => Some("grok models"),
        Agent::ClaudeCode | Agent::Codex | Agent::OpenCode => None,
    }
}

/// The longest model name taken.
pub const MODEL_MAX: usize = 100;

const MODEL_SIGNS: &str = "._-:/@[]()";

/// A model's name as a tool is given it: `gpt-5.5`, `sonnet[1m]`, `Orchestrator (Neon)`.
/// Letters, digits, single spaces inside and `. _ - : / @ [ ] ( )`. It does not start with
/// `-`, so it can never be read as another flag, and it is always one argument.
pub fn check_model(name: &str) -> Result<(), Refusal> {
    let named = !name.is_empty()
        && name.len() <= MODEL_MAX
        && !name.starts_with(['-', ' '])
        && !name.ends_with(' ')
        && !name.contains("  ")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == ' ' || MODEL_SIGNS.contains(c));
    if named {
        Ok(())
    } else {
        Err(Refusal::with_message(
            Code::BadInput,
            "A model's name is letters, digits, spaces and . _ - : / @ [ ] ( ), and doesn't start with -.",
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
/// that go before the prompt. Every tool takes `--model`. Refuses a name [`check_model`]
/// refuses, and an effort the tool has no level for.
pub fn choice_args(agent: Agent, choice: &Choice) -> Result<Vec<String>, Refusal> {
    if !agent.can_launch() {
        return Err(Refusal::with_message(
            Code::BadInput,
            format!("{} cannot be launched by rondun.", agent.label()),
        ));
    }
    let mut args = Vec::new();
    if let Some(model) = &choice.model {
        check_model(model)?;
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
            Agent::ClaudeCode | Agent::Antigravity | Agent::Cursor | Agent::OpenCode => {
                args.extend(["--effort".to_owned(), effort.as_str().to_owned()])
            }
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
        assert!(choice_args(Agent::OpenCode, &Choice::default()).is_err());
        for a in Agent::LAUNCHABLE {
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
    fn grok_build_and_antigravity_take_a_model_and_an_effort() {
        let c = choice(Some("grok-4.6"), Some(Effort::Minimal));
        assert_eq!(
            choice_args(Agent::Cursor, &c).unwrap(),
            ["--model", "grok-4.6", "--effort", "minimal"]
        );
        // Antigravity names its models as people read them: one argument, spaces and all.
        let c = choice(Some("Orchestrator (Neon)"), Some(Effort::High));
        assert_eq!(
            choice_args(Agent::Antigravity, &c).unwrap(),
            ["--model", "Orchestrator (Neon)", "--effort", "high"]
        );
        assert_eq!(
            c.words(Agent::Antigravity).as_deref(),
            Some("Orchestrator (Neon), High")
        );
        for a in [Agent::Antigravity, Agent::Cursor] {
            assert!(models(a).is_empty() && models_command(a).is_some());
        }
        assert_eq!(models_command(Agent::ClaudeCode), None);
    }

    #[test]
    fn an_effort_the_tool_has_no_level_for_is_refused() {
        let refused = |a: Agent, e: Effort| {
            let r = choice_args(a, &choice(None, Some(e)));
            assert_eq!(r.unwrap_err().code, Code::BadInput, "{a:?} {e:?}");
        };
        // Only Claude Code, Antigravity and Grok Build have "max".
        refused(Agent::Codex, Effort::Max);
        // Antigravity's help lists "none" and no "minimal".
        refused(Agent::Antigravity, Effort::Minimal);
        assert!(efforts(Agent::Antigravity).contains(&Effort::None));
        for a in [Agent::ClaudeCode, Agent::Codex] {
            refused(a, Effort::None);
            refused(a, Effort::Minimal);
        }
        assert_eq!(efforts(Agent::Cursor), Effort::ALL);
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
    fn a_model_s_name_is_always_one_plain_argument() {
        for ok in [
            "opus",
            "claude-opus-4-7",
            "sonnet[1m]",
            "gpt-5.5",
            "us.anthropic.claude-x:0",
            "Orchestrator (Neon)",
            "Gemini 4 Carbon (High)",
        ] {
            assert_eq!(check_model(ok), Ok(()), "{ok}");
        }
        let long = "a".repeat(MODEL_MAX + 1);
        for bad in [
            "",
            " ",
            "--dangerously-skip",
            "-m",
            " opus",
            "opus ",
            "two  spaces",
            "a\tb",
            "a\nb",
            "a;rm",
            "a'b",
            "a\"b",
            "$(x)",
            "a`b`",
            &long,
        ] {
            assert!(check_model(bad).is_err(), "{bad:?}");
            for a in Agent::ALL {
                let c = choice(Some(bad), None);
                assert!(choice_args(*a, &c).is_err(), "{bad:?}");
            }
        }
    }
}
