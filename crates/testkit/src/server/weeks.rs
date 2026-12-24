//! The week's counts of a machine (`team_week_counts_put`). As the server, it takes only the
//! fields it knows: from before links ([`FakeServer::set_links`]) it refuses the whole week that
//! names their number, with no words of rondun's in the answer.

use super::*;

/// What each machine sent last, by its repository, its id and the week.
pub(super) type Weeks = HashMap<(RepositoryId, MachineId, String), LedgerWeek>;

impl FakeServer {
    /// The week's counts of a repository that a machine sent last.
    pub fn week_counts(
        &self,
        machine: &MachineId,
        repository: &RepositoryId,
        week: &str,
    ) -> Option<LedgerWeek> {
        let key = (repository.clone(), machine.clone(), week.to_owned());
        self.with(|w| w.weeks.get(&key).cloned())
    }
}

pub(super) fn put(
    w: &mut World,
    caller: &Caller,
    repository: &RepositoryId,
    week: &str,
    body: &[u8],
    now: Millis,
) -> Answer {
    let named = |v: serde_json::Value| v["counts"].get("links").is_some();
    if w.links.off && parse(body).is_ok_and(named) {
        return (422, "counts.links: unknown field `links`".into());
    }
    let sent: WeekCountsPut = match parse(body) {
        Ok(sent) => sent,
        Err(refused) => return refused,
    };
    if sent.machine != caller.machine || sent.counts.week != week {
        return refusal(Refusal::new(Code::BadInput));
    }
    let key = (repository.clone(), sent.machine, week.to_owned());
    w.weeks.insert(key, sent.counts.clone());
    (
        200,
        json(&One {
            server_time: now.into(),
            view: sent.counts,
        }),
    )
}
