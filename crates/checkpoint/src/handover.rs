//! The handover the next agent reads (plan 01, 3.7; the takeover test, which scored 7 of 7 with
//! this format with three different agents).
//!
//! Three files go into `<folder>/.rondun/handoff/`, which is added to the repository's
//! `info/exclude` so `git status` doesn't show it:
//!
//! - `summary.md`: the item, the stopped agent, base commit, changed files, files left out, what
//!   changed after the checkpoint, the last test result read from its output, **every message
//!   from the person, word for word**, the agent's last message and its last action, and the
//!   commands allowed;
//! - `commands.md`: every command with its result;
//! - `conversation.md`: the whole conversation, filtered and redacted;
//! - `plan.md`, when the stopped session had a plan (`crate::session_plan`): its first part is
//!   also in `summary.md`, right after the task, because in "code only" mode the person's
//!   messages aren't there and the plan is the first thing the new agent reads about the task.
//!
//! Everything is redacted first, even on one machine: another tool may belong to another company.
//! The prompt asks the new agent to restate the goal, what is done, what failed and what is next,
//! and to run the tests, in `restated.md`, before it edits anything else. When there is a plan, it
//! restates which steps of it are left too ([`parse_restated`]).

use crate::capture::Changed;
use crate::facts::Facts;
use crate::redact::Redactor;
use crate::tests_run::Verdict;
use crate::transcript::{Entry, Transcript};
use rules::ClosedList;
use rules::session::Agent;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The handover's folder inside the work folder.
pub const DIR: &str = ".rondun/handoff";
/// The folder of a review inside the work folder: the same files as a handover, for an agent
/// that only reads ([`review_prompt`]). Never the handover's folder, so a review leaves a
/// handover alone.
pub const REVIEW_DIR: &str = ".rondun/review";
/// The file the new agent writes before it edits.
pub const RESTATED: &str = "restated.md";
/// The environment variable that carries the takeover's id to the new session's start hook.
pub const TAKEOVER_VAR: &str = "RONDUN_TAKEOVER";

/// The handover's files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handover {
    pub summary: String,
    pub commands: String,
    pub conversation: String,
    /// The stopped session's `plan.md`, redacted.
    pub plan: Option<String>,
    /// What to tell the new agent first.
    pub prompt: String,
}

/// What a takeover adds to the handover.
pub struct Context<'a> {
    /// The facts of the checkpoint it continues from.
    pub facts: &'a Facts,
    /// The conversation, if it could be read.
    pub conversation: Result<Transcript, String>,
    /// What changed in the folder after the checkpoint; `None` in a new worktree.
    pub drift: Option<Vec<Changed>>,
    /// Where the new agent works.
    pub folder: &'a Path,
    /// The checkpoint's `plan.md`, if it has one.
    pub plan: Option<&'a str>,
    /// Where the live plan file is. From the folder (e.g.
    /// `.rondun/files/<project>/personal/plans/...md`): the continuing agent reads it and checks
    /// off `[x]` steps in place. A full path: it is in another project, whose files an agent of
    /// this repository may read at most.
    pub live_plan_path: Option<&'a str>,
}

/// Whether the live plan is another project's ([`Context::live_plan_path`]).
fn is_elsewhere(live_plan_path: &str) -> bool {
    Path::new(live_plan_path).is_absolute()
}

/// The handover's copy of the stopped session's plan.
pub const PLAN_FILE: &str = crate::shelf::PLAN_FILE;
/// How much of the plan the summary shows: lines, and bytes.
pub const PLAN_SUMMARY_LINES: usize = 150;
pub const PLAN_SUMMARY_BYTES: usize = 12 * 1024;

/// The plan's first [`PLAN_SUMMARY_LINES`] lines or [`PLAN_SUMMARY_BYTES`], whichever is less,
/// without its own `# Plan` title; and whether it was cut.
fn plan_summary(plan: &str) -> (String, bool) {
    let body = plan
        .strip_prefix("# Plan\n")
        .unwrap_or(plan)
        .trim_start_matches('\n');
    let mut out = String::new();
    let mut cut = false;
    for (i, line) in body.lines().enumerate() {
        if i == PLAN_SUMMARY_LINES || out.len() + line.len() + 1 > PLAN_SUMMARY_BYTES {
            cut = true;
            break;
        }
        // Its headings sit one level under the summary's own.
        if line.starts_with('#') {
            out.push('#');
        }
        out.push_str(line);
        out.push('\n');
    }
    (out, cut)
}

