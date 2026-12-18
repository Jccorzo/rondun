//! What the person typed, as it leaves the machine for a team whose repository saves code and
//! requests (`rules::checkpoint::CheckpointMode::Requests`): every message, word for word and
//! redacted, in its own file ([`rules::checkpoint::REQUESTS_FILE`]). Not in the facts: the
//! server lets any member read a checkpoint's facts, while a conversation file only reaches the
//! person who saved it and whoever continues the work, and goes when the setting is lowered or
//! the person leaves.

use crate::facts::Facts;
use crate::redact::Redactor;
use rules::session::Agent;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The file's format number.
pub const FORMAT: u32 = 1;

/// The file's content.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requests {
    pub format: u32,
    /// Every message from the person, in order, word for word.
    pub user_messages: Vec<String>,
}

/// The requests of a checkpoint as they may leave the machine, as JSON. They are read again from
/// the conversation file when it reads, because the facts cut the longest messages to fit
/// 64 KiB; the facts add the prompts only the hooks saw. `Err`: the redactor failed on one of
/// them, so none is sent, and the caller says so.
pub fn for_team(facts: &Facts, redactor: &Redactor) -> Result<String, String> {
    let agent = <Agent as rules::ClosedList>::parse(&facts.agent);
    let mut messages = match (facts.transcript.as_deref(), agent) {
        (Some(path), Some(agent)) => crate::transcript::read(agent, Path::new(path))
            .map(|t| t.user_messages())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    for m in &facts.user_messages {
        if !messages.iter().any(|whole| same(whole, m)) {
            messages.push(m.clone());
        }
    }
    let user_messages = messages
        .iter()
        .map(|m| redactor.redact_checked(m))
        .collect::<Result<Vec<_>, _>>()?;
    serde_json::to_string(&Requests {
        format: FORMAT,
        user_messages,
    })
    .map_err(|e| e.to_string())
}

/// The requests as [`for_team`] wrote them, on the machine that continues the work.
pub fn from_team(bytes: &[u8]) -> Result<Requests, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("the team's requests file: {e}"))
}

/// Whether `m`, from the facts, is the message `whole`: the same, or `whole` cut to fit.
fn same(whole: &str, m: &str) -> bool {
    whole.trim() == m.trim()
        || m.rsplit_once("\n[cut: ")
            .is_some_and(|(kept, _)| !kept.is_empty() && whole.starts_with(kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(messages: &[&str]) -> Facts {
        let mut f = crate::facts::tests::facts();
        f.transcript = None;
        f.user_messages = messages.iter().map(|m| (*m).to_owned()).collect();
        f
    }

    #[test]
    fn every_message_goes_word_for_word_and_redacted() {
        let (_, token) = crate::redact::fake::secrets().remove(0);
        let ask = format!("Use {token} for the API.");
        let f = facts(&["Add a stats command.", &ask]);
        let sent = for_team(&f, &Redactor::new()).unwrap();
        assert!(!sent.contains(&token), "{sent}");
        let back = from_team(sent.as_bytes()).unwrap();
        assert_eq!(back.format, FORMAT);
        assert_eq!(back.user_messages[0], "Add a stats command.");
        assert_eq!(back.user_messages.len(), 2);
    }

    #[test]
    fn messages_the_facts_cut_go_whole_from_the_conversation() {
        let dir = crate::testutil::TempDir::new("requests-cut");
        let long = "y".repeat(100_000);
        let line = serde_json::json!({"type":"user","message":{"role":"user","content":long}});
        let path = dir.path().join("t.jsonl");
        std::fs::write(&path, format!("{line}\n")).unwrap();
        let mut f = facts(&[]);
        f.agent = rules::ClosedList::as_str(Agent::ClaudeCode).to_owned();
        f.transcript = Some(path.to_string_lossy().into_owned());
        f.user_messages = vec![
            format!("{}\n[cut: 50000 more bytes]", &long[..50_000]),
            "Only the hook saw this one.".into(),
        ];
        let back = from_team(for_team(&f, &Redactor::new()).unwrap().as_bytes()).unwrap();
        assert_eq!(
            back.user_messages,
            [long, "Only the hook saw this one.".into()]
        );
    }

    #[test]
    fn a_damaged_file_says_so() {
        assert!(from_team(b"{").unwrap_err().contains("requests file"));
    }
}
