//! The facts of a checkpoint (plan 01, section 6, "What is saved"): item, branch, base commit,
//! changed files, commands with exit codes, the last test result read from its output, files
//! left out, every user message word for word, the agent's last message and last action, and the
//! commands the next agent may run.
//!
//! On one machine the facts hold the conversation's text parts. For a team in `code` or
//! `requests` mode, [`Facts::for_team`] takes out every prompt and answer text before anything is
//! uploaded; in `requests` mode the person's messages go in their own file
//! ([`crate::requests`]).

use crate::capture::CodeFacts;
use crate::tests_run::{TestRun, last_test};
use rules::checkpoint::{CheckpointMode, FACTS_MAX_BYTES};
use rules::session::Agent;
use rules::{ClosedList, Millis};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The facts' format number.
pub const FORMAT: u32 = 1;
/// At most this many commands are kept, newest last.
pub const MAX_COMMANDS: usize = 40;

/// The item a session works on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRef {
    pub id: String,
    /// The issue number, for GitHub items.
    pub number: Option<i64>,
    pub title: Option<String>,
}

/// A command the agent ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRun {
    pub command: String,
    /// The exit code the tool reported; `None` when it didn't say.
    pub exit: Option<i32>,
    /// The output's last lines.
    pub tail: String,
    pub at: Option<String>,
}

/// The agent's last action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastAction {
    pub what: String,
    pub at: Option<String>,
}

/// Everything a checkpoint records besides its files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub format: u32,
    pub session: String,
    pub seq: i64,
    /// The tool, as `rules::session::Agent`'s word.
    pub agent: String,
    pub item: Option<ItemRef>,
    /// `rules::checkpoint::CheckpointMode`'s word.
    pub mode: String,
    /// When it was saved, by this machine's clock.
    pub saved_at: api::Time,
    /// The repository's top folder on this machine.
    pub folder: String,
    pub code: CodeFacts,
    /// The code is the same as this earlier checkpoint's: nothing new to upload.
    pub code_same_as: Option<i64>,
    pub commands: Vec<CommandRun>,
    pub last_test: Option<TestRun>,
    /// Every message from the person, in order, word for word.
    pub user_messages: Vec<String>,
    pub last_agent_message: Option<String>,
    pub last_action: Option<LastAction>,
    /// Shell commands the repository's settings allow (`Bash(…)` rules).
    pub allowed_commands: Vec<String>,
    /// Programs the stopped agent ran without being refused.
    pub programs_ran: Vec<String>,
    /// The tool's own conversation file: a pointer, never copied on one machine.
    pub transcript: Option<String>,
    /// Why there is no conversation, when there isn't one.
    pub conversation_note: Option<String>,
    /// What had to be cut to stay within the limits, said plainly.
    pub missing: Vec<String>,
}

/// What [`build`] reads.
pub struct Inputs<'a> {
    pub session: &'a str,
    pub seq: i64,
    pub agent: Agent,
    pub item: Option<ItemRef>,
    pub mode: CheckpointMode,
    pub now: Millis,
    pub folder: &'a Path,
    pub code: CodeFacts,
    pub code_same_as: Option<i64>,
    /// The tool's conversation file, when the hook gave one.
    pub transcript_path: Option<&'a Path>,
    /// Prompts the hooks recorded, word for word. Used when the conversation can't be read.
    pub hook_prompts: Vec<String>,
}

