//! The model and the effort a person picks for a start. One pick per provider, kept while the
//! app runs: every Start and Continue with that provider uses it. What a provider takes, and
//! how it is told, is `rules::launch`; nothing here knows a flag.

use hot_ui::HotValue;
use rules::ClosedList;
use rules::launch::{Choice, Effort, choice_args, efforts, models, takes_model};
use rules::session::Agent;

use crate::app::AppModel;

/// One pick of a model or an effort.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LaunchPickProps {
    /// What is sent to the provider; `None` is the provider's own setting.
    pub word: Option<String>,
    pub label: String,
    pub selected: bool,
    /// What a screen reader reads: "Claude Code model: Opus", then ", selected" on the pick.
    pub spoken: String,
}

/// What one provider can be started with, and what is picked.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LaunchOptionsProps {
    /// The provider's closed word and its name.
    pub tool: String,
    pub tool_name: String,
    /// "The provider's own" first. Empty when the provider has no list of models to offer.
    pub models: Vec<LaunchPickProps>,
    /// "The provider's own" first. Empty when the provider takes no effort.
    pub efforts: Vec<LaunchPickProps>,
}

/// The first pick of every list: nothing is sent.
const OWN: &str = "Default";

impl AppModel {
    /// What the person picked for `tool`; nothing picked is the provider's own setting.
    pub fn launch_choice(&self, tool: Agent) -> Choice {
        self.launch_choices.get(&tool).cloned().unwrap_or_default()
    }

    /// The arguments `tool` is started with for the person's pick. A pick is checked when it
    /// is made, so this is empty only when nothing is picked.
    pub fn launch_args(&self, tool: Agent) -> Vec<String> {
        choice_args(tool, &self.launch_choice(tool)).unwrap_or_default()
    }

    /// "Opus, High" for a provider with something picked.
    pub fn launch_words(&self, tool: Agent) -> Option<String> {
        self.launch_choice(tool).words(tool)
    }

    /// Picks `model` for `tool`; `None` goes back to the provider's own. A pick the provider
    /// can't be started with changes nothing.
    pub(crate) fn set_launch_model(&mut self, tool: Agent, model: Option<String>) {
        let mut choice = self.launch_choice(tool);
        choice.model = model;
        self.keep_launch_choice(tool, choice);
    }

    /// Picks `effort` for `tool`; `None` goes back to the provider's own.
    pub(crate) fn set_launch_effort(&mut self, tool: Agent, effort: Option<Effort>) {
        let mut choice = self.launch_choice(tool);
        choice.effort = effort;
        self.keep_launch_choice(tool, choice);
    }

    fn keep_launch_choice(&mut self, tool: Agent, choice: Choice) {
        if choice_args(tool, &choice).is_err() {
            return;
        }
        if choice.is_default() {
            self.launch_choices.remove(&tool);
        } else {
            self.launch_choices.insert(tool, choice);
        }
    }

    /// The picks to show for `tool`, or `None` for a provider that takes neither a model from
    /// a list nor an effort.
    pub fn launch_options(&self, tool: Agent) -> Option<LaunchOptionsProps> {
        let choice = self.launch_choice(tool);
        let name = tool.label();
        let pick = |kind: &str, word: Option<&str>, label: &str, selected: bool| LaunchPickProps {
            word: word.map(str::to_owned),
            label: label.to_owned(),
            selected,
            spoken: format!(
                "{name} {kind}: {label}{}",
                if selected { ", selected" } else { "" }
            ),
        };
        let mut model_picks = Vec::new();
        if takes_model(tool) && !models(tool).is_empty() {
            model_picks.push(pick("model", None, OWN, choice.model.is_none()));
            for (word, label) in models(tool) {
                let selected = choice.model.as_deref() == Some(*word);
                model_picks.push(pick("model", Some(word), label, selected));
            }
        }
        let mut effort_picks = Vec::new();
        if !efforts(tool).is_empty() {
            effort_picks.push(pick("effort", None, OWN, choice.effort.is_none()));
            for e in efforts(tool) {
                let selected = choice.effort == Some(*e);
                effort_picks.push(pick("effort", Some(e.as_str()), e.label(), selected));
            }
        }
        (!model_picks.is_empty() || !effort_picks.is_empty()).then(|| LaunchOptionsProps {
            tool: tool.as_str().to_owned(),
            tool_name: name.to_owned(),
            models: model_picks,
            efforts: effort_picks,
        })
    }
}
