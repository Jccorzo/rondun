//! Takeovers: another session continues an item's work (plan 01, 3.7).
//!
//! The old agent keeps its claim until the new one really arrives, so an offer nobody accepts
//! loses nothing.

use crate::actions::{Actor, Surface};
use crate::claim::ClaimStatus;
use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// A takeover's stored state. At most one `offered` per item.
    pub enum TakeoverState("takeover_state") {
        Offered = "offered", "Offered",
        Accepted = "accepted", "Accepted",
        Confirmed = "confirmed", "Confirmed",
        Cancelled = "cancelled", "Cancelled",
    }
}

closed_list! {
    /// What a takeover reads as now: its stored state, except that an offer past its
    /// `offered_until` reads `expired`. Computed when read ([`takeover_status`]), never stored.
    pub enum TakeoverStatus("takeover_status") {
        Offered = "offered", "Offered",
        Expired = "expired", "Offer ran out",
        Accepted = "accepted", "Accepted",
        Confirmed = "confirmed", "Confirmed",
        Cancelled = "cancelled", "Cancelled",
    }
}

/// How long an offer made on this machine can be accepted (`rondun continue` in a repository
/// at home here). The person may print the handover and start the tool hours later.
pub const LOCAL_OFFER_LIFETIME: Millis = Millis::hours(24);

/// How long an offer on the team server can be accepted. An open offer blocks every other offer
/// of the item for the whole team, so it lapses soon; the new session's start hook accepts it.
pub const TEAM_OFFER_LIFETIME: Millis = Millis::minutes(15);

/// The rule `takeover_status(state, offer_left)`. `offer_left` is `offered_until > now`, read
/// with the home's one clock. The same text is `sql/takeover_status.sql`.
pub fn takeover_status(state: TakeoverState, offer_left: bool) -> TakeoverStatus {
    match state {
        TakeoverState::Offered if offer_left => TakeoverStatus::Offered,
        TakeoverState::Offered => TakeoverStatus::Expired,
        TakeoverState::Accepted => TakeoverStatus::Accepted,
        TakeoverState::Confirmed => TakeoverStatus::Confirmed,
        TakeoverState::Cancelled => TakeoverStatus::Cancelled,
    }
}

/// [`takeover_status`] from the deadline and the time now.
pub fn takeover_status_at(
    state: TakeoverState,
    offered_until: Millis,
    now: Millis,
) -> TakeoverStatus {
    takeover_status(state, offered_until.is_after(now))
}

closed_list! {
    /// Why a takeover was offered.
    pub enum TakeoverReason("takeover_reason") {
        Person = "person", "Asked by a person",
        Limit = "limit", "The agent hit a limit",
        Expired = "expired", "The lease ran out",
    }
}

/// The guard for offering a takeover, read under the item's lock.
///
/// - While the claim is live: the session's own person (from any machine, not through an agent)
///   or an admin in the browser. No tool takes work from a live session.
/// - Once it is paused or expired: any member.
/// - Only one open offer per item (`takeovers_one_offer`). `open_offer_exists` means an offer
///   whose [`takeover_status`] is `offered` now: an expired one doesn't count. The writer first
///   moves an expired offer out of the way with [`TakeoverMove::Lapse`].
pub fn may_offer(
    claim: Option<ClaimStatus>,
    open_offer_exists: bool,
    actor: &Actor,
) -> Result<(), Refusal> {
    if open_offer_exists {
        return refuse(Code::TakeoverOpen);
    }
    let Some(role) = actor.role else {
        return refuse(Code::NotMember);
    };
    match claim {
        Some(ClaimStatus::Live) => {
            let own_person = actor.is_holders_person && actor.surface != Surface::Agent;
            let admin_in_browser = role.is_admin() && actor.surface == Surface::Browser;
            if own_person || admin_in_browser {
                Ok(())
            } else {
                Err(Refusal::with_message(
                    Code::NotAllowed,
                    "Its agent is still working. Only its person or an admin can take it over.",
                ))
            }
        }
        Some(ClaimStatus::Paused | ClaimStatus::Expired) => Ok(()),
        _ => Err(Refusal::with_message(
            Code::WrongState,
            "Nobody holds this item: take it instead.",
        )),
    }
}

