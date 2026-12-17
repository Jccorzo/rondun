//! Teams whose cloud ended (402 `cloud_ended`, `rules::people::may_use_cloud`): what this
//! machine has for them waits.
//!
//! The answer is not a refusal of the row: outbox rows, pending moves, checkpoint uploads and
//! project file pushes of that team stay as they are (`pending`, `waiting`), and go once the
//! cloud is on again. Reads of the team keep working. Each team's wait is one [`Backoff`], like
//! the sending loop's after no answer: the team is tried again after 1 second, then twice as
//! long each time, up to 5 minutes, so a team whose trial ended costs one request now and then,
//! never a tight loop. A send that goes through ends the wait, as does `GET /v0/me` saying the
//! team's cloud may send again.

use crate::backoff::Backoff;
use api::{ErrorBody, TeamId};
use rules::Millis;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Why a team waits, and until when.
#[derive(Clone, Debug, PartialEq)]
pub struct CloudWait {
    /// The server's answer, with its words (`rules::people::CLOUD_ENDED_TEAM`).
    pub why: ErrorBody,
    /// When the server first said so (this machine's clock).
    pub since: Millis,
    backoff: Backoff,
}

/// The teams that wait, kept by the core for as long as it runs.
#[derive(Debug, Default)]
pub struct CloudWaits {
    teams: Mutex<BTreeMap<TeamId, CloudWait>>,
}

impl CloudWaits {
    fn teams(&self) -> std::sync::MutexGuard<'_, BTreeMap<TeamId, CloudWait>> {
        self.teams.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The server answered 402 `cloud_ended` for something of `team`: it waits.
    pub fn ended(&self, team: &TeamId, why: ErrorBody, now: Millis) {
        let mut teams = self.teams();
        let wait = teams.entry(team.clone()).or_insert_with(|| CloudWait {
            why: why.clone(),
            since: now,
            backoff: Backoff::default(),
        });
        wait.why = why;
        wait.backoff.failed(now);
    }

    /// Whether something of `team` may be sent at `now`: it does not wait, or its next try is
    /// due.
    pub fn may_send(&self, team: &TeamId, now: Millis) -> bool {
        self.teams().get(team).is_none_or(|w| w.backoff.due(now))
    }

    /// Something of `team` went through, or the server says its cloud is on: the wait ends.
    pub fn ended_wait(&self, team: &TeamId) {
        self.teams().remove(team);
    }

    /// Why `team` waits, if it does.
    pub fn why(&self, team: &TeamId) -> Option<CloudWait> {
        self.teams().get(team).cloned()
    }

    /// Every team that waits.
    pub fn all(&self) -> Vec<(TeamId, CloudWait)> {
        self.teams()
            .iter()
            .map(|(t, w)| (t.clone(), w.clone()))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.teams().is_empty()
    }
}

/// Whether an answer's body is `cloud_ended`.
pub fn is_cloud_ended(body: &ErrorBody) -> bool {
    body.error.code.known() == Some(rules::Code::CloudEnded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_team_waits_longer_each_time_and_a_send_ends_it() {
        let waits = CloudWaits::default();
        let team = TeamId::new("acme");
        let t = Millis(1_000_000);
        assert!(waits.may_send(&team, t));
        let why = ErrorBody::from_refusal(&rules::Refusal::new(rules::Code::CloudEnded), None);
        assert!(is_cloud_ended(&why));
        waits.ended(&team, why.clone(), t);
        assert!(!waits.may_send(&team, t));
        assert!(waits.may_send(&team, t + Millis::SECOND));
        waits.ended(&team, why.clone(), t);
        assert!(!waits.may_send(&team, t + Millis::SECOND));
        assert!(waits.may_send(&team, t + Millis(2_000)));
        assert_eq!(waits.why(&team).unwrap().since, t);
        assert!(waits.may_send(&TeamId::new("other"), t));
        waits.ended_wait(&team);
        assert!(waits.may_send(&team, t) && waits.is_empty());
    }
}
