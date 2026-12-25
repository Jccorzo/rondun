//! One piece of work and "Continue with" (desktop/experience.md, steps 9 to 11): say what moves
//! to the other tool, offer the takeover, open the tool in a terminal, then wait for the real
//! start. The row stays "Stopped" until the core says the new session accepted.

use api::error::Current;
use api::local::ContinueStarted;
use api::views::TakeoverView;
use api::{LaunchId, SessionId, TakeoverId, Time};
use rules::session::Agent;
use rules::takeover::TakeoverStatus;

use crate::load::Failure;
use crate::review::Refused;

/// The Continue panel's state.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Continue {
    #[default]
    Closed,
    /// "Continue with": the person picks a tool.
    Picking { tool: Option<Agent> },
    /// Continue pressed: the offer is on its way to the core.
    Offering {
        tool: Agent,
        takeover: TakeoverId,
        generation: u64,
    },
    /// One-click local fenced continue (`POST /v0/local/continue/start`) in flight.
    StartingLocal { tool: Agent, generation: u64 },
    /// Core prepared the fenced worktree and `start.sh`; waiting for Terminal to open (`!opened`)
    /// and then for the new provider to accept the takeover.
    Launched {
        tool: Agent,
        launch: LaunchId,
        script: String,
        folder: String,
        opened: bool,
    },
    /// The core holds the offer. The command is shown; we wait for the real start.
    Waiting {
        tool: Agent,
        takeover: TakeoverView,
        /// The terminal was opened at least once.
        opened: bool,
    },
    /// Cancel pressed: on its way.
    Cancelling {
        tool: Agent,
        takeover: TakeoverView,
        generation: u64,
    },
    /// The new session started: the joint.
    Continued {
        tool: Agent,
        takeover: TakeoverView,
        at: Time,
    },
    /// Local fenced handover completed: the core reported the old session as taken over.
    ContinuedLocal { tool: Agent, at: Time },
    /// The offer was cancelled (here or elsewhere).
    Cancelled { tool: Agent },
    Failed {
        tool: Agent,
        failure: Failure,
        fence_refused: bool,
    },
}

/// A move of the Continue panel.
#[derive(Clone, Debug, PartialEq)]
pub enum ContinueMove {
    Open,
    Pick(Agent),
    /// Continue pressed, with a new takeover id made by the app (legacy offer path).
    Start {
        takeover: TakeoverId,
        generation: u64,
    },
    /// One-click local fenced continue pressed (`POST /v0/local/continue/start`).
    StartLocal {
        tool: Agent,
        generation: u64,
    },
    /// Answer to `POST /v0/local/continue/start`.
    LocalStarted {
        generation: u64,
        result: Result<ContinueStarted, Refused>,
    },
    Offered {
        generation: u64,
        result: Result<TakeoverView, Refused>,
    },
    TerminalOpened,
    /// A fresh read of the takeover (after a feed event, or a poll).
    Read {
        takeover: TakeoverView,
        server_time: Time,
    },
    /// The core reported the old session as taken over or its stop as continued.
    SessionContinued {
        at: Time,
    },
    Cancel {
        generation: u64,
    },
    CancelAnswered {
        generation: u64,
        result: Result<TakeoverView, Refused>,
    },
    Close,
}

impl Continue {
    /// The takeover this panel follows, if any.
    pub fn takeover(&self) -> Option<&TakeoverId> {
        match self {
            Continue::Offering { takeover, .. } => Some(takeover),
            Continue::Waiting { takeover, .. }
            | Continue::Cancelling { takeover, .. }
            | Continue::Continued { takeover, .. } => Some(&takeover.id),
            _ => None,
        }
    }

    /// True while a core request is in flight OR while the newly launched terminal hasn't opened.
    pub fn busy(&self) -> bool {
        matches!(
            self,
            Continue::Offering { .. }
                | Continue::StartingLocal { .. }
                | Continue::Launched { opened: false, .. }
                | Continue::Cancelling { .. }
        )
    }

    /// The picked or active target tool, if any.
    pub fn tool(&self) -> Option<Agent> {
        match self {
            Continue::Closed => None,
            Continue::Picking { tool } => *tool,
            Continue::Offering { tool, .. }
            | Continue::StartingLocal { tool, .. }
            | Continue::Launched { tool, .. }
            | Continue::Waiting { tool, .. }
            | Continue::Cancelling { tool, .. }
            | Continue::Continued { tool, .. }
            | Continue::ContinuedLocal { tool, .. }
            | Continue::Cancelled { tool }
            | Continue::Failed { tool, .. } => Some(*tool),
        }
    }

