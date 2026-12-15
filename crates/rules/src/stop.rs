//! A stop belongs to one interruption of a session. Another turn can open a new stop.
use crate::refusal::refuse;
use crate::session::{PauseReason, SessionWord};
use crate::{Code, Millis, Refusal, closed_list};

closed_list! {
    pub enum StopKind("stop_kind") {
        Limit = "limit", "usage limit",
        Billing = "billing", "billing",
        Error = "error", "error",
        LeaseRanOut = "lease", "no news",
    }
}

closed_list! {
    pub enum StopState("stop_state") {
        Open = "open", "Stopped",
        Continued = "continued", "Continued elsewhere",
        Resumed = "resumed", "Working again",
        Dropped = "dropped", "Dismissed",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopMove<'a> {
    Continue { takeover: &'a str },
    Resume,
    Drop,
}

pub fn stop_step(from: StopState, action: StopMove<'_>) -> Result<StopState, Refusal> {
    if from != StopState::Open {
        return refuse(Code::WrongState);
    }
    match action {
        StopMove::Continue { takeover } if takeover.trim().is_empty() => refuse(Code::BadInput),
        StopMove::Continue { .. } => Ok(StopState::Continued),
        StopMove::Resume => Ok(StopState::Resumed),
        StopMove::Drop => Ok(StopState::Dropped),
    }
}

/// Use the word read with the current lease, including a pause whose lease ran out.
pub fn stop_of(word: SessionWord, pause: Option<PauseReason>) -> Option<StopKind> {
    match word {
        SessionWord::Stopped => Some(match pause? {
            PauseReason::RateLimit => StopKind::Limit,
            PauseReason::Billing => StopKind::Billing,
            PauseReason::Error => StopKind::Error,
            // A deliberate pause is counted once in the ledger, without a stop notification.
            PauseReason::Person => return None,
        }),
        SessionWord::Quiet => Some(StopKind::LeaseRanOut),
        SessionWord::Working
        | SessionWord::Waiting
        | SessionWord::Ended
        | SessionWord::TakenOver => None,
    }
}

pub fn should_notify(state: StopState, notified_at: Option<Millis>) -> bool {
    state == StopState::Open && notified_at.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    #[test]
    fn each_stop_closes_once() {
        for &from in StopState::ALL {
            assert_eq!(should_notify(from, None), from == StopState::Open);
            assert!(!should_notify(from, Some(Millis::ZERO)));
            for (action, to) in [
                (StopMove::Continue { takeover: "t" }, StopState::Continued),
                (StopMove::Resume, StopState::Resumed),
                (StopMove::Drop, StopState::Dropped),
            ] {
                let result = stop_step(from, action);
                if from == StopState::Open {
                    assert_eq!(result.unwrap(), to);
                } else {
                    assert_eq!(result.unwrap_err().code, Code::WrongState);
                }
            }
        }
        assert!(stop_step(StopState::Open, StopMove::Continue { takeover: "" }).is_err());
    }

    #[test]
    fn only_stopped_and_quiet_open_stops() {
        for &word in SessionWord::ALL {
            for (reason, kind) in [
                (None, None),
                (Some(PauseReason::RateLimit), Some(StopKind::Limit)),
                (Some(PauseReason::Billing), Some(StopKind::Billing)),
                (Some(PauseReason::Error), Some(StopKind::Error)),
                (Some(PauseReason::Person), None),
            ] {
                let expected = match word {
                    SessionWord::Stopped => kind,
                    SessionWord::Quiet => Some(StopKind::LeaseRanOut),
                    _ => None,
                };
                assert_eq!(stop_of(word, reason), expected);
            }
        }
    }
}