/// The facts read under the item's and the new session's locks when accepting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcceptFacts {
    pub offered_until: Millis,
    pub now: Millis,
    /// The accepting session is the one the offer came from.
    pub same_session_as_offer: bool,
    /// The accepting session may write (`session_status` is working or idle).
    pub session_may_write: bool,
    /// A session other than the offering one and the accepting one holds the item.
    pub held_by_third_session: bool,
}

/// A move of a takeover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeoverMove {
    /// The new session accepts. In the same transaction (by the caller): the old session becomes
    /// `taken_over`, its claim ends as `taken_over`, a new claim is inserted with the paths
    /// copied, and `from_seq` is fixed to the newest readable checkpoint.
    Accept(AcceptFacts),
    /// The new session sends goal, done, failed, next and the test result.
    /// `WHERE state = 'accepted' AND to_session = $me`.
    Confirm { by_new_session: bool },
    /// Who offered it, or the old session working again. `WHERE state = 'offered'`.
    Cancel { by_offerer_or_old_session: bool },
    /// An offer nobody accepted in time is stored as `cancelled`, so a new offer of the item can
    /// be made. `WHERE state = 'offered' AND offered_until <= now`. `offer_left` is
    /// `offered_until > now`.
    Lapse { offer_left: bool },
}

/// The one function that moves a takeover.
pub fn takeover_step(from: TakeoverState, mv: TakeoverMove) -> Result<TakeoverState, Refusal> {
    use TakeoverState as S;
    match (from, mv) {
        (S::Offered, TakeoverMove::Accept(f)) => {
            if f.same_session_as_offer {
                return Err(Refusal::with_message(
                    Code::BadInput,
                    "A session can't take over its own work.",
                ));
            }
            if !f.session_may_write {
                return refuse(Code::SessionOver);
            }
            if !f.offered_until.is_after(f.now) || f.held_by_third_session {
                return refuse(Code::TakeoverGone);
            }
            Ok(S::Accepted)
        }
        (S::Accepted | S::Confirmed | S::Cancelled, TakeoverMove::Accept(_)) => {
            refuse(Code::TakeoverGone)
        }
        (
            S::Accepted,
            TakeoverMove::Confirm {
                by_new_session: true,
            },
        ) => Ok(S::Confirmed),
        // "200 for the same caller".
        (
            S::Confirmed,
            TakeoverMove::Confirm {
                by_new_session: true,
            },
        ) => Ok(S::Confirmed),
        (_, TakeoverMove::Confirm { .. }) => refuse(Code::TakeoverGone),
        (
            S::Offered,
            TakeoverMove::Cancel {
                by_offerer_or_old_session: true,
            },
        ) => Ok(S::Cancelled),
        (
            S::Cancelled,
            TakeoverMove::Cancel {
                by_offerer_or_old_session: true,
            },
        ) => Ok(S::Cancelled),
        (
            _,
            TakeoverMove::Cancel {
                by_offerer_or_old_session: false,
            },
        ) => refuse(Code::NotAllowed),
        (_, TakeoverMove::Cancel { .. }) => refuse(Code::TakeoverGone),
        (S::Offered, TakeoverMove::Lapse { offer_left: false }) => Ok(S::Cancelled),
        (S::Offered, TakeoverMove::Lapse { offer_left: true }) => refuse(Code::TakeoverOpen),
        (S::Cancelled, TakeoverMove::Lapse { .. }) => Ok(S::Cancelled),
        (S::Accepted | S::Confirmed, TakeoverMove::Lapse { .. }) => refuse(Code::TakeoverGone),
    }
}