    /// The one function that moves the panel. Moves that don't fit, and answers to older
    /// requests, leave it unchanged.
    pub fn step(self, mv: ContinueMove) -> Continue {
        use Continue as C;
        use ContinueMove as M;
        match (self, mv) {
            (C::Closed | C::Cancelled { .. } | C::Failed { .. }, M::Open) => {
                C::Picking { tool: None }
            }
            (C::Picking { .. } | C::Failed { .. } | C::Cancelled { .. }, M::Pick(tool)) => {
                C::Picking { tool: Some(tool) }
            }
            (
                C::Picking { tool: Some(tool) },
                M::Start {
                    takeover,
                    generation,
                },
            ) => C::Offering {
                tool,
                takeover,
                generation,
            },
            (
                C::Closed
                | C::Picking { .. }
                | C::Cancelled { .. }
                | C::Failed { .. }
                | C::Launched { .. },
                M::StartLocal { tool, generation },
            ) => C::StartingLocal { tool, generation },
            (
                C::StartingLocal { tool, generation },
                M::LocalStarted {
                    generation: g,
                    result,
                },
            ) if g == generation => match result {
                Ok(started) => C::Launched {
                    tool,
                    launch: started.launch,
                    script: started.script,
                    folder: started.folder,
                    opened: false,
                },
                Err(r) => C::Failed {
                    tool,
                    fence_refused: matches!(r.current, Some(Current::Fence(_))),
                    failure: r.failure,
                },
            },
            (
                C::Offering {
                    tool, generation, ..
                },
                M::Offered {
                    generation: g,
                    result,
                },
            ) if g == generation => match result {
                Ok(t) => from_read(tool, t, false, None),
                // Another offer of this item exists: show it, as the core sent it.
                Err(Refused {
                    current: Some(Current::Takeover(t)),
                    ..
                }) => from_read(tool, t, false, None),
                Err(r) => C::Failed {
                    tool,
                    fence_refused: matches!(r.current, Some(Current::Fence(_))),
                    failure: r.failure,
                },
            },
            (C::Waiting { tool, takeover, .. }, M::TerminalOpened) => C::Waiting {
                tool,
                takeover,
                opened: true,
            },
            (
                C::Launched {
                    tool,
                    launch,
                    script,
                    folder,
                    ..
                },
                M::TerminalOpened,
            ) => C::Launched {
                tool,
                launch,
                script,
                folder,
                opened: true,
            },
            (
                C::Launched { tool, .. } | C::StartingLocal { tool, .. },
                M::SessionContinued { at },
            ) => C::ContinuedLocal { tool, at },
            (
                C::Waiting {
                    tool,
                    takeover,
                    opened,
                },
                M::Read {
                    takeover: t,
                    server_time,
                },
            ) if t.id == takeover.id => from_read(tool, t, opened, Some(server_time)),
            (C::Waiting { tool, takeover, .. }, M::Cancel { generation }) => C::Cancelling {
                tool,
                takeover,
                generation,
            },
            (
                C::Cancelling {
                    tool,
                    takeover,
                    generation,
                },
                M::CancelAnswered {
                    generation: g,
                    result,
                },
            ) if g == generation => match result {
                Ok(t) => from_read(tool, t, true, None),
                // Too late: it was accepted. Show what the core says.
                Err(Refused {
                    current: Some(Current::Takeover(t)),
                    ..
                }) => from_read(tool, t, true, None),
                Err(_) => C::Waiting {
                    tool,
                    takeover,
                    opened: true,
                },
            },
            (
                C::Cancelling {
                    tool,
                    takeover,
                    generation,
                },
                M::Read {
                    takeover: t,
                    server_time,
                },
            ) if t.id == takeover.id => match t.status.known() {
                Some(TakeoverStatus::Accepted | TakeoverStatus::Confirmed) => {
                    from_read(tool, t, true, Some(server_time))
                }
                _ => C::Cancelling {
                    tool,
                    takeover,
                    generation,
                },
            },
            (_, M::Close) => C::Closed,
            (state, _) => state,
        }
    }
}

