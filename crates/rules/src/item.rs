//! A work item: an issue, or work a session started without a ticket (plan 01, 3.5).
//!
//! Only two facts are stored: what the tracker says, and whether a person holds the item back.
//! Everything else is computed by `item_status`, so the board, the command and the dispatcher
//! can't disagree.

use crate::claim::ClaimStatus;
use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// Where an item comes from.
    pub enum Source("item_source") {
        Github = "github", "GitHub issue",
        Local = "local", "Started here",
    }
}

closed_list! {
    /// What the tracker says. For a local item, agent-sync is the tracker.
    pub enum TrackerState("tracker_state") {
        Open = "open", "Open",
        Closed = "closed", "Closed",
        Gone = "gone", "Gone",
    }
}

closed_list! {
    /// Whether a person holds the item back from being taken.
    pub enum Intake("intake") {
        Open = "open", "Open",
        Held = "held", "Held back",
    }
}

closed_list! {
    /// A pull request's state, as GitHub reports it.
    pub enum PullRequestState("pull_request_state") {
        Draft = "draft", "Draft",
        Open = "open", "Open",
        Merged = "merged", "Merged",
        Closed = "closed", "Closed",
    }
}

closed_list! {
    /// The one word every screen shows for an item (plan 02, 2.1, plus `held`).
    pub enum ItemStatus("item_status") {
        Ready = "ready", "Ready",
        InProgress = "in_progress", "In progress",
        Paused = "paused", "Paused",
        InReview = "in_review", "In review",
        Done = "done", "Done",
        Held = "held", "Held back",
    }
}

/// The rule `item_status(tracker, in_review, claim, intake)` of plan 01, section 2; the same text
/// is `sql/item_status.sql`. `in_review`: an open pull request is linked. `claim`: the status of
/// the item's held claim, `None` when there is none.
pub fn item_status(
    tracker: TrackerState,
    in_review: bool,
    claim: Option<ClaimStatus>,
    intake: Intake,
) -> ItemStatus {
    if tracker != TrackerState::Open {
        return ItemStatus::Done;
    }
    if in_review {
        return ItemStatus::InReview;
    }
    match claim {
        Some(ClaimStatus::Live) => ItemStatus::InProgress,
        Some(ClaimStatus::Paused) => ItemStatus::Paused,
        _ if intake == Intake::Held => ItemStatus::Held,
        _ => ItemStatus::Ready,
    }
}

/// The longest title, in bytes (`CHECK (octet_length(title) <= 512)`).
pub const TITLE_MAX_BYTES: usize = 512;

/// The guard for a title: 1 to 512 bytes.
pub fn check_title(title: &str) -> Result<(), Refusal> {
    if title.is_empty() || title.len() > TITLE_MAX_BYTES {
        return Err(Refusal::with_message(
            Code::BadInput,
            "A title has 1 to 512 bytes.",
        ));
    }
    Ok(())
}

/// A move of an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemMove {
    /// The tracker says something new. Applied only when newer than what is stored
    /// (`ON CONFLICT … DO UPDATE … WHERE excluded.tracker_updated_at > items.tracker_updated_at`).
    Tracker {
        state: TrackerState,
        updated_at: Millis,
        stored_updated_at: Option<Millis>,
    },
    /// A member holds the item back or opens it again, with the version they saw.
    SetIntake {
        intake: Intake,
        seen_version: i64,
        current_version: i64,
    },
    /// Its holder or a member closes a local item. GitHub items close only on GitHub.
    CloseLocal { source: Source },
}

/// What a move changes: the item's tracker state and intake after the move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemFacts {
    pub tracker: TrackerState,
    pub intake: Intake,
}

/// The outcome of a tracker update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackerOutcome {
    Applied(ItemFacts),
    /// Older than what is stored: kept as it is, without an error.
    IgnoredAsOlder,
}