fn agent_label(word: &str) -> &'static str {
    Agent::parse(word)
        .map(|a| a.label())
        .unwrap_or("Another agent")
}

fn fence(text: &str) -> String {
    let mut f = "```".to_owned();
    while text.contains(&f) {
        f.push('`');
    }
    format!("{f}\n{}\n{f}\n", text.trim_end())
}

/// Builds the handover. Every file is redacted; if the redactor fails on the conversation, no
/// conversation goes along, and the summary says so.
pub fn build(cx: &Context<'_>, redactor: &Redactor) -> Handover {
    let f = cx.facts;
    let tool = agent_label(&f.agent);
    let mut s = String::new();
    s.push_str("# Checkpoint\n\n");
    if let Some(item) = &f.item {
        let num = item.number.map(|n| format!("#{n} ")).unwrap_or_default();
        let _ = writeln!(
            s,
            "**Item:** {num}{}\n",
            item.title.as_deref().unwrap_or(&item.id)
        );
    }
    if let Some(first) = f.user_messages.first() {
        let _ = writeln!(s, "**Task, as the person first asked:** {first}\n");
    }
    if let Some(live_plan) = cx.live_plan_path.filter(|p| !p.trim().is_empty()) {
        let what = if is_elsewhere(live_plan) {
            "in another project: read it, don't change it"
        } else {
            "mark steps `[x]` here"
        };
        let _ = writeln!(s, "**Live plan file ({what}):** `{live_plan}`\n");
    }
    if let Some(plan) = cx.plan.filter(|p| !p.trim().is_empty()) {
        let (part, cut) = plan_summary(plan);
        s.push_str("## Plan of the stopped agent\n\n");
        s.push_str(part.trim_end());
        s.push_str("\n\n");
        if cut {
            let _ = writeln!(s, "The rest is in {PLAN_FILE}, beside this file.\n");
        }
    }
    let _ = writeln!(
        s,
        "**Stopped agent:** {tool}, checkpoint {} of its session. Nothing was committed by rondun.\n",
        f.seq
    );
    let _ = writeln!(
        s,
        "**Branch:** {}  \n**Base commit:** {}\n",
        f.code.branch.as_deref().unwrap_or("(detached)"),
        f.code.base.as_deref().unwrap_or("(none yet)")
    );
    if !f.code.unpushed.is_empty() {
        s.push_str("**Commits not on the remote:**\n");
        s.push_str(&fence(&f.code.unpushed.join("\n")));
        s.push('\n');
    }
    s.push_str("**Files changed and not committed, at the checkpoint:**\n");
    if f.code.changed.is_empty() {
        s.push_str("none\n\n");
    } else {
        let list: Vec<String> = f
            .code
            .changed
            .iter()
            .map(|c| format!("{} {}", c.status, c.path))
            .collect();
        s.push_str(&fence(&list.join("\n")));
        s.push('\n');
    }
    if !f.code.left_out.is_empty() {
        s.push_str(
            "**Left out of the saved code** (not copied; ask the person if you need them):\n",
        );
        for l in &f.code.left_out {
            let _ = writeln!(s, "- `{}`: {}", l.path, l.why);
        }
        s.push('\n');
    }
    match &cx.drift {
        Some(d) if !d.is_empty() => {
            s.push_str("**Changed in the folder after the checkpoint** (the agent may have been stopped in the middle of these; check each one):\n");
            let list: Vec<String> = d.iter().map(|c| format!("{} {}", c.status, c.path)).collect();
            s.push_str(&fence(&list.join("\n")));
            s.push('\n');
        }
        Some(_) => s.push_str("**The folder is as it was at the checkpoint.**\n\n"),
        None => s.push_str(
            "**This is a new git worktree made from the checkpoint.** Build folders were not copied: the first build is from scratch.\n\n",
        ),
    }
    match &f.last_test {
        Some(t) => {
            let verdict = match t.verdict {
                Verdict::Passed => "passed",
                Verdict::Failed => "FAILED",
                Verdict::Unknown => "not known from the output",
            };
            let exit = t
                .exit
                .map(|e| format!(", exit code {e}"))
                .unwrap_or_default();
            let _ = writeln!(
                s,
                "**Last test command:** `{}`  \n**Result, read from its output:** {verdict}{exit}",
                t.command
            );
            if !t.failing.is_empty() {
                let _ = writeln!(s, "Failing tests: {}", t.failing.join(", "));
            }
            s.push('\n');
            s.push_str(&fence(&t.tail));
            s.push('\n');
        }
        None => s.push_str("**Last test command:** none seen.\n\n"),
    }
    s.push_str("**Every message from the person, in order, word for word:**\n\n");
    if f.user_messages.is_empty() {
        s.push_str("(none recorded)\n\n");
    }
    for (i, m) in f.user_messages.iter().enumerate() {
        let _ = writeln!(s, "{}. {}\n", i + 1, m.trim());
    }
    if let Some(m) = f.user_messages.last() {
        let _ = writeln!(s, "**Last message from the person:** {}\n", m.trim());
    }
    if let Some(m) = &f.last_agent_message {
        let _ = writeln!(s, "**Last message from the agent:** {}\n", m.trim());
    }
    if let Some(a) = &f.last_action {
        let _ = writeln!(
            s,
            "**Last action of the agent:** {}{}\n",
            a.what,
            a.at.as_deref()
                .map(|t| format!(" (at {t})"))
                .unwrap_or_default()
        );
    }
    s.push_str("**Commands you may run:**\n");
    if f.allowed_commands.is_empty() && f.programs_ran.is_empty() {
        s.push_str("Not known. Ask before running anything beyond reading files and the tests.\n");
    }
    if !f.allowed_commands.is_empty() {
        let _ = writeln!(
            s,
            "- Allowed by the repository's settings: {}",
            f.allowed_commands
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !f.programs_ran.is_empty() {
        let _ = writeln!(
            s,
            "- The stopped agent ran these without being refused: {}",
            f.programs_ran
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    s.push('\n');
    let mut conversation =
        String::from("# Conversation with the stopped agent (person, agent and tool messages)\n\n");
    match &cx.conversation {
        Ok(t) => {
            for e in &t.entries {
                match e {
                    Entry::User { text, .. } => {
                        let _ = writeln!(conversation, "## Person\n\n{text}\n");
                    }
                    Entry::Agent { text, .. } => {
                        let _ = writeln!(conversation, "## {tool}\n\n{text}\n");
                    }
                    Entry::Call { name, input, .. } => {
                        // Each text of the arguments is redacted as it is: written as JSON, a
                        // secret after a line break or inside quotes isn't found.
                        let mut input = input.clone();
                        redactor.redact_json(&mut input);
                        let pretty = serde_json::to_string_pretty(&input).unwrap_or_default();
                        let _ = writeln!(conversation, "### Tool: {name}\n\n{}", fence(&pretty));
                    }
                    Entry::Result { text, failed, .. } => {
                        let _ = writeln!(
                            conversation,
                            "### Result{}\n\n{}",
                            if *failed { " (error)" } else { "" },
                            fence(text)
                        );
                    }
                }
            }
        }
        Err(why) => {
            let _ = writeln!(conversation, "Not available: {why}.");
        }
    }
    let conversation = match redactor.redact_checked(&conversation) {
        Ok(c) => c,
        Err(why) => {
            s.push_str(&format!(
                "**No conversation file:** redaction failed ({why}), so it was not written.\n\n"
            ));
            "# Conversation\n\nNot written: redaction failed.\n".to_owned()
        }
    };
    if let Some(note) = &f.conversation_note {
        let _ = writeln!(s, "**Conversation:** {note}.\n");
    }
    if !f.missing.is_empty() {
        let _ = writeln!(s, "**Cut to fit:** {}.\n", f.missing.join("; "));
    }

    let mut commands = String::from("# Commands run, oldest first\n\n");
    for c in &f.commands {
        let result = match c.exit {
            Some(0) => "exit 0".to_owned(),
            Some(n) => format!("exit {n}"),
            None => "exit code not known".to_owned(),
        };
        let _ = writeln!(commands, "## `{}`\n\nResult: {result}\n", c.command);
        if !c.tail.is_empty() {
            commands.push_str(&fence(&c.tail));
            commands.push('\n');
        }
    }

    let (summary, _) = redactor.redact(&s);
    let (commands, _) = redactor.redact(&commands);
    let plan = cx
        .plan
        .filter(|p| !p.trim().is_empty())
        .map(|p| redactor.redact(p).0);
    let has_plan = plan.is_some();
    Handover {
        prompt: prompt(tool, cx.drift.is_none(), cx.live_plan_path, has_plan),
        summary,
        commands,
        conversation,
        plan,
    }
}

/// The first message for the new agent: concise, direct, and pointing to the handover summary
/// and live plan file so the new provider picks up immediately.
pub fn prompt(
    old_tool: &str,
    new_worktree: bool,
    live_plan_path: Option<&str>,
    has_snapshot_plan: bool,
) -> String {
    let place = if new_worktree {
        "This is a new git worktree made from its last checkpoint; its uncommitted changes are in the working tree."
    } else {
        "You are continuing in the same folder with its current files and uncommitted changes intact."
    };
    let plan_note = if let Some(path) = live_plan_path.filter(|p| !p.trim().is_empty()) {
        if is_elsewhere(path) {
            format!(
                " The live plan is at `{path}`, in another project — read it, and don't change it."
            )
        } else {
            format!(
                " The live plan is at `{path}` — read it and mark steps `[x]` there as you finish them."
            )
        }
    } else if has_snapshot_plan {
        format!(" Read `{DIR}/{PLAN_FILE}` for the plan.")
    } else {
        String::new()
    };
    format!(
        "Continue this work from {old_tool}. {place}\n\n\
Read `{DIR}/summary.md` first (details in `commands.md` and `conversation.md`).{plan_note}\n\n\
Pick up where {old_tool} left off. Don't commit or push unless the person's messages ask to."
    )
}

/// What a reviewer is told first: read the summary, the plan and the changed files, edit
/// nothing, and write what it finds as the project file `file` (`rules::project_file::review_path`).
/// The words are `rules::attention::review_brief`'s. `read_only`: the reviewer was started in a
/// mode that cannot edit (`crate::launch::read_only`).
pub fn review_prompt(
    title: &str,
    old_tool: &str,
    live_plan_path: Option<&str>,
    has_snapshot_plan: bool,
    file: &str,
    read_only: bool,
) -> String {
    use rules::attention::{ReviewBrief, ReviewPlan, review_brief};
    let summary = format!("{REVIEW_DIR}/summary.md");
    let copy = format!("{REVIEW_DIR}/{PLAN_FILE}");
    let plan = match live_plan_path.filter(|p| !p.trim().is_empty()) {
        Some(p) => ReviewPlan::Live(p),
        None if has_snapshot_plan => ReviewPlan::Copy(&copy),
        None => ReviewPlan::None,
    };
    review_brief(&ReviewBrief {
        title,
        own: old_tool,
        summary: &summary,
        plan,
        file,
        read_only,
        save: api::mcp::instructions::SAVE,
    })
}

/// What the edit hook says while the new session hasn't restated the work.
pub fn confirm_hint() -> String {
    format!(
        "You are continuing another agent's work. Before editing, read `{DIR}/summary.md`, run the tests, and write `{DIR}/{RESTATED}` with the headings `## Goal`, `## Done`, `## Failed`, `## Next` and `## Tests`, and `## Plan` when `{DIR}/{PLAN_FILE}` is there. Then try the edit again."
    )
}

/// Whether a repository path (with `/`) is the restatement file, which the new agent may write
/// while its other edits wait.
pub fn is_restatement(repo_path: &str) -> bool {
    repo_path.trim_start_matches("./") == format!("{DIR}/{RESTATED}")
}

/// What the new agent restated: the parts of `api::requests::TakeoverConfirm`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restated {
    pub goal: String,
    pub done: String,
    pub failed: String,
    pub next: String,
    pub test_result: String,
    /// Which steps of the stopped agent's plan are left. `None`: no Plan part.
    pub plan: Option<String>,
}

/// The sentence a restatement without its Plan part gets, when the handover had a plan.
pub const PLAN_MISSING: &str = "Restate the plan too: which steps are left.";

/// Whether the handover in `folder` has the stopped agent's plan, so its restatement needs a
/// Plan part.
pub fn has_plan(folder: &Path) -> bool {
    folder.join(DIR).join(PLAN_FILE).is_file()
}

/// Reads `restated.md`. Goal, done, next and tests must each say something; failed may say
/// "nothing"; plan must say something when the handover has a `plan.md`. The error names what
/// is missing.
pub fn read_restated(folder: &Path) -> Result<Restated, String> {
    let path = folder.join(DIR).join(RESTATED);
    let text = std::fs::read_to_string(&path)
        .map_err(|_| format!("`{DIR}/{RESTATED}` is not there yet"))?;
    parse_restated(&text, has_plan(folder))
}

/// Parses the restatement's headings. `plan_expected`: the handover had a plan, so an empty or
/// missing Plan part is refused.
pub fn parse_restated(text: &str, plan_expected: bool) -> Result<Restated, String> {
    let mut parts: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if let Some(h) = line.trim_start().strip_prefix('#') {
            let h = h.trim_start_matches('#').trim().to_ascii_lowercase();
            parts.push((h, String::new()));
        } else if let Some((_, body)) = parts.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    let get = |names: &[&str]| -> String {
        parts
            .iter()
            .filter(|(h, _)| names.iter().any(|n| h.starts_with(n)))
            .map(|(_, b)| b.trim().to_owned())
            .find(|b| !b.is_empty())
            .unwrap_or_default()
    };
    let r = Restated {
        goal: get(&["goal"]),
        done: get(&["done"]),
        failed: get(&["failed", "what failed"]),
        next: get(&["next", "what is next"]),
        test_result: get(&["tests", "test"]),
        plan: Some(get(&["plan"])).filter(|p| !p.is_empty()),
    };
    let missing: Vec<&str> = [
        ("Goal", &r.goal),
        ("Done", &r.done),
        ("Next", &r.next),
        ("Tests", &r.test_result),
    ]
    .iter()
    .filter(|(_, v)| v.is_empty())
    .map(|(n, _)| *n)
    .collect();
    if missing.is_empty() && plan_expected && r.plan.is_none() {
        Err(PLAN_MISSING.to_owned())
    } else if missing.is_empty() {
        Ok(r)
    } else {
        Err(format!(
            "`{RESTATED}` has nothing under: {}",
            missing.join(", ")
        ))
    }
}

/// Writes the handover into `<top>/.rondun/handoff/`, whole: a new folder, then a rename.
/// The folder is added to the repository's `info/exclude`. Returns the folder.
pub fn write(top: &Path, h: &Handover) -> std::io::Result<PathBuf> {
    write_in(top, DIR, h)
}

/// Writes a review into `<top>/.rondun/review/` ([`REVIEW_DIR`]), the way [`write`] writes a
/// handover. `.rondun/handoff/` is left alone.
pub fn write_review(top: &Path, h: &Handover) -> std::io::Result<PathBuf> {
    write_in(top, REVIEW_DIR, h)
}

fn write_in(top: &Path, folder: &str, h: &Handover) -> std::io::Result<PathBuf> {
    let dir = top.join(folder);
    let parent = dir.parent().expect("the folder has a parent");
    let name = dir
        .file_name()
        .expect("the folder has a name")
        .to_string_lossy()
        .into_owned();
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!("{name}.tmp-{}", std::process::id()));
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;
    for (name, text) in [
        ("summary.md", &h.summary),
        ("commands.md", &h.commands),
        ("conversation.md", &h.conversation),
        ("prompt.txt", &h.prompt),
    ] {
        std::fs::write(tmp.join(name), text)?;
    }
    if let Some(plan) = &h.plan {
        std::fs::write(tmp.join(PLAN_FILE), plan)?;
    }
    let old = parent.join(format!("{name}.old-{}", std::process::id()));
    if dir.exists() {
        std::fs::rename(&dir, &old)?;
    }
    std::fs::rename(&tmp, &dir)?;
    if old.exists() {
        std::fs::remove_dir_all(&old)?;
    }
    exclude(top)?;
    Ok(dir)
}

/// Adds `/.rondun/` to the repository's `info/exclude` once, so the handover never shows
/// in `git status` and is never captured.
fn exclude(top: &Path) -> std::io::Result<()> {
    let Ok(repo) = crate::git::Repo::discover(top) else {
        return Ok(());
    };
    let file = repo.common_dir.join("info").join("exclude");
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    const LINE: &str = "/.rondun/";
    if text.lines().any(|l| l.trim() == LINE) {
        return Ok(());
    }
    std::fs::create_dir_all(file.parent().expect("info folder"))?;
    let mut new = text;
    if !new.is_empty() && !new.ends_with('\n') {
        new.push('\n');
    }
    new.push_str("# rondun's handover for the next agent\n");
    new.push_str(LINE);
    new.push('\n');
    let tmp = file.with_extension("rondun.tmp");
    std::fs::write(&tmp, new)?;
    std::fs::rename(&tmp, &file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{Facts, LastAction};
    use crate::redact::fake;
    use crate::tests_run::TestRun;

    fn facts() -> Facts {
        Facts {
            format: 1,
            session: "s".into(),
            seq: 3,
            agent: "claude-code".into(),
            item: None,
            mode: "code".into(),
            saved_at: api::Time(1),
            folder: "/w".into(),
            code: crate::facts::tests::code(),
            code_same_as: None,
            commands: vec![],
            last_test: Some(TestRun {
                command: "cargo test | grep test".into(),
                verdict: Verdict::Failed,
                exit: Some(0),
                failing: vec!["stats::empty_book".into()],
                summary: vec![],
                tail: "test stats::empty_book ... FAILED".into(),
                at: None,
            }),
            user_messages: vec![
                "Add an `mdbook stats` command.".into(),
                "Nested chapters print with two spaces of indent per level.".into(),
            ],
            last_agent_message: Some("Starting with item 1.".into()),
            last_action: Some(LastAction {
                what: "Edit: src/cmd/stats.rs".into(),
                at: Some("20:31".into()),
            }),
            allowed_commands: vec!["cargo".into()],
            programs_ran: vec!["cargo".into(), "git".into()],
            transcript: None,
            conversation_note: None,
            missing: vec![],
        }
    }

    #[test]
    fn the_summary_carries_every_user_message_and_the_test_verdict() {
        let f = facts();
        let h = build(
            &Context {
                facts: &f,
                conversation: Err("not read".into()),
                drift: Some(vec![Changed {
                    status: "M".into(),
                    path: "src/cmd/stats.rs".into(),
                    added: None,
                    removed: None,
                }]),
                folder: Path::new("/w"),
                plan: None,
                live_plan_path: None,
            },
            &Redactor::new(),
        );
        for m in &f.user_messages {
            assert!(h.summary.contains(m.as_str()), "{m}");
        }
        assert!(h.summary.contains("FAILED, exit code 0"));
        assert!(h.summary.contains("stats::empty_book"));
        assert!(h.summary.contains("after the checkpoint"));
        assert!(h.summary.contains("Edit: src/cmd/stats.rs (at 20:31)"));
        assert!(h.summary.contains("`cargo`"));
        assert!(h.prompt.contains("Continue this work from Claude Code."));
        assert!(h.prompt.contains("same folder"));
        assert!(!h.prompt.contains("restated.md"));
        assert!(h.conversation.contains("Not available: not read."));
    }

    #[test]
    fn no_fake_secret_reaches_a_handover_file() {
        let mut f = facts();
        let secrets = fake::cases();
        for (_, s, _) in &secrets {
            f.user_messages.push(format!("use {s} here"));
        }
        let mut t = Transcript::default();
        for (_, s, _) in &secrets {
            t.entries.push(Entry::User {
                text: format!("key {s}"),
                at: None,
            });
            t.entries.push(Entry::Call {
                id: "x".into(),
                name: "Bash".into(),
                input: serde_json::json!({ "command": format!("echo \"a\"\n{s}") }),
                at: None,
            });
            t.entries.push(Entry::Result {
                id: "x".into(),
                text: format!("printed {s}"),
                failed: false,
                at: None,
            });
        }
        let h = build(
            &Context {
                facts: &f,
                conversation: Ok(t),
                drift: None,
                folder: Path::new("/w"),
                plan: None,
                live_plan_path: None,
            },
            &Redactor::new(),
        );
        for (kind, _, core) in &secrets {
            for (name, text) in [
                ("summary", &h.summary),
                ("conversation", &h.conversation),
                ("commands", &h.commands),
            ] {
                assert!(!text.contains(core.as_str()), "{kind} in {name}");
            }
        }
    }

    #[test]
    fn the_restatement_needs_goal_done_next_and_tests() {
        let ok = "## Goal\nStats.\n## Done\nCounting.\n## Failed\nnothing\n## Next\nIndent.\n## Tests\n3 failed: a, b, c\n";
        let r = parse_restated(ok, false).unwrap();
        assert_eq!(r.next, "Indent.");
        assert_eq!(r.test_result, "3 failed: a, b, c");
        let err = parse_restated("## Goal\nStats.\n## Next\n\n", false).unwrap_err();
        assert!(err.contains("Done, Next, Tests"), "{err}");
        assert!(is_restatement(".rondun/handoff/restated.md"));
        assert!(!is_restatement("src/restated.md"));
    }

    #[test]
    fn the_handover_shows_the_plan_before_the_stopped_agent() {
        let t = crate::testutil::TempDir::new("handover-plan");
        let work = crate::testutil::clone_with_work(t.path());
        let plan = "# Plan\n\nSession s1, Claude Code. Last changed 2026-12-13 15:02 UTC.\n\n## Plan (approved by the person)\n\nWrite the CSV writer.\n\n## Steps\n\n- [x] Read the exporter\n- [ ] Add tests\n";
        let mut f = facts();
        let build_with = |f: &Facts, plan: Option<&str>, live_plan_path: Option<&str>| {
            build(
                &Context {
                    facts: f,
                    conversation: Err("not read".into()),
                    drift: Some(Vec::new()),
                    folder: &work,
                    plan,
                    live_plan_path,
                },
                &Redactor::new(),
            )
        };
        let h = build_with(
            &f,
            Some(plan),
            Some(".rondun/files/shop/personal/plans/csv.md"),
        );
        let at = |needle: &str| {
            h.summary
                .find(needle)
                .unwrap_or_else(|| panic!("{needle} not in the summary"))
        };
        assert!(at("**Task, as the person first asked:**") < at("## Plan of the stopped agent"));
        assert!(at("## Plan of the stopped agent") < at("**Stopped agent:**"));
        assert!(
            h.summary
                .contains(".rondun/files/shop/personal/plans/csv.md")
        );
        assert!(
            h.summary
                .contains("### Plan (approved by the person)\n\nWrite the CSV writer.")
        );
        assert!(h.summary.contains("- [ ] Add tests"));
        assert!(!h.summary.contains("The rest is in plan.md"));
        assert!(
            h.prompt
                .contains("The live plan is at `.rondun/files/shop/personal/plans/csv.md`")
        );
        assert!(h.prompt.contains("mark steps `[x]` there"));
        assert!(h.summary.contains("(mark steps `[x]` here)"));
        let dir = write(&work, &h).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(PLAN_FILE)).unwrap(), plan);
        assert!(has_plan(&work));

        // One of another project is named too, and isn't the next agent's to change.
        let other = t.path().join("projects/style/personal/plans/look.md");
        let other = other.to_string_lossy();
        let h = build_with(&f, Some(plan), Some(&other));
        for text in [&h.prompt, &h.summary] {
            assert!(text.contains(&*other), "{text}");
            assert!(text.contains("in another project"), "{text}");
            assert!(!text.contains("mark steps"), "{text}");
        }

        // Without a live mirror path, prompt falls back to `.rondun/handoff/plan.md`.
        let h_snap = build_with(&f, Some(plan), None);
        assert!(
            h_snap
                .prompt
                .contains("Read `.rondun/handoff/plan.md` for the plan.")
        );

        // In "code only" mode the person's messages aren't there: the plan comes first.
        f.user_messages.clear();
        let h = build_with(&f, Some(plan), None);
        assert!(
            h.summary.find("## Plan of the stopped agent") < h.summary.find("**Stopped agent:**")
        );

        // A long plan: its first 150 lines, and where the rest is.
        let long: String = (0..400).map(|i| format!("- [ ] step {i}\n")).collect();
        let h = build_with(&f, Some(&long), None);
        assert!(h.summary.contains("- [ ] step 149\n"));
        assert!(!h.summary.contains("- [ ] step 150\n"));
        assert!(
            h.summary
                .contains("The rest is in plan.md, beside this file.")
        );
        assert_eq!(h.plan.as_deref(), Some(long.as_str()));

        // No plan: no part, no file.
        let h = build_with(&f, None, None);
        assert!(!h.summary.contains("Plan of the stopped agent"));
        assert_eq!(h.plan, None);
        write(&work, &h).unwrap();
        assert!(!has_plan(&work));
    }

    #[test]
    fn a_restatement_without_a_plan_part_is_refused_when_the_handover_had_a_plan() {
        let t = crate::testutil::TempDir::new("restate-plan");
        let work = crate::testutil::clone_with_work(t.path());
        let h = Handover {
            summary: "s".into(),
            commands: "c".into(),
            conversation: "v".into(),
            plan: Some("# Plan\n\n- [ ] Add tests\n".into()),
            prompt: "p".into(),
        };
        let dir = write(&work, &h).unwrap();
        let without = "## Goal\nStats.\n## Done\nCounting.\n## Failed\nnothing\n## Next\nIndent.\n## Tests\n3 failed\n";
        std::fs::write(dir.join(RESTATED), without).unwrap();
        assert_eq!(read_restated(&work).unwrap_err(), PLAN_MISSING);
        let empty = format!("{without}## Plan\n\n");
        std::fs::write(dir.join(RESTATED), &empty).unwrap();
        assert_eq!(read_restated(&work).unwrap_err(), PLAN_MISSING);
        let with = "## Goal\nStats.\n## Plan\nAdd tests is left.\n## Done\nCounting.\n## Failed\nnothing\n## Next\nIndent.\n## Tests\n3 failed\n";
        std::fs::write(dir.join(RESTATED), with).unwrap();
        let r = read_restated(&work).unwrap();
        assert_eq!(r.plan.as_deref(), Some("Add tests is left."));
        assert_eq!(r.goal, "Stats.");
    }

    #[test]
    fn a_restatement_without_a_plan_part_is_accepted_when_it_had_none() {
        let t = crate::testutil::TempDir::new("restate-noplan");
        let work = crate::testutil::clone_with_work(t.path());
        let h = Handover {
            summary: "s".into(),
            commands: "c".into(),
            conversation: "v".into(),
            plan: None,
            prompt: "p".into(),
        };
        let dir = write(&work, &h).unwrap();
        let without = "## Goal\nStats.\n## Done\nCounting.\n## Failed\nnothing\n## Next\nIndent.\n## Tests\n3 failed\n";
        std::fs::write(dir.join(RESTATED), without).unwrap();
        assert_eq!(read_restated(&work).unwrap().plan, None);
        // Given anyway, it is kept.
        let r = parse_restated(&format!("{without}## Plan\nNothing left.\n"), false).unwrap();
        assert_eq!(r.plan.as_deref(), Some("Nothing left."));
    }

    #[test]
    fn the_handover_is_written_whole_and_kept_out_of_git_status() {
        let t = crate::testutil::TempDir::new("handover");
        let work = crate::testutil::clone_with_work(t.path());
        let before = crate::testutil::git(&work, &["status", "--short"]);
        let h = Handover {
            summary: "s".into(),
            commands: "c".into(),
            conversation: "v".into(),
            plan: None,
            prompt: "p".into(),
        };
        let dir = write(&work, &h).unwrap();
        write(&work, &h).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("summary.md")).unwrap(),
            "s"
        );
        assert_eq!(crate::testutil::git(&work, &["status", "--short"]), before);
        let exclude = std::fs::read_to_string(work.join(".git/info/exclude")).unwrap();
        assert_eq!(exclude.matches("/.rondun/").count(), 1);
    }

    #[test]
    fn each_tool_has_a_launch() {
        for a in [
            Agent::ClaudeCode,
            Agent::Codex,
            Agent::Cursor,
            Agent::Antigravity,
        ] {
            let l = crate::launch::manual(a, Path::new("/w"), "go on", "t-1", &[]);
            assert!(l.env.contains(&(TAKEOVER_VAR.into(), "t-1".into())));
            assert!(l.line().contains("'go on'"), "{}", l.line());
        }
    }

    #[test]
    fn a_review_brief_says_where_the_plan_is_or_that_there_is_none() {
        let file = "reviews/2026-12-16-fix-the-login-page.md";
        let with_copy = review_prompt("Fix the login page", "Claude Code", None, true, file, true);
        assert!(with_copy.starts_with("Review: Fix the login page\n"));
        assert!(with_copy.contains("Read `.rondun/review/summary.md` first."));
        assert!(with_copy.contains("the plan in `.rondun/review/plan.md`"));
        assert!(with_copy.contains(file));
        assert!(with_copy.contains(api::mcp::instructions::SAVE));
        assert!(
            !with_copy.contains(DIR),
            "a review never points at the handover"
        );
        let live = ".rondun/files/shop/personal/plans/2026-12-16-login.md";
        let with_live = review_prompt("Fix the login page", "Codex", Some(live), true, file, true);
        assert!(with_live.contains(&format!("the plan at `{live}`")));
        let without = review_prompt("Fix the login page", "Codex", None, false, file, false);
        assert!(without.contains("The session had no plan."));
        assert!(without.contains("could not start you in a mode that cannot edit"));
    }

    #[test]
    fn a_review_is_written_beside_a_handover_and_leaves_it_alone() {
        let t = crate::testutil::TempDir::new("review-write");
        let h = Handover {
            summary: "# Checkpoint\n".into(),
            commands: String::new(),
            conversation: String::new(),
            plan: Some("- [ ] one\n".into()),
            prompt: "go on".into(),
        };
        write(t.path(), &h).unwrap();
        let review = Handover {
            prompt: "Review: x".into(),
            plan: None,
            ..h.clone()
        };
        let dir = write_review(t.path(), &review).unwrap();
        assert_eq!(dir, t.path().join(REVIEW_DIR));
        assert_eq!(
            std::fs::read_to_string(dir.join("prompt.txt")).unwrap(),
            "Review: x"
        );
        assert!(!dir.join(PLAN_FILE).exists());
        let handoff = t.path().join(DIR);
        assert_eq!(
            std::fs::read_to_string(handoff.join("prompt.txt")).unwrap(),
            "go on"
        );
        assert!(handoff.join(PLAN_FILE).exists());
    }
}
