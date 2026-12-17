//! Claims and leases: one session holds at most one item, and one item has at most one holder
//! (plan 01, 3.6). Paths belong to the claim and have no expiry of their own.

use crate::refusal::{Code, Refusal, refuse};
use crate::repository::Overlap;
use crate::session::{SessionState, SessionStatus};
use crate::{Millis, closed_list};

closed_list! {
    /// A claim's stored state. At most one `held` claim per item and per session.
    pub enum ClaimState("claim_state") {
        Held = "held", "Held",
        Released = "released", "Released",
        Expired = "expired", "Expired",
        TakenOver = "taken_over", "Taken over",
    }
}

closed_list! {
    /// A claim with its lease and its session applied: the output of `claim_status`.
    pub enum ClaimStatus("claim_status") {
        Live = "live", "Live",
        Paused = "paused", "Paused",
        Expired = "expired", "Expired",
        Released = "released", "Released",
        TakenOver = "taken_over", "Taken over",
    }
}

/// The rule `claim_status(claim, lease_left, session)` of plan 01, section 2; the same text is
/// `sql/claim_status.sql`. Expiry is decided here, on read; a sweep only tidies up.
pub fn claim_status(claim: ClaimState, lease_left: bool, session: SessionStatus) -> ClaimStatus {
    match claim {
        ClaimState::Released => ClaimStatus::Released,
        ClaimState::Expired => ClaimStatus::Expired,
        ClaimState::TakenOver => ClaimStatus::TakenOver,
        ClaimState::Held if !lease_left => ClaimStatus::Expired,
        ClaimState::Held => match session {
            SessionStatus::Working | SessionStatus::Idle => ClaimStatus::Live,
            SessionStatus::Paused => ClaimStatus::Paused,
            _ => ClaimStatus::Expired,
        },
    }
}

/// How long a lease is now: the repository's `lease` while the agent works, its `idle_lease`
/// while an attended agent waits for its person (plan 01, 3.6 detail 2).
pub fn lease_length(
    session: SessionState,
    attended: bool,
    lease: Millis,
    idle_lease: Millis,
) -> Millis {
    if attended && session == SessionState::Idle {
        idle_lease
    } else {
        lease
    }
}

/// A renewal never shortens a lease: `greatest(lease_until, now + length)`.
pub fn renewed_until(current: Millis, now: Millis, length: Millis) -> Millis {
    current.max(now + length)
}

/// The item's current holder, as read under the item's lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holder {
    /// The held claim belongs to the session that is claiming.
    pub is_me: bool,
    /// The held claim's `claim_status` now.
    pub status: ClaimStatus,
}

/// The facts read, in lock order (item, then session, then claim), for taking an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TakeFacts {
    /// The item's tracker state is `open`.
    pub item_open: bool,
    /// The claiming session's `session_status`.
    pub session: SessionStatus,
    /// The claiming session holds another item.
    pub session_holds_other_item: bool,
    /// The item's `held` claim, if any.
    pub holder: Option<Holder>,
}

/// What taking an item does. Mirrors the statements of `sync.claim` in plan 01, 3.6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeOutcome {
    /// 201: a new `held` claim. When `end_expired_holder`, the old holder's claim is first moved
    /// to `expired` with `ended_at = least(lease_until, now)`, in the same write.
    Created { end_expired_holder: bool },
    /// 200 "already yours": the lease is renewed.
    AlreadyYours,
}

/// The guard for taking an item, in the order plan 01's function checks it.
pub fn take(f: TakeFacts) -> Result<TakeOutcome, Refusal> {
    if !f.item_open {
        return refuse(Code::ItemClosed);
    }
    if !f.session.may_write() {
        return refuse(Code::SessionOver);
    }
    if f.session_holds_other_item {
        return refuse(Code::SessionBusy);
    }
    match f.holder {
        None => Ok(TakeOutcome::Created {
            end_expired_holder: false,
        }),
        Some(Holder { is_me: true, .. }) => Ok(TakeOutcome::AlreadyYours),
        Some(Holder {
            is_me: false,
            status: ClaimStatus::Expired,
        }) => Ok(TakeOutcome::Created {
            end_expired_holder: true,
        }),
        Some(Holder { is_me: false, .. }) => refuse(Code::ItemTaken),
    }
}