/// Until the new session confirms, the edit hook refuses its edits and says what to send
/// (plan 01, 3.7 "Confirming"). `mine`: the state of the takeover this session accepted, if any.
pub fn edits_wait_for_confirm(mine: Option<TakeoverState>) -> bool {
    mine == Some(TakeoverState::Accepted)
}

/// A restatement alone cannot release the test gate.
pub fn edits_wait_for_tests(mine: Option<TakeoverState>, tests_seen: bool) -> bool {
    !tests_seen
        && matches!(
            mine,
            Some(TakeoverState::Accepted | TakeoverState::Confirmed)
        )
}

pub fn tests_required(command: &str) -> Refusal {
    Refusal::with_message(Code::WrongState, format!("Run the tests first: {command}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;
    use crate::people::Role;

    #[test]
    fn restating_does_not_release_the_test_gate() {
        assert!(!edits_wait_for_tests(None, false));
        for &state in TakeoverState::ALL {
            assert!(!edits_wait_for_tests(Some(state), true));
            assert_eq!(
                edits_wait_for_tests(Some(state), false),
                matches!(state, TakeoverState::Accepted | TakeoverState::Confirmed)
            );
        }
    }

    fn actor(surface: Surface, role: Role, is_holders_person: bool) -> Actor {
        Actor {
            surface,
            role: Some(role),
            is_holders_person,
            is_sender: false,
        }
    }

    #[test]
    fn a_live_claim_is_offered_only_by_its_person_or_an_admin_in_the_browser() {
        let live = Some(ClaimStatus::Live);
        assert!(may_offer(live, false, &actor(Surface::Command, Role::Member, true)).is_ok());
        assert!(may_offer(live, false, &actor(Surface::Browser, Role::Admin, false)).is_ok());
        assert_eq!(
            may_offer(live, false, &actor(Surface::App, Role::Admin, false))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        assert_eq!(
            may_offer(live, false, &actor(Surface::Browser, Role::Member, false))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        // No tool takes work from a live session, even its own person's agent.
        assert_eq!(
            may_offer(live, false, &actor(Surface::Agent, Role::Owner, true))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
    }

    #[test]
    fn a_paused_or_expired_claim_is_offered_by_any_member() {
        for status in [ClaimStatus::Paused, ClaimStatus::Expired] {
            assert!(
                may_offer(
                    Some(status),
                    false,
                    &actor(Surface::Agent, Role::Member, false)
                )
                .is_ok()
            );
            assert_eq!(
                may_offer(
                    Some(status),
                    true,
                    &actor(Surface::Browser, Role::Owner, false)
                )
                .unwrap_err()
                .code,
                Code::TakeoverOpen
            );
        }
        let outsider = Actor {
            surface: Surface::Browser,
            role: None,
            is_holders_person: false,
            is_sender: false,
        };
        assert_eq!(
            may_offer(Some(ClaimStatus::Paused), false, &outsider)
                .unwrap_err()
                .code,
            Code::NotMember
        );
        assert_eq!(
            may_offer(None, false, &actor(Surface::Browser, Role::Owner, false))
                .unwrap_err()
                .code,
            Code::WrongState
        );
    }

    fn accept() -> AcceptFacts {
        AcceptFacts {
            offered_until: Millis(100),
            now: Millis(50),
            same_session_as_offer: false,
            session_may_write: true,
            held_by_third_session: false,
        }
    }

    /// Plan 01, 3.12: the offer is accepted, a retry changes nothing, a third session gets 409.
    #[test]
    fn an_offer_is_accepted_once() {
        let accepted =
            takeover_step(TakeoverState::Offered, TakeoverMove::Accept(accept())).unwrap();
        assert_eq!(accepted, TakeoverState::Accepted);
        assert_eq!(
            takeover_step(accepted, TakeoverMove::Accept(accept()))
                .unwrap_err()
                .code,
            Code::TakeoverGone
        );
        let late = AcceptFacts {
            now: Millis(100),
            ..accept()
        };
        assert_eq!(
            takeover_step(TakeoverState::Offered, TakeoverMove::Accept(late))
                .unwrap_err()
                .code,
            Code::TakeoverGone
        );
        let third = AcceptFacts {
            held_by_third_session: true,
            ..accept()
        };
        assert_eq!(
            takeover_step(TakeoverState::Offered, TakeoverMove::Accept(third))
                .unwrap_err()
                .code,
            Code::TakeoverGone
        );
        let own = AcceptFacts {
            same_session_as_offer: true,
            ..accept()
        };
        assert_eq!(
            takeover_step(TakeoverState::Offered, TakeoverMove::Accept(own))
                .unwrap_err()
                .code,
            Code::BadInput
        );
        assert!(edits_wait_for_confirm(Some(accepted)));
        let confirmed = takeover_step(
            accepted,
            TakeoverMove::Confirm {
                by_new_session: true,
            },
        )
        .unwrap();
        assert!(!edits_wait_for_confirm(Some(confirmed)));
        assert_eq!(
            takeover_step(
                confirmed,
                TakeoverMove::Confirm {
                    by_new_session: true
                }
            ),
            Ok(TakeoverState::Confirmed)
        );
        assert_eq!(
            takeover_step(
                accepted,
                TakeoverMove::Confirm {
                    by_new_session: false
                }
            )
            .unwrap_err()
            .code,
            Code::TakeoverGone
        );
    }

    #[test]
    fn an_offer_reads_expired_once_its_time_is_up() {
        let until = Millis(100);
        assert_eq!(
            takeover_status_at(TakeoverState::Offered, until, Millis(99)),
            TakeoverStatus::Offered
        );
        // The deadline itself has passed, as in `offered_until > now`.
        assert_eq!(
            takeover_status_at(TakeoverState::Offered, until, Millis(100)),
            TakeoverStatus::Expired
        );
        // Only an offer lapses: an accepted takeover stays accepted after the offer's time.
        assert_eq!(
            takeover_status_at(TakeoverState::Accepted, until, Millis(500)),
            TakeoverStatus::Accepted
        );
        for &state in TakeoverState::ALL {
            let status = takeover_status(state, true);
            assert_eq!(status.as_str(), state.as_str());
        }
    }

    #[test]
    fn a_lapsed_offer_makes_room_for_the_next() {
        assert_eq!(
            takeover_step(
                TakeoverState::Offered,
                TakeoverMove::Lapse { offer_left: false }
            ),
            Ok(TakeoverState::Cancelled)
        );
        assert_eq!(
            takeover_step(
                TakeoverState::Offered,
                TakeoverMove::Lapse { offer_left: true }
            )
            .unwrap_err()
            .code,
            Code::TakeoverOpen
        );
        assert_eq!(
            takeover_step(
                TakeoverState::Accepted,
                TakeoverMove::Lapse { offer_left: false }
            )
            .unwrap_err()
            .code,
            Code::TakeoverGone
        );
    }

    #[test]
    fn offers_on_this_machine_wait_longer_than_on_the_team() {
        assert_eq!(LOCAL_OFFER_LIFETIME, Millis::hours(24));
        assert_eq!(TEAM_OFFER_LIFETIME, Millis::minutes(15));
    }

    #[test]
    fn only_an_open_offer_is_cancelled() {
        assert_eq!(
            takeover_step(
                TakeoverState::Offered,
                TakeoverMove::Cancel {
                    by_offerer_or_old_session: true
                }
            ),
            Ok(TakeoverState::Cancelled)
        );
        assert_eq!(
            takeover_step(
                TakeoverState::Offered,
                TakeoverMove::Cancel {
                    by_offerer_or_old_session: false
                }
            )
            .unwrap_err()
            .code,
            Code::NotAllowed
        );
        assert_eq!(
            takeover_step(
                TakeoverState::Accepted,
                TakeoverMove::Cancel {
                    by_offerer_or_old_session: true
                }
            )
            .unwrap_err()
            .code,
            Code::TakeoverGone
        );
    }
}
