//! Choices saved on one machine.
use crate::{closed_list, session::Agent};

closed_list! {
    #[derive(Default)]
    pub enum ContinueWith("continue_with") {
        #[default]
        Ask = "ask", "Ask each time",
        ClaudeCode = "claude-code", "Claude Code",
        Antigravity = "antigravity", "Antigravity",
        Cursor = "cursor", "Grok Build",
        Codex = "codex", "Codex",
        OpenCode = "opencode", "OpenCode",
    }
}

impl ContinueWith {
    pub fn agent(self) -> Option<Agent> {
        match self {
            Self::Ask => None,
            Self::ClaudeCode => Some(Agent::ClaudeCode),
            Self::Antigravity => Some(Agent::Antigravity),
            Self::Cursor => Some(Agent::Cursor),
            Self::Codex => Some(Agent::Codex),
            Self::OpenCode => Some(Agent::OpenCode),
        }
    }
}

closed_list! {
    #[derive(Default)]
    pub enum TeamFeatures("team_features") {
        #[default]
        Off = "off", "Off",
        On = "on", "On",
    }
}

closed_list! {
    #[derive(Default)]
    pub enum ShareCounts("share_counts") {
        #[default]
        Off = "off", "Off",
        On = "on", "On",
    }
}

closed_list! {
    #[derive(Default)]
    pub enum PilotPhase("pilot_phase") {
        #[default]
        None = "none", "No pilot",
        Baseline = "baseline", "Baseline week",
        Continue = "continue", "Continue",
    }
}

impl PilotPhase {
    /// Whether the one-click Continue is offered. The baseline week counts stops without it,
    /// so the weeks after it can be compared.
    pub fn offers_continue(self) -> bool {
        self != PilotPhase::Baseline
    }
}

closed_list! {
    /// Where a repository rondun sees for the first time goes, once this machine is signed in
    /// (`moves::new_repository_step`). Not signed in, every repository stays on the machine,
    /// whatever this says. A machine setting, kept with the others (`MachineSettings`).
    #[derive(Default)]
    pub enum NewRepositories("new_repositories") {
        /// The person's own workspace on the team server.
        #[default]
        Cloud = "cloud", "My workspace in the cloud",
        /// This machine only, until the person moves it.
        Machine = "machine", "This machine only",
    }
}

/// The heading before the two labels of [`NewRepositories`], at first run and in the settings.
pub const NEW_REPOSITORIES_HEADING: &str = "New repositories";

closed_list! {
    /// Whether rondun asks where stopped work went on (`session_link::suggest`). Off, the person
    /// still links sessions by hand, and links made before stay. A machine setting.
    #[derive(Default)]
    pub enum LinkQuestions("link_questions") {
        #[default]
        On = "on", "On",
        Off = "off", "Off",
    }
}

impl LinkQuestions {
    pub fn asks(self) -> bool {
        self == LinkQuestions::On
    }
}

/// The label of the switch for [`LinkQuestions`], and what it says below.
pub const LINK_QUESTIONS_LABEL: &str = "Ask where stopped work went on";
pub const LINK_QUESTIONS_NOTE: &str = "When work stops and another session you started yourself goes on with it, rondun asks whether to link the two. You can always link sessions by hand.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    #[test]
    fn defaults_ask_and_do_not_share() {
        assert_eq!(ContinueWith::default().agent(), None);
        assert_eq!(TeamFeatures::default(), TeamFeatures::Off);
        assert_eq!(ShareCounts::default(), ShareCounts::Off);
        assert_eq!(PilotPhase::default(), PilotPhase::None);
        assert_eq!(NewRepositories::default(), NewRepositories::Cloud);
        assert!(LinkQuestions::default().asks() && !LinkQuestions::Off.asks());
        assert_eq!(NewRepositories::Machine.label(), "This machine only");
        assert_eq!(NEW_REPOSITORIES_HEADING, "New repositories");
        assert!(!PilotPhase::Baseline.offers_continue());
        assert!(PilotPhase::None.offers_continue() && PilotPhase::Continue.offers_continue());
        for &agent in Agent::LAUNCHABLE {
            assert_eq!(
                ContinueWith::parse(agent.as_str()).unwrap().agent(),
                Some(agent)
            );
        }
    }
}
