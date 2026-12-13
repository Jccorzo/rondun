//! Work items (plan 01, 3.5): only what the tracker says and whether a person holds the item
//! back are stored; the status is `item_status`, read from the view.

use crate::error::word;
use crate::{Result, Store, new_id};
use rules::claim::ClaimStatus;
use rules::item::{Intake, ItemMove, ItemStatus, Source, TrackerOutcome, TrackerState, item_step};
use rules::repository::ShareStatus;
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Row, Transaction, params};

/// An item, read with its status, its holder and its share status now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemRow {
    pub id: String,
    pub repository_id: String,
    pub source: Source,
    pub number: Option<i64>,
    pub title: String,
    pub tracker: TrackerState,
    pub intake: Intake,
    pub version: i64,
    pub created_at: Millis,
    /// The held claim, its session and its status, if any.
    pub claim_id: Option<String>,
    pub holder: Option<String>,
    pub claim_status: Option<ClaimStatus>,
    pub lease_until: Option<Millis>,
    pub status: ItemStatus,
    pub share: ShareStatus,
}

const COLUMNS: &str = "id, repository_id, source, number, title, tracker_state, intake, version, created_at, claim_id, holder, claim_status, lease_until, status, share";

fn from_row(r: &Row<'_>) -> Result<ItemRow> {
    Ok(ItemRow {
        id: r.get(0)?,
        repository_id: r.get(1)?,
        source: word(&r.get::<_, String>(2)?)?,
        number: r.get(3)?,
        title: r.get(4)?,
        tracker: word(&r.get::<_, String>(5)?)?,
        intake: word(&r.get::<_, String>(6)?)?,
        version: r.get(7)?,
        created_at: Millis(r.get(8)?),
        claim_id: r.get(9)?,
        holder: r.get(10)?,
        claim_status: r
            .get::<_, Option<String>>(11)?
            .map(|w| word(&w))
            .transpose()?,
        lease_until: r.get::<_, Option<i64>>(12)?.map(Millis),
        status: word(&r.get::<_, String>(13)?)?,
        share: word(&r.get::<_, String>(14)?)?,
    })
}

pub(crate) fn get(tx: &Transaction<'_>, id: &str) -> Result<ItemRow> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM temp.item_now WHERE id = ?1"
    ))?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(r) => from_row(r),
        None => Err(Refusal::with_message(Code::NotFound, "No such item.").into()),
    }
}

pub(crate) fn list(tx: &Transaction<'_>, repository: &str) -> Result<Vec<ItemRow>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM temp.item_now WHERE repository_id = ?1
         ORDER BY status = 'done', number IS NULL, number, created_at, id"
    ))?;
    let mut rows = stmt.query([repository])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(from_row(r)?);
    }
    Ok(out)
}

/// Makes a local item (work without a ticket), open.
pub(crate) fn create_local(
    tx: &Transaction<'_>,
    repository: &str,
    title: &str,
    started_by: Option<&str>,
    now: Millis,
) -> Result<String> {
    rules::item::check_title(title)?;
    let id = new_id();
    tx.execute(
        "INSERT INTO items (id, repository_id, source, title, created_at, started_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            repository,
            Source::Local.as_str(),
            title,
            now.0,
            started_by
        ],
    )?;
    Ok(id)
}

/// Finds an item by issue number (`42`, `#42`) or id.
pub(crate) fn find(tx: &Transaction<'_>, repository: &str, reference: &str) -> Result<ItemRow> {
    let number = reference.trim_start_matches('#').parse::<i64>().ok();
    let id: Option<String> = match number {
        Some(n) => tx
            .query_row(
                "SELECT id FROM items WHERE repository_id = ?1 AND number = ?2",
                params![repository, n],
                |r| r.get(0),
            )
            .optional()?,
        None => tx
            .query_row(
                "SELECT id FROM items WHERE repository_id = ?1 AND id = ?2",
                params![repository, reference],
                |r| r.get(0),
            )
            .optional()?,
    };
    match id {
        Some(id) => get(tx, &id),
        None => Err(Refusal::with_message(
            Code::NotFound,
            format!("No item {reference} in this repository on this machine."),
        )
        .into()),
    }
}

impl Store {
    /// An item with its status now.
    pub fn item(&mut self, id: &str, now: Millis) -> Result<ItemRow> {
        self.read(now, |tx| get(tx, id))
    }

    /// An item by issue number (`42`, `#42`) or id.
    pub fn item_by_ref(
        &mut self,
        repository: &str,
        reference: &str,
        now: Millis,
    ) -> Result<ItemRow> {
        self.read(now, |tx| find(tx, repository, reference))
    }

    /// A repository's items, open ones first.
    pub fn items(&mut self, repository: &str, now: Millis) -> Result<Vec<ItemRow>> {
        self.read(now, |tx| list(tx, repository))
    }

    /// Makes a local item, for work without a ticket named by a person.
    pub fn add_local_item(&mut self, repository: &str, title: &str, now: Millis) -> Result<String> {
        self.write(now, |tx| create_local(tx, repository, title, None, now))
    }