fn from_read(tool: Agent, t: TakeoverView, opened: bool, at: Option<Time>) -> Continue {
    match t.status.known() {
        Some(TakeoverStatus::Accepted | TakeoverStatus::Confirmed) => Continue::Continued {
            tool,
            at: at.unwrap_or(t.offered_until),
            takeover: t,
        },
        // An offer nobody accepted in time is over too: the person continues again.
        Some(TakeoverStatus::Cancelled | TakeoverStatus::Expired) => Continue::Cancelled { tool },
        // Offered, or a word this version doesn't know: keep waiting for the core.
        _ => Continue::Waiting {
            tool,
            takeover: t,
            opened,
        },
    }
}

/// Which tab of the Session Detail screen is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, hot_ui::HotValue)]
pub enum WorkTab {
    #[default]
    Plan,
    Files,
    Handover,
}

/// The One piece of work screen: which session, its active tab, its Continue panel, and its
/// live plan and project workspace data.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkScreen {
    pub session: SessionId,
    pub cont: Continue,
    pub tab: WorkTab,
    pub return_to: crate::app::Section,
    pub plan: crate::load::Load<api::local::LocalSessionPlan>,
    pub workspace: crate::load::Load<api::local::LocalSessionWorkspace>,
}

/// `rondun continue`'s own words for the model and the effort picked: " --model opus --effort
/// high", or nothing.
fn choice_flags(choice: &rules::launch::Choice) -> String {
    let mut flags = String::new();
    if let Some(model) = &choice.model {
        flags.push_str(&format!(" --model {}", shell_quote(model)));
    }
    if let Some(effort) = choice.effort {
        flags.push_str(&format!(" --effort {}", rules::ClosedList::as_str(effort)));
    }
    flags
}

/// The command the terminal runs to continue `item` in `tool`, with the path that never moves
/// and the model and the effort picked for `tool`.
pub fn continue_command(item: &api::ItemId, tool: Agent, choice: &rules::launch::Choice) -> String {
    format!(
        "~/.rondun/bin/rondun continue {} --with {}{}",
        item,
        rules::ClosedList::as_str(tool),
        choice_flags(choice)
    )
}

/// Shell line that runs a fenced launch script prepared by `local_continue_start`.
pub fn launch_script_command(script: &str) -> String {
    format!("sh {}", shell_quote(script))
}

/// Manual `--print` fallback shown only when the kernel fence refuses an automatic launch.
pub fn manual_continue_command(
    target: &str,
    tool: Agent,
    choice: &rules::launch::Choice,
) -> String {
    format!(
        "~/.rondun/bin/rondun continue {} --with {}{} --print",
        shell_quote(target),
        rules::ClosedList::as_str(tool),
        choice_flags(choice)
    )
}

/// Canonical project-relative path for a new plan (`personal/plans/<date>-<slug>.md` or
/// `plans/<date>-<slug>.md` when shared with the team).
pub fn plan_file_path(date: &str, title: &str, shared: bool) -> String {
    let trimmed = title.trim();
    let base_name = if trimmed.is_empty() {
        "new-plan"
    } else {
        trimmed
    };
    let personal = rules::project_file::plan_path(date, base_name);
    if shared {
        personal
            .strip_prefix("personal/")
            .unwrap_or(&personal)
            .to_owned()
    } else {
        personal
    }
}

/// True when the user wrote or pasted structured Markdown (headings or task checkboxes)
/// that should be preserved verbatim rather than rewritten as flat step lines.
pub fn has_markdown_structure(raw: &str) -> bool {
    raw.lines().any(|line| {
        let t = line.trim_start();
        t.starts_with('#')
            || t.starts_with("- [ ] ")
            || t.starts_with("- [x] ")
            || t.starts_with("- [X] ")
            || t.starts_with("* [ ] ")
            || t.starts_with("* [x] ")
            || t.starts_with("* [X] ")
    })
}

fn strip_list_prefix(s: &str) -> &str {
    for prefix in [
        "- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "* [X] ", "- ", "* ", "• ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return rest.trim();
        }
    }
    let bytes = s.as_bytes();
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits + 1 < bytes.len() && matches!(bytes[digits], b'.' | b')') {
        let rest = &s[digits + 1..];
        if rest.starts_with(' ') || rest.starts_with('\t') {
            return rest.trim();
        }
    }
    s
}