/// Builds the facts of one checkpoint.
pub fn build(inputs: Inputs<'_>) -> Facts {
    let mut conversation_note = None;
    let transcript = match inputs.transcript_path {
        Some(p) => match crate::transcript::read(inputs.agent, p) {
            Ok(t) => Some(t),
            Err(e) => {
                conversation_note = Some(e);
                None
            }
        },
        None => {
            conversation_note = Some(if inputs.agent == Agent::OpenCode {
                "OpenCode's conversation couldn't be exported".into()
            } else {
                "the tool gave no conversation file".into()
            });
            None
        }
    };
    let t = transcript.unwrap_or_default();
    let ran = t.commands();
    let mut user_messages = t.user_messages();
    // The hooks see every prompt even when the conversation file is late or unknown.
    for p in &inputs.hook_prompts {
        if !user_messages.iter().any(|m| m.trim() == p.trim()) {
            user_messages.push(p.clone());
        }
    }
    let last_test = last_test(ran.iter().map(|r| {
        (
            r.command.as_str(),
            r.exit,
            r.output.as_str(),
            r.at.as_deref(),
        )
    }));
    let mut programs: Vec<String> = ran
        .iter()
        .filter(|r| r.exit.is_some())
        .filter_map(|r| program(&r.command))
        .collect();
    programs.sort();
    programs.dedup();
    let commands = ran
        .iter()
        .map(|r| CommandRun {
            command: r.command.clone(),
            exit: r.exit,
            tail: crate::tests_run::tail(&r.output, 20),
            at: r.at.clone(),
        })
        .collect();
    let mut facts = Facts {
        format: FORMAT,
        session: inputs.session.to_owned(),
        seq: inputs.seq,
        agent: inputs.agent.as_str().to_owned(),
        item: inputs.item,
        mode: inputs.mode.as_str().to_owned(),
        saved_at: inputs.now.into(),
        folder: inputs.folder.to_string_lossy().into_owned(),
        code: inputs.code,
        code_same_as: inputs.code_same_as,
        commands,
        last_test,
        user_messages,
        last_agent_message: t.last_agent_message(),
        last_action: t.last_action().map(|(what, at)| LastAction { what, at }),
        allowed_commands: allowed_commands(inputs.folder),
        programs_ran: programs,
        transcript: inputs
            .transcript_path
            .map(|p| p.to_string_lossy().into_owned()),
        conversation_note,
        missing: Vec::new(),
    };
    facts.fit(FACTS_MAX_BYTES);
    facts
}

