//! One piece of work and "Continue with" (desktop/experience.md, steps 9 to 11): say what moves
//! to the other tool, offer the takeover, open the tool in a terminal, then wait for the real
//! start. The row stays "Stopped" until the core says the new session accepted.

use api::error::Current;
use api::views::TakeoverView;
use api::{SessionId, TakeoverId, Time};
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
    Picking {
        tool: Option<Agent>,
    },
    /// Continue pressed: the offer is on its way to the core.
    Offering {
        tool: Agent,
        takeover: TakeoverId,
        generation: u64,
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
    /// The offer was cancelled (here or elsewhere).
    Cancelled {
        tool: Agent,
    },
    Failed {
        tool: Agent,
        failure: Failure,
    },
}

/// A move of the Continue panel.
#[derive(Clone, Debug, PartialEq)]
pub enum ContinueMove {
    Open,
    Pick(Agent),
    /// Continue pressed, with a new takeover id made by the app.
    Start {
        takeover: TakeoverId,
        generation: u64,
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

    pub fn busy(&self) -> bool {
        matches!(
            self,
            Continue::Offering { .. } | Continue::Cancelling { .. }
        )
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
            (C::Picking { .. }, M::Pick(tool)) => C::Picking { tool: Some(tool) },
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
                    failure: r.failure,
                },
            },
            (C::Waiting { tool, takeover, .. }, M::TerminalOpened) => C::Waiting {
                tool,
                takeover,
                opened: true,
            },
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

/// The command the terminal runs to continue `item` in `tool`, with the path that never moves.
pub fn continue_command(item: &api::ItemId, tool: Agent) -> String {
    format!(
        "~/.rondun/bin/rondun continue {} --with {}",
        item,
        rules::ClosedList::as_str(tool)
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

/// Formats a structured Markdown plan file that `rules::project_file::parse_plan_steps` reads
/// cleanly from the very first save.
pub fn format_plan_markdown(title: &str, steps_raw: &str) -> String {
    let heading = title.trim();
    let heading = if heading.is_empty() {
        "New plan"
    } else {
        heading
    };
    let steps: Vec<String> = steps_raw
        .split(['\n', ';'])
        .map(|raw| {
            let mut s = raw.trim();
            for prefix in ["- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "- ", "* "] {
                if let Some(rest) = s.strip_prefix(prefix) {
                    s = rest.trim();
                    break;
                }
            }
            s
        })
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let mut md = format!("# {heading}\n\n## Plan\n");
    if steps.is_empty() {
        md.push_str("- [ ] Inspect the codebase and confirm scope\n");
        md.push_str("- [ ] Implement the changes\n");
        md.push_str("- [ ] Verify with tests\n");
    } else {
        for step in steps {
            md.push_str(&format!("- [ ] {step}\n"));
        }
    }
    md
}

/// The prompt sent to a provider to begin implementing a saved plan file.
pub fn plan_start_prompt(plan_full_path: &str) -> String {
    format!(
        "Read and implement the plan at {plan_full_path}. Work through each unchecked step and mark steps [x] in that plan file as you finish them."
    )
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
/// Returns `None` for GUI-first providers (Antigravity) where copying the prompt and opening the
/// project folder is the cleanest flow.
pub fn plan_start_command(tool: Agent, folder: &str, plan_full_path: &str) -> Option<String> {
    let prompt = plan_start_prompt(plan_full_path);
    match tool {
        Agent::ClaudeCode => Some(format!("claude {}", shell_quote(&prompt))),
        Agent::Codex => Some(format!(
            "codex --cd {} --sandbox workspace-write {}",
            shell_quote(folder),
            shell_quote(&prompt)
        )),
        Agent::Cursor => Some(format!(
            "GROK_AUTO_PERMISSION_MODE=0 GROK_CLAUDE_AGENTS_ENABLED=false GROK_CLAUDE_HOOKS_ENABLED=false GROK_CLAUDE_MCPS_ENABLED=false GROK_CLAUDE_RULES_ENABLED=false GROK_CLAUDE_SKILLS_ENABLED=false GROK_CLAUDE_SESSIONS_ENABLED=false grok {}",
            shell_quote(&prompt)
        )),
        Agent::Antigravity => None,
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
        assert_eq!(
            continue_command(&api::ItemId::new("i1"), Agent::Antigravity),
            "~/.rondun/bin/rondun continue i1 --with antigravity"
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
            "Verify signature; - [ ] Add backoff; Tests",
        );
        let parsed = rules::project_file::parse_plan_steps(&md);
        assert_eq!(parsed.steps.len(), 3);
        assert_eq!(parsed.steps[0].text, "Verify signature");
        assert_eq!(parsed.steps[1].text, "Add backoff");
        assert_eq!(parsed.steps[2].text, "Tests");

        let default_md = format_plan_markdown("Fix bug", "");
        assert_eq!(
            rules::project_file::parse_plan_steps(&default_md)
                .steps
                .len(),
            3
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