    /// Adds or updates a GitHub issue as its tracker reports it. Applied only when newer than
    /// what is stored (`WHERE excluded.tracker_updated_at > items.tracker_updated_at`). Returns
    /// the item's id.
    pub fn upsert_issue(
        &mut self,
        repository: &str,
        number: i64,
        title: &str,
        state: TrackerState,
        updated_at: Millis,
        now: Millis,
    ) -> Result<String> {
        self.write(now, |tx| {
            rules::item::check_title(title)?;
            let stored: Option<(String, String, String, i64)> = tx
                .query_row(
                    "SELECT id, tracker_state, intake, tracker_updated_at FROM items
                     WHERE repository_id = ?1 AND number = ?2",
                    params![repository, number],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let from = rules::item::ItemFacts {
                tracker: stored
                    .as_ref()
                    .map(|s| word(&s.1))
                    .transpose()?
                    .unwrap_or(TrackerState::Open),
                intake: stored
                    .as_ref()
                    .map(|s| word(&s.2))
                    .transpose()?
                    .unwrap_or(Intake::Open),
            };
            let outcome = item_step(
                from,
                ItemMove::Tracker {
                    state,
                    updated_at,
                    stored_updated_at: stored.as_ref().map(|s| Millis(s.3)),
                },
            )?;
            if let TrackerOutcome::Applied(facts) = outcome {
                tx.execute(
                    "INSERT INTO items (id, repository_id, source, number, title, tracker_state,
                       tracker_updated_at, created_at)
                     VALUES (?1, ?2, 'github', ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT (repository_id, number) DO UPDATE SET
                       title = excluded.title, tracker_state = excluded.tracker_state,
                       tracker_updated_at = excluded.tracker_updated_at
                     WHERE excluded.tracker_updated_at > items.tracker_updated_at",
                    params![
                        new_id(),
                        repository,
                        number,
                        title,
                        facts.tracker.as_str(),
                        updated_at.0,
                        now.0
                    ],
                )?;
            }
            Ok(tx.query_row(
                "SELECT id FROM items WHERE repository_id = ?1 AND number = ?2",
                params![repository, number],
                |r| r.get(0),
            )?)
        })
    }

    /// Adds an open GitHub issue known at `now`, for tests and the command.
    pub fn add_issue(
        &mut self,
        repository: &str,
        number: i64,
        title: &str,
        now: Millis,
    ) -> Result<String> {
        self.upsert_issue(repository, number, title, TrackerState::Open, now, now)
    }

    /// Closes a local item: `WHERE source = 'local' AND tracker_state = 'open'`.
    pub fn close_local_item(&mut self, id: &str, now: Millis) -> Result<ItemRow> {
        self.write(now, |tx| {
            let item = get(tx, id)?;
            let outcome = item_step(
                rules::item::ItemFacts {
                    tracker: item.tracker,
                    intake: item.intake,
                },
                ItemMove::CloseLocal {
                    source: item.source,
                },
            )?;
            let TrackerOutcome::Applied(facts) = outcome else {
                return Ok(item);
            };
            let n = tx.execute(
                "UPDATE items SET tracker_state = ?1, version = version + 1
                 WHERE id = ?2 AND source = 'local' AND tracker_state = 'open'",
                params![facts.tracker.as_str(), id],
            )?;
            if n != 1 {
                return Err(Refusal::new(Code::Stale).into());
            }
            get(tx, id)
        })
    }

    /// Holds an item back, or opens it again, with the version the person saw.
    pub fn set_intake(
        &mut self,
        id: &str,
        intake: Intake,
        seen_version: i64,
        now: Millis,
    ) -> Result<ItemRow> {
        self.write(now, |tx| {
            let item = get(tx, id)?;
            item_step(
                rules::item::ItemFacts {
                    tracker: item.tracker,
                    intake: item.intake,
                },
                ItemMove::SetIntake {
                    intake,
                    seen_version,
                    current_version: item.version,
                },
            )?;
            let n = tx.execute(
                "UPDATE items SET intake = ?1, version = version + 1 WHERE id = ?2 AND version = ?3",
                params![intake.as_str(), id, seen_version],
            )?;
            if n != 1 {
                return Err(Refusal::new(Code::Stale).into());
            }
            get(tx, id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;

    #[test]
    fn an_older_tracker_update_changes_nothing() {
        let mut s = store();
        let r = repo(&mut s);
        let id = s
            .upsert_issue(&r.id, 42, "Login", TrackerState::Open, T0, T0)
            .unwrap();
        let later = T0 + Millis::MINUTE;
        s.upsert_issue(&r.id, 42, "Login page", TrackerState::Closed, later, later)
            .unwrap();
        // A late copy of the first state.
        s.upsert_issue(&r.id, 42, "Login", TrackerState::Open, T0, later)
            .unwrap();
        let item = s.item(&id, later).unwrap();
        assert_eq!(item.title, "Login page");
        assert_eq!(item.status, ItemStatus::Done);
        assert_eq!(s.item_by_ref(&r.id, "#42", later).unwrap().id, id);
    }

    #[test]
    fn intake_needs_the_version_seen_and_only_local_items_close_here() {
        let mut s = store();
        let r = repo(&mut s);
        let gh = s.add_issue(&r.id, 1, "Issue", T0).unwrap();
        assert_eq!(
            s.close_local_item(&gh, T0).unwrap_err().code(),
            Some(Code::NotAllowed)
        );
        let local = s.add_local_item(&r.id, "Notes page", T0).unwrap();
        let held = s.set_intake(&local, Intake::Held, 1, T0).unwrap();
        assert_eq!(held.status, ItemStatus::Held);
        assert_eq!(
            s.set_intake(&local, Intake::Open, 1, T0)
                .unwrap_err()
                .code(),
            Some(Code::Stale)
        );
        let closed = s.close_local_item(&local, T0).unwrap();
        assert_eq!(closed.status, ItemStatus::Done);
        assert_eq!(
            s.close_local_item(&local, T0).unwrap_err().code(),
            Some(Code::ItemClosed)
        );
    }
}