/// The program a command runs: the first word of its first part that isn't `cd`, without
/// variable assignments and paths. `cd x && cargo test` runs `cargo`.
fn program(command: &str) -> Option<String> {
    command
        .split(['&', ';', '|'])
        .filter_map(|part| {
            part.split_whitespace()
                .find(|w| !w.contains('=') && *w != "env")
        })
        .find(|w| *w != "cd")
        .map(|first| first.rsplit('/').next().unwrap_or(first))
        .map(|n| n.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_'))
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
}

/// `Bash(…)` rules of the repository's own tool settings (`.claude/settings.json` and
/// `.claude/settings.local.json`).
pub fn allowed_commands(folder: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for f in [".claude/settings.json", ".claude/settings.local.json"] {
        let Ok(text) = std::fs::read_to_string(folder.join(f)) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        for rule in v
            .pointer("/permissions/allow")
            .and_then(|a| a.as_array())
            .into_iter()
            .flatten()
            .filter_map(|r| r.as_str())
        {
            if let Some(inner) = rule.strip_prefix("Bash(").and_then(|r| r.strip_suffix(')')) {
                let inner = inner
                    .trim_end_matches(":*")
                    .trim_end_matches(" *")
                    .to_owned();
                if !out.contains(&inner) {
                    out.push(inner);
                }
            }
        }
    }
    out
}

fn cut(text: &mut String, keep: usize) -> bool {
    if text.len() <= keep {
        return false;
    }
    let mut at = keep;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let dropped = text.len() - at;
    text.truncate(at);
    text.push_str(&format!("\n[cut: {dropped} more bytes]"));
    true
}

impl Facts {
    /// The facts as JSON text.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("facts serialize")
    }

    fn size(&self) -> usize {
        serde_json::to_string(self).map(|s| s.len()).unwrap_or(0)
    }

    /// Cuts the least needed parts until the facts fit in `max` bytes, and says what was cut.
    /// User messages are cut last, because they carry what lives nowhere else.
    pub fn fit(&mut self, max: usize) {
        if self.commands.len() > MAX_COMMANDS {
            let n = self.commands.len() - MAX_COMMANDS;
            self.commands.drain(..n);
            self.missing
                .push(format!("the {n} oldest commands (see the conversation)"));
        }
        if self.size() <= max {
            return;
        }
        for c in &mut self.commands {
            c.tail = crate::tests_run::tail(&c.tail, 3);
        }
        self.missing
            .push("most of each command's output".to_owned());
        if self.size() <= max {
            return;
        }
        if let Some(t) = &mut self.last_test {
            t.tail = crate::tests_run::tail(&t.tail, 10);
        }
        if let Some(m) = &mut self.last_agent_message
            && cut(m, 2000)
        {
            self.missing
                .push("the end of the agent's last message".into());
        }
        while self.size() > max && self.commands.len() > 5 {
            self.commands.remove(0);
        }
        if self.size() <= max {
            return;
        }
        if self.code.changed.len() > 200 {
            let n = self.code.changed.len() - 200;
            self.code.changed.truncate(200);
            self.missing
                .push(format!("{n} more changed files (the bundle has them)"));
        }
        // Last resort: the longest user messages are cut, and that is said.
        while self.size() > max {
            let Some((i, len)) = self
                .user_messages
                .iter()
                .enumerate()
                .map(|(i, m)| (i, m.len()))
                .max_by_key(|(_, l)| *l)
            else {
                break;
            };
            if len < 500 {
                break;
            }
            cut(&mut self.user_messages[i], len / 2);
            let note = "parts of long user messages (the conversation has them)".to_owned();
            if !self.missing.contains(&note) {
                self.missing.push(note);
            }
        }
    }

    /// The facts as they may leave the machine for a team: no prompt or answer text unless the
    /// repository stores conversations, and in every case redacted. A `requests` repository gets
    /// the person's messages in their own file, which only the person and whoever continues the
    /// work read ([`crate::requests`]), not in the facts, which every member reads.
    pub fn for_team(&self, mode: CheckpointMode, redactor: &crate::redact::Redactor) -> Facts {
        let mut f = self.clone();
        f.mode = mode.as_str().to_owned();
        f.folder = String::new();
        f.transcript = None;
        if mode != CheckpointMode::Conversation {
            f.user_messages.clear();
            f.last_agent_message = None;
            for c in &mut f.commands {
                c.tail.clear();
            }
            if let Some(t) = &mut f.last_test {
                t.tail.clear();
            }
            f.missing.push(match mode {
                CheckpointMode::Requests => {
                    "answers and command output: this team stores code and the person's requests"
                        .into()
                }
                _ => "prompts, answers and command output: this team stores code only".into(),
            });
        }
        f.redact(redactor);
        f
    }

    /// Redacts every text of the facts, one at a time. Each struct is taken apart by name with
    /// no `..`, so a new field doesn't compile until it is redacted or left as it is here.
    /// Ids, hashes, numbers and the words of `rules` stay: they are what the code is found by.
    fn redact(&mut self, redactor: &crate::redact::Redactor) {
        let text = |s: &mut String| *s = redactor.redact(s).0;
        let maybe = |s: &mut Option<String>| {
            if let Some(s) = s {
                *s = redactor.redact(s).0;
            }
        };
        let each = |all: &mut Vec<String>| {
            for s in all {
                *s = redactor.redact(s).0;
            }
        };
        let Facts {
            format: _,
            session: _,
            seq: _,
            agent: _,
            item,
            mode: _,
            saved_at: _,
            folder,
            code,
            code_same_as: _,
            commands,
            last_test,
            user_messages,
            last_agent_message,
            last_action,
            allowed_commands,
            programs_ran,
            transcript,
            conversation_note,
            missing,
        } = self;
        if let Some(ItemRef {
            id: _,
            number: _,
            title,
        }) = item
        {
            maybe(title);
        }
        text(folder);
        let CodeFacts {
            base: _,
            branch,
            tree: _,
            commit: _,
            prerequisites: _,
            unpushed,
            changed,
            left_out,
            bundle_bytes: _,
            bundle_sha256: _,
            over_limit: _,
        } = code;
        maybe(branch);
        each(unpushed);
        for crate::capture::Changed {
            status: _,
            path,
            added: _,
            removed: _,
        } in changed
        {
            text(path);
        }
        for crate::capture::LeftOut { path, why } in left_out {
            text(path);
            text(why);
        }
        for CommandRun {
            command,
            exit: _,
            tail,
            at,
        } in commands
        {
            text(command);
            text(tail);
            maybe(at);
        }
        if let Some(TestRun {
            command,
            verdict: _,
            exit: _,
            failing,
            summary,
            tail,
            at,
        }) = last_test
        {
            text(command);
            each(failing);
            each(summary);
            text(tail);
            maybe(at);
        }
        each(user_messages);
        maybe(last_agent_message);
        if let Some(LastAction { what, at }) = last_action {
            text(what);
            maybe(at);
        }
        each(allowed_commands);
        each(programs_ran);
        maybe(transcript);
        maybe(conversation_note);
        each(missing);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn code() -> CodeFacts {
        CodeFacts {
            base: Some("abc".into()),
            branch: Some("main".into()),
            tree: "t".into(),
            commit: "c".into(),
            prerequisites: vec![],
            unpushed: vec![],
            changed: vec![],
            left_out: vec![],
            bundle_bytes: 1,
            bundle_sha256: "s".into(),
            over_limit: false,
        }
    }

    pub(crate) fn facts() -> Facts {
        build(Inputs {
            session: "s1",
            seq: 1,
            agent: Agent::ClaudeCode,
            item: None,
            mode: CheckpointMode::Code,
            now: Millis(5),
            folder: Path::new("/nowhere"),
            code: code(),
            code_same_as: None,
            transcript_path: None,
            hook_prompts: vec!["Do the thing.".into(), "And keep stdout JSON only.".into()],
        })
    }

    #[test]
    fn hook_prompts_carry_every_user_message_without_a_conversation() {
        let f = facts();
        assert_eq!(
            f.user_messages,
            ["Do the thing.", "And keep stdout JSON only."]
        );
        assert_eq!(
            f.conversation_note.as_deref(),
            Some("the tool gave no conversation file")
        );
    }

    #[test]
    fn facts_fit_their_limit_and_say_what_was_cut() {
        let mut f = facts();
        for i in 0..100 {
            f.commands.push(CommandRun {
                command: format!("echo {i}"),
                exit: Some(0),
                tail: "x\n".repeat(1000),
                at: None,
            });
        }
        f.user_messages.push("y".repeat(100_000));
        f.fit(FACTS_MAX_BYTES);
        assert!(f.size() <= FACTS_MAX_BYTES);
        assert!(!f.missing.is_empty());
        assert_eq!(f.user_messages[0], "Do the thing.", "short ones stay whole");
    }

    #[test]
    fn a_code_only_team_gets_no_prompt_text() {
        let f = facts();
        let team = f.for_team(CheckpointMode::Code, &crate::redact::Redactor::new());
        assert!(team.user_messages.is_empty());
        assert!(team.folder.is_empty());
        let conv = f.for_team(
            CheckpointMode::Conversation,
            &crate::redact::Redactor::new(),
        );
        assert_eq!(conv.user_messages.len(), 2);
        // The requests travel in their own file, which only the person and whoever continues
        // the work read; the facts, which any member reads, keep none.
        let asked = f.for_team(CheckpointMode::Requests, &crate::redact::Redactor::new());
        assert!(asked.user_messages.is_empty());
        assert!(asked.last_agent_message.is_none());
        assert!(asked.missing.iter().any(|m| m.contains("requests")));
    }

    /// The server takes the conversation's text out of the facts for a reader who may not read
    /// the conversation (`api::facts::without_conversation`). It must take out exactly what a
    /// `code` team's facts never hold: a text part added to the facts must be named in both.
    #[test]
    fn the_server_takes_out_what_a_code_team_never_gets() {
        let mut f = facts();
        f.last_agent_message = Some("Done; the tests pass.".into());
        f.commands.push(CommandRun {
            command: "cargo test".into(),
            exit: Some(0),
            tail: "test result: ok".into(),
            at: None,
        });
        f.last_test = crate::tests_run::last_test(
            [("cargo test", Some(0), "test result: ok. 1 passed", None)].into_iter(),
        );
        assert!(f.last_test.is_some());
        let r = crate::redact::Redactor::new();
        let text = |mode| {
            let mut v = serde_json::to_value(f.for_team(mode, &r)).unwrap();
            let o = v.as_object_mut().unwrap();
            o.remove("mode");
            o.remove("missing");
            v
        };
        let mut hidden = text(CheckpointMode::Conversation);
        assert_ne!(hidden, text(CheckpointMode::Code));
        api::facts::without_conversation(&mut hidden);
        assert_eq!(hidden, text(CheckpointMode::Code));
        assert_eq!(hidden, text(CheckpointMode::Requests));
    }

    /// The facts were redacted as JSON text and read back; when the text no longer read (a
    /// `.env` value that is also a field's name), they were sent as they were.
    #[test]
    fn a_value_that_is_also_a_field_name_doesnt_send_the_facts_as_they_were() {
        let mut f = facts();
        let (_, token) = crate::redact::fake::secrets().remove(0);
        f.user_messages.push(format!("Use {token} for the API."));
        let mut r = crate::redact::Redactor::new();
        r.add_value("commands", "value from .env");
        r.add_value("passed", "value from .env");
        let sent = serde_json::to_string(&f.for_team(CheckpointMode::Conversation, &r)).unwrap();
        assert!(!sent.contains(&token), "{sent}");
    }

    /// In JSON text a line break is `\n`, a quote `\"` and a backslash `\\`: a secret after one
    /// wasn't found. Each text is redacted as it is, before it is written as JSON.
    #[test]
    fn a_secret_beside_a_line_break_a_quote_or_a_backslash_is_replaced() {
        let mut f = facts();
        let (_, token) = crate::redact::fake::secrets().remove(0);
        let value = crate::redact::fake::env_value();
        f.user_messages.push(format!("The token is\n{token}"));
        f.last_agent_message = Some(format!("I set password = \"{value}-pw\" in the file."));
        f.commands.push(CommandRun {
            command: r"type C:\Users\someone\notes.txt".into(),
            exit: Some(0),
            tail: format!("a \"quoted\" line\tthen\t{token}"),
            at: None,
        });
        let mut r = crate::redact::Redactor::new();
        r.set_home(r"C:\Users\someone");
        r.add_value(&format!("{value}\"quoted\\"), "value from .env");
        f.user_messages
            .push(format!("And {value}\"quoted\\ is the other one."));
        let team = f.for_team(CheckpointMode::Conversation, &r);
        let sent = serde_json::to_string(&team).unwrap();
        assert!(!sent.contains(&token), "{sent}");
        assert!(!sent.contains(&value), "{sent}");
        assert!(!sent.contains("someone"), "{sent}");
        assert_eq!(team.commands.last().unwrap().command, r"type ~\notes.txt");
        // What isn't a secret stays word for word.
        assert_eq!(team.user_messages[0], f.user_messages[0]);
        assert_eq!(team.code, f.code);
    }

    #[test]
    fn programs_are_first_words() {
        assert_eq!(program("cargo test -p x").as_deref(), Some("cargo"));
        assert_eq!(
            program("RUST_LOG=1 /usr/bin/git status").as_deref(),
            Some("git")
        );
        assert_eq!(program("cd x && ls").as_deref(), Some("ls"));
    }
}
