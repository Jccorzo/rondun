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
/// - Only one open offer per item (`takeovers_one_offer`).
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
    }
}

/// Until the new session confirms, the edit hook refuses its edits and says what to send
/// (plan 01, 3.7 "Confirming"). `mine`: the state of the takeover this session accepted, if any.
pub fn edits_wait_for_confirm(mine: Option<TakeoverState>) -> bool {
    mine == Some(TakeoverState::Accepted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people::Role;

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
