//! Dispatch jobs (release 3): the server starts an agent on a ready item (plan 01, 3.11).

use crate::refusal::{Code, Refusal, refuse};
use crate::{Millis, closed_list};

closed_list! {
    /// A job's stored state. At most one active (`queued`, `starting`, `running`) per item.
    pub enum JobState("job_state") {
        Queued = "queued", "Queued",
        Starting = "starting", "Starting",
        Running = "running", "Running",
        Finished = "finished", "Finished",
        Failed = "failed", "Failed",
        Cancelled = "cancelled", "Cancelled",
    }
}

impl JobState {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            JobState::Queued | JobState::Starting | JobState::Running
        )
    }
}

/// The most attempts a job gets (`CHECK (attempt BETWEEN 0 AND 3)`).
pub const MAX_ATTEMPTS: i32 = 3;

/// A move of a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobMove {
    /// A member, or the rule "ready and nobody took it": only when `item_status` is `ready`,
    /// under the item's lock. `none → queued`.
    Queue { item_ready: bool },
    /// A worker takes it (`FOR UPDATE SKIP LOCKED`, `not_before <= now()`, attempt + 1).
    /// `queued → starting`, or `starting | running → starting` when the old worker's lease
    /// passed (its session is revoked first), `WHERE attempt = $seen`.
    Start {
        not_before: Millis,
        worker_until: Option<Millis>,
        now: Millis,
        attempt: i32,
        seen_attempt: i32,
    },
    /// The same worker, when the agent's session claims. `starting → running`.
    Run { same_worker_and_attempt: bool },
    /// The same worker. `running → finished | failed`.
    Finish {
        same_worker_and_attempt: bool,
        failed: bool,
    },
    /// A member. `active → cancelled`; its session is revoked.
    Cancel,
}

/// The one function that moves a job. Returns the new state.
pub fn job_step(from: Option<JobState>, mv: JobMove) -> Result<JobState, Refusal> {
    use JobState as S;
    match (from, mv) {
        (None, JobMove::Queue { item_ready: true }) => Ok(S::Queued),
        (None, JobMove::Queue { item_ready: false }) => Err(Refusal::with_message(
            Code::WrongState,
            "Only a ready item is dispatched.",
        )),
        (
            Some(state),
            JobMove::Start {
                not_before,
                worker_until,
                now,
                attempt,
                seen_attempt,
            },
        ) => {
            if attempt != seen_attempt {
                return refuse(Code::Stale);
            }
            if attempt >= MAX_ATTEMPTS {
                return Err(Refusal::with_message(
                    Code::WrongState,
                    "This job used all its attempts.",
                ));
            }
            let ready = match state {
                S::Queued => !not_before.is_after(now),
                S::Starting | S::Running => worker_until.is_some_and(|until| !until.is_after(now)),
                _ => false,
            };
            if ready {
                Ok(S::Starting)
            } else {
                refuse(Code::WrongState)
            }
        }
        (
            Some(S::Starting),
            JobMove::Run {
                same_worker_and_attempt: true,
            },
        ) => Ok(S::Running),
        (
            Some(S::Running),
            JobMove::Finish {
                same_worker_and_attempt: true,
                failed,
            },
        ) => Ok(if failed { S::Failed } else { S::Finished }),
        (Some(S::Starting | S::Running), JobMove::Run { .. } | JobMove::Finish { .. }) => {
            refuse(Code::Stale)
        }
        (Some(state), JobMove::Cancel) if state.is_active() => Ok(S::Cancelled),
        _ => refuse(Code::WrongState),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_runs_through_its_states() {
        let q = job_step(None, JobMove::Queue { item_ready: true }).unwrap();
        assert!(job_step(None, JobMove::Queue { item_ready: false }).is_err());
        let start = JobMove::Start {
            not_before: Millis(0),
            worker_until: None,
            now: Millis(1),
            attempt: 0,
            seen_attempt: 0,
        };
        let s = job_step(Some(q), start).unwrap();
        assert_eq!(s, JobState::Starting);
        let r = job_step(
            Some(s),
            JobMove::Run {
                same_worker_and_attempt: true,
            },
        )
        .unwrap();
        assert_eq!(
            job_step(
                Some(r),
                JobMove::Finish {
                    same_worker_and_attempt: true,
                    failed: true
                }
            ),
            Ok(JobState::Failed)
        );
        assert_eq!(
            job_step(
                Some(r),
                JobMove::Finish {
                    same_worker_and_attempt: false,
                    failed: false
                }
            )
            .unwrap_err()
            .code,
            Code::Stale
        );
        assert_eq!(job_step(Some(r), JobMove::Cancel), Ok(JobState::Cancelled));
        assert!(job_step(Some(JobState::Finished), JobMove::Cancel).is_err());
    }

    #[test]
    fn a_stuck_worker_is_replaced_only_after_its_lease() {
        let early = JobMove::Start {
            not_before: Millis(0),
            worker_until: Some(Millis(10)),
            now: Millis(5),
            attempt: 1,
            seen_attempt: 1,
        };
        assert!(job_step(Some(JobState::Running), early).is_err());
        let late = JobMove::Start {
            not_before: Millis(0),
            worker_until: Some(Millis(10)),
            now: Millis(10),
            attempt: 1,
            seen_attempt: 1,
        };
        assert_eq!(
            job_step(Some(JobState::Running), late),
            Ok(JobState::Starting)
        );
        let raced = JobMove::Start {
            not_before: Millis(0),
            worker_until: Some(Millis(10)),
            now: Millis(10),
            attempt: 2,
            seen_attempt: 1,
        };
        assert_eq!(
            job_step(Some(JobState::Running), raced).unwrap_err().code,
            Code::Stale
        );
        let spent = JobMove::Start {
            not_before: Millis(0),
            worker_until: None,
            now: Millis(1),
            attempt: 3,
            seen_attempt: 3,
        };
        assert!(job_step(Some(JobState::Queued), spent).is_err());
    }
}