/// A move of an existing claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimMove {
    /// Its session renews the lease, on every hook event. A late renewal works if nobody took
    /// the item (`WHERE id = $1 AND session_id = $2 AND state = 'held'`).
    Renew { by_its_session: bool },
    /// Its session or its person lets go.
    Release { by_its_session_or_person: bool },
    /// Whoever claims next, or the sweep: only when `claim_status` reads `expired`.
    Expire { status: ClaimStatus },
    /// A takeover was accepted (plan 01, 3.7).
    TakeOver,
}

/// The one function that moves a claim. Only a `held` claim moves.
pub fn claim_step(from: ClaimState, mv: ClaimMove) -> Result<ClaimState, Refusal> {
    if from != ClaimState::Held {
        return match mv {
            ClaimMove::Renew { .. } => refuse(Code::ItemTaken),
            // "200" on a repeated release.
            ClaimMove::Release {
                by_its_session_or_person: true,
            } if from == ClaimState::Released => Ok(ClaimState::Released),
            _ => refuse(Code::WrongState),
        };
    }
    match mv {
        ClaimMove::Renew {
            by_its_session: true,
        } => Ok(ClaimState::Held),
        ClaimMove::Renew {
            by_its_session: false,
        } => refuse(Code::ItemTaken),
        ClaimMove::Release {
            by_its_session_or_person: true,
        } => Ok(ClaimState::Released),
        ClaimMove::Release {
            by_its_session_or_person: false,
        } => refuse(Code::NotAllowed),
        ClaimMove::Expire {
            status: ClaimStatus::Expired,
        } => Ok(ClaimState::Expired),
        ClaimMove::Expire { .. } => refuse(Code::WrongState),
        ClaimMove::TakeOver => Ok(ClaimState::TakenOver),
    }
}

closed_list! {
    /// How a claim holds a path.
    pub enum PathMode("path_mode") {
        Shared = "shared", "Shared",
        Exclusive = "exclusive", "Exclusive",
    }
}

/// The longest claimed path, in bytes.
pub const PATH_MAX_BYTES: usize = 1024;

/// The guard on a claimed path, at the `cli`, MCP and store boundaries alike: a repository path
/// with `/`, 1 to 1024 bytes, not absolute, no `..` part, no wildcard, no `\` and no drive letter
/// (plan 01, 3.6 and 4.3). A path that ends in `/` is a folder.
pub fn check_claim_path(path: &str) -> Result<(), Refusal> {
    let bad = |why: &str| {
        Err(Refusal::with_message(
            Code::BadInput,
            format!("`{path}`: {why}"),
        ))
    };
    if path.is_empty() || path.len() > PATH_MAX_BYTES {
        return bad("a path has 1 to 1024 bytes");
    }
    if path.starts_with('/') {
        return bad("use a path inside the repository, not an absolute one");
    }
    // A part that is `..`, not two dots inside a name: `app/[...slug]/page.tsx` is a file.
    if path.split('/').any(|part| part == "..") {
        return bad("`..` isn't allowed");
    }
    if path.contains('*') {
        return bad("wildcards aren't allowed");
    }
    if path.contains('\\') {
        return bad("use `/` between folders");
    }
    let b = path.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return bad("use a path inside the repository, not a drive");
    }
    Ok(())
}

/// The rule `paths_overlap(a, b)`; the same text is `sql/paths_overlap.sql`. Equal paths overlap,
/// and a folder (ending in `/`) overlaps everything under it.
pub fn paths_overlap(a: &str, b: &str) -> bool {
    a == b || (a.ends_with('/') && b.starts_with(a)) || (b.ends_with('/') && a.starts_with(b))
}

/// The guard for declaring a path against another live claim's overlapping path: two sessions
/// can't both hold a path exclusively, in `warn` mode too (plan 01, 3.6 detail 3).
pub fn declare_path(mine: PathMode, theirs: PathMode) -> Result<(), Refusal> {
    if mine == PathMode::Exclusive && theirs == PathMode::Exclusive {
        return refuse(Code::PathHeld);
    }
    Ok(())
}