/// The one function that moves an item.
pub fn item_step(from: ItemFacts, mv: ItemMove) -> Result<TrackerOutcome, Refusal> {
    match mv {
        ItemMove::Tracker {
            state,
            updated_at,
            stored_updated_at,
        } => {
            if stored_updated_at.is_some_and(|stored| updated_at <= stored) {
                return Ok(TrackerOutcome::IgnoredAsOlder);
            }
            Ok(TrackerOutcome::Applied(ItemFacts {
                tracker: state,
                ..from
            }))
        }
        ItemMove::SetIntake {
            intake,
            seen_version,
            current_version,
        } => {
            crate::refusal::check_version(seen_version, current_version)?;
            Ok(TrackerOutcome::Applied(ItemFacts { intake, ..from }))
        }
        ItemMove::CloseLocal { source } => {
            if source != Source::Local {
                return Err(Refusal::with_message(
                    Code::NotAllowed,
                    "A GitHub issue is closed on GitHub.",
                ));
            }
            if from.tracker != TrackerState::Open {
                return refuse(Code::ItemClosed);
            }
            Ok(TrackerOutcome::Applied(ItemFacts {
                tracker: TrackerState::Closed,
                ..from
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: ItemFacts = ItemFacts {
        tracker: TrackerState::Open,
        intake: Intake::Open,
    };

    #[test]
    fn item_status_follows_the_rule() {
        assert_eq!(
            item_status(
                TrackerState::Closed,
                true,
                Some(ClaimStatus::Live),
                Intake::Held
            ),
            ItemStatus::Done
        );
        assert_eq!(
            item_status(
                TrackerState::Open,
                true,
                Some(ClaimStatus::Live),
                Intake::Open
            ),
            ItemStatus::InReview
        );
        assert_eq!(
            item_status(
                TrackerState::Open,
                false,
                Some(ClaimStatus::Live),
                Intake::Held
            ),
            ItemStatus::InProgress
        );
        assert_eq!(
            item_status(
                TrackerState::Open,
                false,
                Some(ClaimStatus::Paused),
                Intake::Open
            ),
            ItemStatus::Paused
        );
        // An expired claim frees the item at once, without a sweep (plan 01, 3.12).
        assert_eq!(
            item_status(
                TrackerState::Open,
                false,
                Some(ClaimStatus::Expired),
                Intake::Open
            ),
            ItemStatus::Ready
        );
        assert_eq!(
            item_status(TrackerState::Open, false, None, Intake::Held),
            ItemStatus::Held
        );
    }

    #[test]
    fn an_older_tracker_update_is_ignored() {
        let old = ItemMove::Tracker {
            state: TrackerState::Closed,
            updated_at: Millis(5),
            stored_updated_at: Some(Millis(5)),
        };
        assert_eq!(item_step(OPEN, old), Ok(TrackerOutcome::IgnoredAsOlder));
        let new = ItemMove::Tracker {
            state: TrackerState::Closed,
            updated_at: Millis(6),
            stored_updated_at: Some(Millis(5)),
        };
        assert_eq!(
            item_step(OPEN, new),
            Ok(TrackerOutcome::Applied(ItemFacts {
                tracker: TrackerState::Closed,
                intake: Intake::Open
            }))
        );
    }

    #[test]
    fn intake_needs_the_seen_version_and_only_local_items_close_here() {
        let stale = ItemMove::SetIntake {
            intake: Intake::Held,
            seen_version: 1,
            current_version: 2,
        };
        assert_eq!(item_step(OPEN, stale).unwrap_err().code, Code::Stale);
        let github = ItemMove::CloseLocal {
            source: Source::Github,
        };
        assert_eq!(item_step(OPEN, github).unwrap_err().code, Code::NotAllowed);
        let closed = ItemFacts {
            tracker: TrackerState::Closed,
            ..OPEN
        };
        assert_eq!(
            item_step(
                closed,
                ItemMove::CloseLocal {
                    source: Source::Local
                }
            )
            .unwrap_err()
            .code,
            Code::ItemClosed
        );
        assert!(check_title("").is_err());
        assert!(check_title(&"a".repeat(513)).is_err());
        assert!(check_title("Fix the login").is_ok());
    }
}
