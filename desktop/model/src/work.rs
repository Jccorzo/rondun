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
}
