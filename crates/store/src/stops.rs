//! Stop history follows the session in the same write as the event.
use crate::{Result, SessionRow, Store, new_id, sessions};
use rules::{
    ClosedList, Millis,
    stop::{self, StopMove, StopState},
};
use rusqlite::{Transaction, params};

pub(crate) fn close(
    tx: &Transaction<'_>,
    session: &str,
    action: StopMove<'_>,
    now: Millis,
) -> Result<bool> {
    let next = stop::stop_step(StopState::Open, action)?;
    let takeover = match action {
        StopMove::Continue { takeover } => Some(takeover),
        _ => None,
    };
    Ok(tx.execute(
        "UPDATE stops SET state=?1, ended_at=?2, takeover_id=?3
        WHERE session_id=?4 AND state='open'",
        params![next.as_str(), now.0, takeover, session],
    )? == 1)
}

pub(crate) fn observe(tx: &Transaction<'_>, s: &SessionRow, now: Millis) -> Result<()> {
    if let Some(kind) = stop::stop_of(s.word, s.pause_reason) {
        // The sequence also prevents a sweep from recreating a dismissed stop.
        let at = if kind == stop::StopKind::LeaseRanOut {
            now
        } else {
            s.last_event_at
        };
        // The person said its work went on in another session: nothing to notify.
        let notified = crate::session_links::is_continued(tx, s)?.then_some(now.0);
        tx.execute(
            "INSERT INTO stops(id,session_id,source_seq,kind,state,stopped_at,notified_at)
            VALUES (?1,?2,?3,?4,'open',?5,?6)
            ON CONFLICT(session_id) WHERE state='open' DO NOTHING
            ON CONFLICT(session_id,source_seq) DO NOTHING",
            params![
                new_id(),
                s.id,
                s.last_event_seq,
                kind.as_str(),
                at.0,
                notified
            ],
        )?;
    } else {
        let action = if s.state.is_open() {
            StopMove::Resume
        } else {
            StopMove::Drop
        };
        close(tx, &s.id, action, now)?;
    }
    Ok(())
}

impl Store {
    pub fn sweep_stops(&mut self, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            let mut q = tx.prepare(
                "SELECT id FROM temp.session_now
                WHERE machine_id=(SELECT id FROM machine WHERE one=1)
                AND (ended_at IS NULL OR id IN (SELECT session_id FROM stops WHERE state='open'))",
            )?;
            for id in q.query_map([], |r| r.get::<_, String>(0))? {
                observe(tx, &sessions::get(tx, &id?)?, now)?;
            }
            Ok(())
        })
    }

    /// Only the caller that changed this row should post the notification.
    pub fn stop_notified(&mut self, id: &str, now: Millis) -> Result<bool> {
        self.write(now, |tx| {
            Ok(tx.execute(
                "UPDATE stops SET notified_at=?1
            WHERE id=?2 AND state='open' AND notified_at IS NULL",
                params![now.0, id],
            )? == 1)
        })
    }

    pub fn drop_stop(&mut self, id: &str, now: Millis) -> Result<bool> {
        self.write(now, |tx| {
            let to = stop::stop_step(StopState::Open, StopMove::Drop)?;
            Ok(tx.execute(
                "UPDATE stops SET state=?1, ended_at=?2
                WHERE id=?3 AND state='open'",
                params![to.as_str(), now.0, id],
            )? == 1)
        })
    }

    pub fn stop(&mut self, id: &str, now: Millis) -> Result<api::views::StopView> {
        self.read(now, |tx| {
            let mut q = tx.prepare(
                "SELECT s.id,s.session_id,a.repository_id,a.agent,s.kind,s.state,
                        s.stopped_at,s.notified_at,s.ended_at,s.takeover_id
                 FROM stops s JOIN sessions a ON a.id=s.session_id WHERE s.id=?1",
            )?;
            let mut rows = q.query([id])?;
            let Some(r) = rows.next()? else {
                return Err(
                    rules::Refusal::with_message(rules::Code::NotFound, "No such stop.").into(),
                );
            };
            Ok(api::views::StopView {
                id: api::StopId(r.get(0)?),
                session: api::SessionId(r.get(1)?),
                repository: api::RepositoryId(r.get(2)?),
                agent: r
                    .get::<_, String>(3)?
                    .parse::<rules::session::Agent>()?
                    .into(),
                kind: r.get::<_, String>(4)?.parse::<stop::StopKind>()?.into(),
                state: r.get::<_, String>(5)?.parse::<StopState>()?.into(),
                stopped_at: api::Time(r.get(6)?),
                notified_at: r.get::<_, Option<i64>>(7)?.map(api::Time),
                ended_at: r.get::<_, Option<i64>>(8)?.map(api::Time),
                takeover: r.get::<_, Option<String>>(9)?.map(api::TakeoverId),
            })
        })
    }

    /// The stops that ask for the person: not those whose work went on in another session by
    /// their word.
    pub fn open_stops(&mut self, now: Millis) -> Result<Vec<api::views::StopView>> {
        self.read(now,|tx|{
            let mut q=tx.prepare_cached("SELECT s.id,s.session_id,a.repository_id,a.agent,s.kind,s.state,s.stopped_at,s.notified_at
                FROM stops s JOIN sessions a ON a.id=s.session_id WHERE s.state='open'
                ORDER BY s.stopped_at DESC,s.id")?;
            let continued=crate::session_links::continued(tx)?;
            let mut rows=q.query([])?;
            let mut out=Vec::new();
            while let Some(r)=rows.next()? {
                if continued.contains(&r.get::<_,String>(1)?) { continue; }
                out.push(api::views::StopView {
                    id:api::StopId(r.get(0)?),session:api::SessionId(r.get(1)?),repository:api::RepositoryId(r.get(2)?),
                    agent:r.get::<_,String>(3)?.parse::<rules::session::Agent>()?.into(),
                    kind:r.get::<_,String>(4)?.parse::<stop::StopKind>()?.into(),
                    state:r.get::<_,String>(5)?.parse::<StopState>()?.into(),
                    stopped_at:api::Time(r.get(6)?),notified_at:r.get::<_,Option<i64>>(7)?.map(api::Time),
                    ended_at:None,takeover:None,
                });
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{sessions::tests::event, test_support::*};
    use rules::{Millis, session::HookEvent, stop::StopKind};

    #[test]
    fn a_session_quiet_past_its_lease_gets_a_lease_stop_at_the_next_sweep() {
        let mut s = store();
        s.apply_event(&event(HookEvent::Prompt, 1), T0).unwrap();
        s.sweep_stops(T0).unwrap();
        assert!(s.open_stops(T0).unwrap().is_empty());
        let now = T0 + rules::repository::LEASE_DEFAULT + Millis::MINUTE;
        s.sweep_stops(now).unwrap();
        s.sweep_stops(now).unwrap();
        let stops = s.open_stops(now).unwrap();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0].kind.known(), Some(StopKind::LeaseRanOut));
        let id = stops[0].id.as_str();
        assert!(s.stop_notified(id, now).unwrap());
        assert!(!s.stop_notified(id, now).unwrap());
        assert!(s.drop_stop(id, now).unwrap());
        s.sweep_stops(now).unwrap();
        assert!(s.open_stops(now).unwrap().is_empty());
    }
}
