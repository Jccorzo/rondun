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
        assert!(!PilotPhase::Baseline.offers_continue());
        assert!(PilotPhase::None.offers_continue() && PilotPhase::Continue.offers_continue());
        for &agent in Agent::ALL {
            assert_eq!(
                ContinueWith::parse(agent.as_str()).unwrap().agent(),
                Some(agent)
            );
        }
    }
}
