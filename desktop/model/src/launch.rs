//! The model and the effort a person picks for a start. One pick per provider, kept while the
//! app runs: every Start and Continue with that provider uses it. What a provider takes, and
//! how it is told, is `rules::launch`; nothing here knows a flag.

use hot_ui::HotValue;
use rules::ClosedList;
use rules::launch::{Choice, Effort, check_model, choice_args, efforts, models, models_command};
use rules::session::Agent;

use crate::app::AppModel;

/// Provider model IDs paired with their display names.
pub type ModelList = Vec<(String, String)>;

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

/// The field where a model's name is typed: the way to name a model no pick lists.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LaunchModelFieldProps {
    /// What is in the field, as it was typed.
    pub text: String,
    /// What the empty field reads ([`model_placeholder`]).
    pub placeholder: String,
    /// Why the typed name is not used; the provider then starts with its own model.
    pub error: Option<String>,
    /// What a screen reader reads: "Antigravity model's name".
    pub spoken: String,
}

/// What one provider can be started with, and what is picked.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct LaunchOptionsProps {
    /// The provider's closed word and its name.
    pub tool: String,
    pub tool_name: String,
    /// "The provider's own" first, then the models the provider has a lasting name for.
    pub models: Vec<LaunchPickProps>,
    pub load_label: Option<String>,
    pub loading: bool,
    pub load_error: Option<String>,
    /// Any other model, by the name the provider gives it.
    pub model_field: LaunchModelFieldProps,
    /// "The provider's own" first.
    pub efforts: Vec<LaunchPickProps>,
}

/// The first pick of every list: nothing is sent.
const OWN: &str = "Default";

/// What the empty model field of `tool` reads: where its names come from.
pub fn model_placeholder(tool: Agent) -> String {
    match models_command(tool) {
        Some(command) => format!("A name from {command}"),
        None if models(tool).is_empty() => "A model's name".to_owned(),
        None => "Another model's name".to_owned(),
    }
}

/// Every provider's model field: the provider's word, and what the empty field reads.
pub fn model_fields() -> Vec<(String, String)> {
    Agent::LAUNCHABLE
        .iter()
        .map(|tool| (tool.as_str().to_owned(), model_placeholder(*tool)))
        .collect()
}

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
        let mut shown = self.launch_choice(tool);
        if let Some(id) = &shown.model
            && let Some(entries) = self
                .launch_models
                .get(&tool)
                .and_then(crate::load::Load::data)
            && let Some((_, label)) = entries.iter().find(|(word, _)| word == id)
        {
            shown.model = Some(label.clone());
        }
        shown.words(tool)
    }

    /// Picks `model` for `tool` from its list; `None` goes back to the provider's own. The
    /// field empties: the pick is the model now. A name that can't be sent changes nothing.
    pub(crate) fn set_launch_model(&mut self, tool: Agent, model: Option<String>) {
        let mut choice = self.launch_choice(tool);
        choice.model = model;
        if self.keep_launch_choice(tool, choice) {
            self.launch_model_typed.remove(&tool);
        }
    }

    /// What is typed in `tool`'s model field. The name is the model while it can be sent
    /// (`rules::launch::check_model`); an empty field, or a name that can't, is the
    /// provider's own model. The same text again changes nothing: a field the app filled
    /// reports it back.
    pub(crate) fn type_launch_model(&mut self, tool: Agent, text: String) {
        if self.launch_model_text(tool) == text {
            return;
        }
        let name = text.trim();
        let mut choice = self.launch_choice(tool);
        choice.model = (!name.is_empty() && check_model(name).is_ok()).then(|| name.to_owned());
        self.keep_launch_choice(tool, choice);
        if text.is_empty() {
            self.launch_model_typed.remove(&tool);
        } else {
            self.launch_model_typed.insert(tool, text);
        }
    }

    fn launch_model_text(&self, tool: Agent) -> &str {
        self.launch_model_typed
            .get(&tool)
            .map_or("", String::as_str)
    }

    /// Picks `effort` for `tool`; `None` goes back to the provider's own.
    pub(crate) fn set_launch_effort(&mut self, tool: Agent, effort: Option<Effort>) {
        let mut choice = self.launch_choice(tool);
        choice.effort = effort;
        self.keep_launch_choice(tool, choice);
    }

    /// Keeps `choice` when `tool` can be started with it, and says whether it did.
    fn keep_launch_choice(&mut self, tool: Agent, choice: Choice) -> bool {
        if choice_args(tool, &choice).is_err() {
            return false;
        }
        if choice.is_default() {
            self.launch_choices.remove(&tool);
        } else {
            self.launch_choices.insert(tool, choice);
        }
        true
    }

    /// The picks to show for `tool`: its model and its effort.
    pub fn launch_options(&self, tool: Agent) -> LaunchOptionsProps {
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
        let mut model_picks = vec![pick("model", None, OWN, choice.model.is_none())];
        for (word, label) in models(tool) {
            let selected = choice.model.as_deref() == Some(*word);
            model_picks.push(pick("model", Some(word), label, selected));
        }
        let list = self.launch_models.get(&tool);
        let loading = list.is_some_and(crate::load::Load::is_waiting);
        let loaded = list.and_then(crate::load::Load::data);
        if let Some(entries) = loaded {
            for (word, label) in entries {
                model_picks.push(pick(
                    "model",
                    Some(word),
                    label,
                    choice.model.as_ref() == Some(word),
                ));
            }
            // Refreshing a list must never silently change a previously chosen launch.
            if let Some(word) = choice.model.as_deref()
                && self.launch_model_text(tool).is_empty()
                && !model_picks.iter().any(|p| p.selected)
            {
                model_picks.push(pick("model", Some(word), word, true));
            }
        }
        let typed = self.launch_model_text(tool);
        let model_field = LaunchModelFieldProps {
            text: typed.to_owned(),
            placeholder: model_placeholder(tool),
            error: (!typed.trim().is_empty())
                .then(|| check_model(typed.trim()).err())
                .flatten()
                .map(|refusal| refusal.message),
            spoken: format!("{name} model's name"),
        };
        let mut effort_picks = vec![pick("effort", None, OWN, choice.effort.is_none())];
        for e in efforts(tool) {
            let selected = choice.effort == Some(*e);
            effort_picks.push(pick("effort", Some(e.as_str()), e.label(), selected));
        }
        LaunchOptionsProps {
            tool: tool.as_str().to_owned(),
            tool_name: name.to_owned(),
            models: model_picks,
            loading,
            load_label: models(tool).is_empty().then(|| {
                if loading {
                    "Loading…"
                } else if loaded.is_some() {
                    "Refresh models"
                } else {
                    "Load models"
                }
                .into()
            }),
            load_error: list
                .and_then(crate::load::Load::failure)
                .map(|f| f.message.clone()),
            model_field,
            efforts: effort_picks,
        }
    }
}
