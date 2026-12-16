//! Cards of the Sessions screen put aside (`rules::attention`): one row per card and subject,
//! with the mark of its subject when it was put aside and an optional time it ends. Reads give
//! every row; whether one is still aside is `rules::attention::still_aside`, decided by the
//! reader from the subject as it is then. Nothing is swept: a card that came back keeps its row
//! until it is put aside again or brought back.

use crate::{Result, Store};
use rules::attention::Card;
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::params;

/// One card put aside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsideRow {
    pub card: Card,
    pub subject: String,
    pub mark: String,
    pub until: Option<Millis>,
    pub at: Millis,
}

impl Store {
    /// Puts a card aside, or again with a new mark and time. Refuses a card that may not be put
    /// aside so ([`Card::may_put_aside`]: a stopped card only until a time).
    pub fn put_aside(
        &mut self,
        card: Card,
        subject: &str,
        mark: &str,
        until: Option<Millis>,
        now: Millis,
    ) -> Result<AsideRow> {
        if !card.may_put_aside(until) || subject.is_empty() {
            return Err(Refusal::new(Code::BadInput).into());
        }
        self.write(now, |tx| {
            tx.execute(
                "INSERT INTO asides (card, subject, mark, until, at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (card, subject)
                 DO UPDATE SET mark = excluded.mark, until = excluded.until, at = excluded.at",
                params![card.as_str(), subject, mark, until.map(|u| u.0), now.0],
            )?;
            Ok(())
        })?;
        Ok(AsideRow {
            card,
            subject: subject.to_owned(),
            mark: mark.to_owned(),
            until,
            at: now,
        })
    }

    /// Brings a card back: `false` when it was not put aside.
    pub fn bring_back(&mut self, card: Card, subject: &str, now: Millis) -> Result<bool> {
        self.write(now, |tx| {
            Ok(tx.execute(
                "DELETE FROM asides WHERE card = ?1 AND subject = ?2",
                params![card.as_str(), subject],
            )? == 1)
        })
    }

    /// Every card put aside, the last one first.
    pub fn asides(&mut self, now: Millis) -> Result<Vec<AsideRow>> {
        self.read(now, |tx| {
            let mut q = tx.prepare_cached(
                "SELECT card, subject, mark, until, at FROM asides ORDER BY at DESC, subject",
            )?;
            let rows = q
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter()
                .map(|(card, subject, mark, until, at)| {
                    Ok(AsideRow {
                        card: card.parse()?,
                        subject,
                        mark,
                        until: until.map(Millis),
                        at: Millis(at),
                    })
                })
                .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::store;

    #[test]
    fn a_card_is_put_aside_once_again_with_a_new_mark_and_brought_back() {
        let mut s = store();
        let t = Millis(1_000);
        s.put_aside(Card::YourTurn, "sess-1", "session:waiting:900", None, t)
            .unwrap();
        s.put_aside(
            Card::ShareOffer,
            "proj-1",
            "project:team-1",
            Some(Millis(9_000)),
            t,
        )
        .unwrap();
        // Again: one row, with the new mark.
        s.put_aside(
            Card::YourTurn,
            "sess-1",
            "session:waiting:950",
            None,
            Millis(2_000),
        )
        .unwrap();
        let rows = s.asides(Millis(2_000)).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].subject, "sess-1");
        assert_eq!(rows[0].mark, "session:waiting:950");
        assert_eq!(rows[1].until, Some(Millis(9_000)));
        // A row whose time passed is still read: the reader decides.
        assert_eq!(s.asides(Millis(10_000)).unwrap().len(), 2);

        assert!(
            s.bring_back(Card::YourTurn, "sess-1", Millis(3_000))
                .unwrap()
        );
        assert!(
            !s.bring_back(Card::YourTurn, "sess-1", Millis(3_000))
                .unwrap()
        );
        assert_eq!(s.asides(Millis(3_000)).unwrap().len(), 1);
    }

    #[test]
    fn a_card_that_cannot_be_put_aside_is_refused() {
        let mut s = store();
        for card in [Card::Stopped, Card::TwoVersions] {
            let e = s.put_aside(card, "x", "m", None, Millis(1)).unwrap_err();
            assert_eq!(e.code(), Some(Code::BadInput));
        }
        assert!(s.asides(Millis(1)).unwrap().is_empty());
        // A stopped card waits only until a time: its usage limit's reset.
        let e = s
            .put_aside(Card::TwoVersions, "x", "m", Some(Millis(9)), Millis(1))
            .unwrap_err();
        assert_eq!(e.code(), Some(Code::BadInput));
        let row = s
            .put_aside(Card::Stopped, "x", "m", Some(Millis(9)), Millis(1))
            .unwrap();
        assert_eq!(row.until, Some(Millis(9)));
        assert_eq!(s.asides(Millis(1)).unwrap().len(), 1);
        // The table refuses a word that is not a card.
        assert!(
            s.conn()
                .execute(
                    "INSERT INTO asides (card, subject, mark, at) VALUES ('nope', 'x', 'm', 1)",
                    [],
                )
                .is_err()
        );
    }
}
