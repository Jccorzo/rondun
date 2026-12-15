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