/// Formats a structured Markdown plan file that `rules::project_file::parse_plan_steps` reads
/// cleanly from the very first save. Preserves pasted Markdown structure, turns plain lines
/// (or semicolon-separated one-liners) into checklists, and emits a clean draft when blank.
pub fn format_plan_markdown(title: &str, body_raw: &str) -> String {
    let heading = title.trim();
    let heading = if heading.is_empty() {
        "New plan"
    } else {
        heading
    };
    let trimmed_body = body_raw.trim();
    if trimmed_body.is_empty() {
        return format!(
            "# {heading}\n\n## Plan\n- [ ] Inspect the codebase and draft concrete implementation steps\n"
        );
    }
    if has_markdown_structure(trimmed_body) {
        let first_line = trimmed_body
            .lines()
            .find(|l| !l.trim().is_empty())
            .map(str::trim_start)
            .unwrap_or("");
        let mut md = if first_line.starts_with("# ") {
            trimmed_body.to_owned()
        } else {
            format!("# {heading}\n\n{trimmed_body}")
        };
        if !md.ends_with('\n') {
            md.push('\n');
        }
        return md;
    }
    let single_line = !trimmed_body.contains('\n');
    let chunks: Vec<&str> = if single_line && trimmed_body.contains(';') {
        trimmed_body.split(';').collect()
    } else {
        trimmed_body.lines().collect()
    };
    let steps: Vec<String> = chunks
        .into_iter()
        .map(|raw| strip_list_prefix(raw.trim()))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let mut md = format!("# {heading}\n\n## Plan\n");
    if steps.is_empty() {
        md.push_str("- [ ] Inspect the codebase and draft concrete implementation steps\n");
    } else {
        for step in steps {
            md.push_str(&format!("- [ ] {step}\n"));
        }
    }
    md
}

/// Counts checklist steps written by the user (`0` when the body is blank).
pub fn count_user_plan_steps(title: &str, body_raw: &str) -> u32 {
    if body_raw.trim().is_empty() {
        return 0;
    }
    let md = format_plan_markdown(title, body_raw);
    rules::project_file::parse_plan_steps(&md).steps.len() as u32
}

/// Behind the Start prompt of a plan that waits. It names no other plan: titles come from files
/// that others may have written, and a team may read a prompt later. No semicolon: Windows
/// Terminal splits at one.
const NOT_FREE_YET: &str = " This plan is not free yet. The lines under its title say what it waits for. Begin only with what does not need it.";

/// Behind [`NOT_FREE_YET`], where the plan has no parts.
const ADD_A_CHECKLIST: &str = " If the plan has no checklist, add one and tick what you finish.";

/// Where the work of a plan stands, for the agent that starts on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanWork {
    /// In its own text: steps, or the words that a person wrote.
    Steps,
    /// Nowhere yet: a blank draft to flesh out.
    Draft,
    /// In the plans that are its parts. It has no steps of its own.
    Parts,
}

