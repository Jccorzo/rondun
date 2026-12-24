//! A tally belongs to the UTC week of its event.
use crate::{Result, Store};
use rules::{
    ClosedList, Millis,
    ledger::{TallyKind, week_of},
};
use rusqlite::{Transaction, params};

/// Adds one, inside the write that made the event counted.
pub(crate) fn add(
    tx: &Transaction<'_>,
    repository: &str,
    kind: TallyKind,
    at: Millis,
) -> Result<()> {
    tx.execute(
        "INSERT INTO tallies(week,repository_id,kind,n) VALUES (?1,?2,?3,1)
        ON CONFLICT(week,repository_id,kind) DO UPDATE SET n=n+1",
        params![week_of(at), repository, kind.as_str()],
    )?;
    Ok(())
}

impl Store {
    pub fn tally(&mut self, repository: &str, kind: TallyKind, at: Millis) -> Result<()> {
        self.write(at, |tx| add(tx, repository, kind, at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    #[test]
    fn tallies_add_within_a_week() {
        let mut db = store();
        let r = repo(&mut db);
        for day in [0, 0, 7] {
            db.tally(&r.id, TallyKind::EditWarning, T0 + Millis::days(day))
                .unwrap();
        }
        let result: (i64, i64) = db
            .conn()
            .query_row("SELECT count(*),max(n) FROM tallies", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(result, (2, 2));
    }
}

/// A stop, for the weekly counts: no session text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopFact {
    pub kind: rules::stop::StopKind,
    pub state: rules::stop::StopState,
    pub stopped_at: Millis,
    /// When work went on: the continuing tool's first tool call (or its session's start), or
    /// the stopped session's next activity.
    pub back_at: Option<Millis>,
    /// The tool that continued it.
    pub continued_with: Option<rules::session::Agent>,
}

/// What the weekly counts are made of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerFacts {
    pub stops: Vec<StopFact>,
    /// Week, kind, count; summed over repositories.
    pub tallies: Vec<(String, TallyKind, u32)>,
    /// When the person made each link between sessions, but those they took back.
    pub links: Vec<Millis>,
}

impl Store {
    /// Stops and links since `since`, and tallies of `first_week` and later. A link counts for
    /// the repository of the session that stopped.
    pub fn ledger_facts(
        &mut self,
        since: Millis,
        first_week: &str,
        repository: Option<&str>,
        now: Millis,
    ) -> Result<LedgerFacts> {
        self.read(now, |tx| {
            let mut q = tx.prepare(
                "SELECT st.kind, st.state, st.stopped_at,
                   CASE st.state
                     WHEN 'continued' THEN coalesce(
                       (SELECT min(l.first_tool_at) FROM launches l WHERE l.takeover_id = st.takeover_id),
                       ts.started_at)
                     WHEN 'resumed' THEN st.ended_at END,
                   CASE WHEN st.state = 'continued' THEN coalesce(
                     (SELECT l.agent FROM launches l WHERE l.takeover_id = st.takeover_id
                      ORDER BY l.started_at DESC LIMIT 1),
                     ts.agent) END
                 FROM stops st
                   LEFT JOIN takeovers t ON t.id = st.takeover_id
                   LEFT JOIN sessions ts ON ts.id = t.to_session
                 WHERE st.stopped_at >= ?1
                   AND (?2 IS NULL OR st.session_id IN (SELECT id FROM sessions WHERE repository_id = ?2))
                 ORDER BY st.stopped_at",
            )?;
            let rows = q.query_map(rusqlite::params![since.0, repository], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })?;
            let mut stops = Vec::new();
            for row in rows {
                let (kind, state, at, back, agent) = row?;
                stops.push(StopFact {
                    kind: kind.parse()?,
                    state: state.parse()?,
                    stopped_at: Millis(at),
                    back_at: back.map(Millis),
                    continued_with: agent.map(|a| a.parse()).transpose()?,
                });
            }
            let mut q = tx.prepare(
                "SELECT week, kind, sum(n) FROM tallies
                 WHERE week >= ?1 AND (?2 IS NULL OR repository_id = ?2) GROUP BY week, kind",
            )?;
            let rows = q.query_map(rusqlite::params![first_week, repository], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u32>(2)?,
                ))
            })?;
            let mut tallies = Vec::new();
            for row in rows {
                let (week, kind, n) = row?;
                tallies.push((week, kind.parse()?, n));
            }
            let mut q = tx.prepare(
                "SELECT l.at FROM session_links l JOIN sessions s ON s.id = l.from_session
                 WHERE l.state = 'linked' AND l.at >= ?1
                   AND (?2 IS NULL OR s.repository_id = ?2)
                 UNION ALL
                 -- Those made here with a session of another machine.
                 SELECT at FROM team_links
                 WHERE state = 'linked' AND sent = 'linked' AND at >= ?1
                   AND (?2 IS NULL OR repository_id = ?2)",
            )?;
            let links = q
                .query_map(rusqlite::params![since.0, repository], |r| {
                    Ok(Millis(r.get(0)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(LedgerFacts {
                stops,
                tallies,
                links,
            })
        })
    }
}