closed_list! {
    /// What the edit hook answers before an edit (plan 01, 5).
    pub enum EditVerdict("edit_verdict") {
        Allow = "allow", "Allowed",
        Warn = "warn", "Allowed, with a warning",
        Refuse = "refuse", "Refused",
    }
}

/// The edit hook's verdict for one path. `theirs`: the mode of the strongest overlapping path of
/// another live claim, or `None`. `touched_by_other`: another open session already edited an
/// overlapping path (`touches`). Only `block` with an exclusive claim refuses.
pub fn edit_verdict(
    setting: Overlap,
    theirs: Option<PathMode>,
    touched_by_other: bool,
) -> EditVerdict {
    match theirs {
        Some(PathMode::Exclusive) if setting == Overlap::Block => EditVerdict::Refuse,
        Some(_) => EditVerdict::Warn,
        None if touched_by_other => EditVerdict::Warn,
        None => EditVerdict::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    fn facts() -> TakeFacts {
        TakeFacts {
            item_open: true,
            session: SessionStatus::Working,
            session_holds_other_item: false,
            holder: None,
        }
    }

    #[test]
    fn take_checks_in_the_order_of_plan_01() {
        assert_eq!(
            take(facts()),
            Ok(TakeOutcome::Created {
                end_expired_holder: false
            })
        );
        assert_eq!(
            take(TakeFacts {
                item_open: false,
                ..facts()
            })
            .unwrap_err()
            .code,
            Code::ItemClosed
        );
        for status in [
            SessionStatus::Paused,
            SessionStatus::Ended,
            SessionStatus::Lapsed,
            SessionStatus::TakenOver,
        ] {
            assert_eq!(
                take(TakeFacts {
                    session: status,
                    ..facts()
                })
                .unwrap_err()
                .code,
                Code::SessionOver
            );
        }
        assert_eq!(
            take(TakeFacts {
                session_holds_other_item: true,
                ..facts()
            })
            .unwrap_err()
            .code,
            Code::SessionBusy
        );
        let mine = Some(Holder {
            is_me: true,
            status: ClaimStatus::Live,
        });
        assert_eq!(
            take(TakeFacts {
                holder: mine,
                ..facts()
            }),
            Ok(TakeOutcome::AlreadyYours)
        );
        let live = Some(Holder {
            is_me: false,
            status: ClaimStatus::Live,
        });
        assert_eq!(
            take(TakeFacts {
                holder: live,
                ..facts()
            })
            .unwrap_err()
            .code,
            Code::ItemTaken
        );
        let paused = Some(Holder {
            is_me: false,
            status: ClaimStatus::Paused,
        });
        assert_eq!(
            take(TakeFacts {
                holder: paused,
                ..facts()
            })
            .unwrap_err()
            .code,
            Code::ItemTaken
        );
    }

    /// Plan 01, 3.12: a dead session kept its item blocked until the lease ended, although the
    /// board said `ready`. Taking the item must end the expired claim, not wait for the lease.
    #[test]
    fn a_dead_holder_does_not_block_the_item() {
        let dead_session = claim_status(ClaimState::Held, true, SessionStatus::Ended);
        assert_eq!(dead_session, ClaimStatus::Expired);
        let holder = Some(Holder {
            is_me: false,
            status: dead_session,
        });
        assert_eq!(
            take(TakeFacts { holder, ..facts() }),
            Ok(TakeOutcome::Created {
                end_expired_holder: true
            })
        );
        let lapsed = claim_status(ClaimState::Held, true, SessionStatus::Lapsed);
        assert_eq!(lapsed, ClaimStatus::Expired);
    }

    #[test]
    fn a_waiting_attended_agent_keeps_the_longer_lease() {
        let (lease, idle) = (Millis::minutes(15), Millis::hours(2));
        assert_eq!(lease_length(SessionState::Idle, true, lease, idle), idle);
        assert_eq!(lease_length(SessionState::Idle, false, lease, idle), lease);
        assert_eq!(
            lease_length(SessionState::Working, true, lease, idle),
            lease
        );
        assert_eq!(
            renewed_until(Millis(100), Millis(0), Millis(50)),
            Millis(100)
        );
        assert_eq!(renewed_until(Millis(10), Millis(0), Millis(50)), Millis(50));
    }

    #[test]
    fn claim_moves() {
        assert_eq!(
            claim_step(
                ClaimState::Held,
                ClaimMove::Renew {
                    by_its_session: true
                }
            ),
            Ok(ClaimState::Held)
        );
        assert_eq!(
            claim_step(
                ClaimState::Expired,
                ClaimMove::Renew {
                    by_its_session: true
                }
            )
            .unwrap_err()
            .code,
            Code::ItemTaken
        );
        assert_eq!(
            claim_step(
                ClaimState::Held,
                ClaimMove::Release {
                    by_its_session_or_person: true
                }
            ),
            Ok(ClaimState::Released)
        );
        assert_eq!(
            claim_step(
                ClaimState::Released,
                ClaimMove::Release {
                    by_its_session_or_person: true
                }
            ),
            Ok(ClaimState::Released)
        );
        assert_eq!(
            claim_step(
                ClaimState::Held,
                ClaimMove::Expire {
                    status: ClaimStatus::Live
                }
            )
            .unwrap_err()
            .code,
            Code::WrongState
        );
        assert_eq!(
            claim_step(
                ClaimState::Held,
                ClaimMove::Expire {
                    status: ClaimStatus::Expired
                }
            ),
            Ok(ClaimState::Expired)
        );
        assert_eq!(
            claim_step(ClaimState::Held, ClaimMove::TakeOver),
            Ok(ClaimState::TakenOver)
        );
        for from in ClaimState::ALL.iter().filter(|s| **s != ClaimState::Held) {
            assert!(claim_step(*from, ClaimMove::TakeOver).is_err());
        }
    }

    #[test]
    fn claimed_paths_are_repository_paths() {
        for ok in [
            "src/main.rs",
            "docs/",
            "a",
            "src/a.b.rs",
            // Two dots inside a name aren't the folder above.
            "app/[...slug]/page.tsx",
            "app/[[...rest]]/",
            "notes/v1..v2.md",
            "..hidden",
        ] {
            assert!(check_claim_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "src/../x",
            "..",
            "src/..",
            "src/*.rs",
            "src\\main.rs",
            "C:/x",
            "c:x",
        ] {
            assert_eq!(
                check_claim_path(bad).unwrap_err().code,
                Code::BadInput,
                "{bad}"
            );
        }
        assert!(check_claim_path(&"a".repeat(1025)).is_err());
    }

    #[test]
    fn folders_overlap_what_is_under_them() {
        assert!(paths_overlap("src/", "src/main.rs"));
        assert!(paths_overlap("src/main.rs", "src/"));
        assert!(paths_overlap("a", "a"));
        assert!(!paths_overlap("src", "src/main.rs"));
        assert!(!paths_overlap("src/a", "src/ab"));
    }

    #[test]
    fn only_block_with_an_exclusive_claim_refuses_an_edit() {
        assert_eq!(
            declare_path(PathMode::Exclusive, PathMode::Exclusive)
                .unwrap_err()
                .code,
            Code::PathHeld
        );
        assert!(declare_path(PathMode::Shared, PathMode::Exclusive).is_ok());
        assert_eq!(
            edit_verdict(Overlap::Block, Some(PathMode::Exclusive), false),
            EditVerdict::Refuse
        );
        assert_eq!(
            edit_verdict(Overlap::Warn, Some(PathMode::Exclusive), false),
            EditVerdict::Warn
        );
        assert_eq!(
            edit_verdict(Overlap::Block, Some(PathMode::Shared), false),
            EditVerdict::Warn
        );
        assert_eq!(edit_verdict(Overlap::Block, None, true), EditVerdict::Warn);
        assert_eq!(
            edit_verdict(Overlap::Block, None, false),
            EditVerdict::Allow
        );
    }
}