/// The prompt that starts an agent on a saved plan, for every way to start it. `waits`: it waits
/// for something.
pub fn plan_start_prompt_for(plan_full_path: &str, work: PlanWork, waits: bool) -> String {
    let mut prompt = match work {
        PlanWork::Steps => format!(
            "Read and implement the plan at {plan_full_path}. Work through each unchecked step and mark steps [x] in that plan file as you finish them."
        ),
        PlanWork::Draft => format!(
            "Read the plan draft at {plan_full_path}, inspect the codebase, write concrete checklist steps (- [ ]) into that file, and mark each step [x] as you complete it."
        ),
        PlanWork::Parts => format!(
            "Read the plan at {plan_full_path}. The work of this plan is in its parts: the plans of the same project whose line Part of: names this file. Take one that waits for nothing and that nobody has begun, work through each unchecked step and mark steps [x] in the file of that part as you finish them."
        ),
    };
    if waits {
        prompt.push_str(NOT_FREE_YET);
        if work != PlanWork::Parts {
            prompt.push_str(ADD_A_CHECKLIST);
        }
    }
    prompt
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@".contains(c))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Shell command to launch a CLI provider directly on a plan file, matching `handover::launch`.
/// Returns `None` for Antigravity with nothing chosen: copying the prompt and opening the
/// project folder is the cleanest flow for its app.
pub fn plan_start_command(tool: Agent, folder: &str, plan_full_path: &str) -> Option<String> {
    plan_start_command_for(tool, folder, plan_full_path, PlanWork::Steps, false, &[])
}

/// `chosen` is what `rules::launch::choice_args` gave for the model and the effort the person
/// picked: it goes before the prompt. Antigravity's app can't be told either, so a pick starts
/// its command (`agy`) in the terminal, as Continue does.
pub fn plan_start_command_for(
    tool: Agent,
    folder: &str,
    plan_full_path: &str,
    work: PlanWork,
    waits: bool,
    chosen: &[String],
) -> Option<String> {
    let prompt = plan_start_prompt_for(plan_full_path, work, waits);
    let chosen: String = chosen
        .iter()
        .map(|word| format!("{} ", shell_quote(word)))
        .collect();
    match tool {
        Agent::ClaudeCode => Some(format!("claude {chosen}{}", shell_quote(&prompt))),
        Agent::Codex => Some(format!(
            "codex --cd {} --sandbox workspace-write {chosen}{}",
            shell_quote(folder),
            shell_quote(&prompt)
        )),
        Agent::Cursor => Some(format!(
            "GROK_AUTO_PERMISSION_MODE=0 GROK_CLAUDE_AGENTS_ENABLED=false GROK_CLAUDE_HOOKS_ENABLED=false GROK_CLAUDE_MCPS_ENABLED=false GROK_CLAUDE_RULES_ENABLED=false GROK_CLAUDE_SKILLS_ENABLED=false GROK_CLAUDE_SESSIONS_ENABLED=false grok {chosen}{}",
            shell_quote(&prompt)
        )),
        Agent::OpenCode => Some(format!(
            "opencode {chosen}--prompt {}",
            shell_quote(&prompt)
        )),
        Agent::Antigravity if chosen.is_empty() => None,
        Agent::Antigravity => Some(format!(
            "agy {chosen}--prompt-interactive {}",
            shell_quote(&prompt)
        )),
    }
}

/// What the new provider gets, and what it doesn't (step 10).
pub const GETS: [&str; 5] = [
    "The folder as it is, with the changes not committed",
    "What was asked, word for word",
    "The files changed",
    "The last command and its result",
    "The previous provider's last words",
];
pub const DOES_NOT_GET: [&str; 1] =
    ["The conversation itself: it stays in the previous provider's own file"];

#[cfg(test)]
mod tests {
    use super::*;
    use api::requests::One;

    fn takeover(state: &str) -> TakeoverView {
        serde_json::from_value::<One<TakeoverView>>(testkit::example(&format!("takeover.{state}")))
            .unwrap()
            .view
    }

    fn waiting() -> Continue {
        let t = takeover("offered");
        Continue::Closed
            .step(ContinueMove::Open)
            .step(ContinueMove::Pick(Agent::Antigravity))
            .step(ContinueMove::Start {
                takeover: t.id.clone(),
                generation: 7,
            })
            .step(ContinueMove::Offered {
                generation: 7,
                result: Ok(t),
            })
    }

    #[test]
    fn the_joint_shows_only_when_the_core_says_the_new_session_started() {
        let w = waiting();
        assert!(matches!(w, Continue::Waiting { opened: false, .. }));
        let w = w.step(ContinueMove::TerminalOpened);
        // Still offered: still waiting, whatever the terminal did.
        let w = w.step(ContinueMove::Read {
            takeover: takeover("offered"),
            server_time: Time(1),
        });
        assert!(matches!(w, Continue::Waiting { opened: true, .. }));
        let w = w.step(ContinueMove::Read {
            takeover: takeover("accepted"),
            server_time: Time(5),
        });
        assert!(matches!(w, Continue::Continued { at: Time(5), .. }));
    }

    #[test]
    fn an_offer_that_ran_out_stops_the_wait() {
        let w = waiting().step(ContinueMove::Read {
            takeover: takeover("expired"),
            server_time: Time(1),
        });
        assert!(matches!(w, Continue::Cancelled { .. }), "{w:?}");
    }

    #[test]
    fn continue_needs_a_tool_and_an_old_answer_is_dropped() {
        let p = Continue::Closed.step(ContinueMove::Open);
        let same = p.clone().step(ContinueMove::Start {
            takeover: TakeoverId::new("t"),
            generation: 1,
        });
        assert_eq!(same, p);
        let offering = Continue::Picking {
            tool: Some(Agent::Codex),
        }
        .step(ContinueMove::Start {
            takeover: TakeoverId::new("t"),
            generation: 2,
        });
        let still = offering.clone().step(ContinueMove::Offered {
            generation: 1,
            result: Ok(takeover("offered")),
        });
        assert_eq!(still, offering);
        assert!(still.busy());
    }

    #[test]
    fn a_cancel_that_comes_too_late_shows_the_continued_work() {
        let c = waiting().step(ContinueMove::Cancel { generation: 9 });
        assert!(c.busy());
        let c = c.step(ContinueMove::CancelAnswered {
            generation: 9,
            result: Err(Refused {
                failure: Failure::lost(),
                current: Some(Current::Takeover(takeover("accepted"))),
            }),
        });
        assert!(matches!(c, Continue::Continued { .. }));
    }

    #[test]
    fn the_command_uses_the_fixed_path() {
        let own = rules::launch::Choice::default();
        assert_eq!(
            continue_command(&api::ItemId::new("i1"), Agent::Antigravity, &own),
            "~/.rondun/bin/rondun continue i1 --with antigravity"
        );
        // The model and the effort picked go with it, in the command's own words.
        let picked = rules::launch::Choice {
            model: Some("sonnet[1m]".into()),
            effort: Some(rules::launch::Effort::Xhigh),
        };
        assert_eq!(
            continue_command(&api::ItemId::new("i1"), Agent::ClaudeCode, &picked),
            "~/.rondun/bin/rondun continue i1 --with claude-code --model 'sonnet[1m]' --effort xhigh"
        );
        assert_eq!(
            manual_continue_command("s 1", Agent::Codex, &picked),
            "~/.rondun/bin/rondun continue 's 1' --with codex --model 'sonnet[1m]' --effort xhigh --print"
        );
    }

    #[test]
    fn plan_helpers_build_canonical_paths_markdown_and_commands() {
        assert_eq!(
            plan_file_path("2026-12-15", "Stripe Webhook Retries", false),
            "personal/plans/2026-12-15-stripe-webhook-retries.md"
        );
        assert_eq!(
            plan_file_path("2026-12-15", "Stripe Webhook Retries", true),
            "plans/2026-12-15-stripe-webhook-retries.md"
        );
        assert_eq!(
            plan_file_path("2026-12-15", "   ", false),
            "personal/plans/2026-12-15-new-plan.md"
        );

        let md = format_plan_markdown(
            "Webhook retries",
            "1. Verify signature\n- Add backoff\nTests",
        );
        let parsed = rules::project_file::parse_plan_steps(&md);
        assert_eq!(parsed.steps.len(), 3);
        assert_eq!(parsed.steps[0].text, "Verify signature");
        assert_eq!(parsed.steps[1].text, "Add backoff");
        assert_eq!(parsed.steps[2].text, "Tests");
        assert_eq!(
            count_user_plan_steps("Webhook retries", "1. Verify\n2. Test"),
            2
        );
        assert_eq!(count_user_plan_steps("Webhook retries", ""), 0);

        let semi = format_plan_markdown("Webhook retries", "Verify; Backoff; Tests");
        assert_eq!(rules::project_file::parse_plan_steps(&semi).steps.len(), 3);

        let pasted = format_plan_markdown("Auth", "## Scope\n- [ ] Add PKCE\n- [x] Research");
        assert!(pasted.starts_with("# Auth\n\n## Scope\n"));
        assert_eq!(
            rules::project_file::parse_plan_steps(&pasted).steps.len(),
            2
        );

        let default_md = format_plan_markdown("Fix bug", "");
        assert_eq!(
            rules::project_file::parse_plan_steps(&default_md)
                .steps
                .len(),
            1
        );
        assert!(
            plan_start_prompt_for("/p.md", PlanWork::Draft, false)
                .contains("write concrete checklist steps")
        );

        let claude = plan_start_command(
            Agent::ClaudeCode,
            "/Users/me/repo",
            "/Users/me/plans/2026-12-15-fix.md",
        )
        .expect("claude launches in terminal");
        assert!(claude.starts_with(
            "claude 'Read and implement the plan at /Users/me/plans/2026-12-15-fix.md."
        ));
        let codex = plan_start_command(
            Agent::Codex,
            "/Users/me/my repo",
            "/Users/me/plans/2026-12-15-fix.md",
        )
        .expect("codex launches in terminal");
        assert!(codex.starts_with("codex --cd '/Users/me/my repo' --sandbox workspace-write '"));
        assert!(plan_start_command(Agent::Antigravity, "/Users/me/repo", "/p.md").is_none());
    }
}
