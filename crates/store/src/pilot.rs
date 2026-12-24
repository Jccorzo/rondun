//! The pilot on this machine. The settings row is the home of the switch: `pilot_id` is set
//! while the machine is in the pilot, and sharing or a phase needs it (CHECK). What goes to the
//! product's server waits in `pilot_sends` until the server answers; a counts row is only made,
//! and only sent, while sharing is on. A team repository's week counts go through the outbox
//! instead ([`Store::queue_week_counts`]).
use crate::{Result, Store};
use api::MachineId;
use api::requests::{MinuteCount, WeekCountsPut};
use api::views::LedgerWeek;
use rules::ledger::{REFUSED_WEEK_AGAIN, RestatementGrade, TallyKind};
use rules::settings::PilotPhase;
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Transaction, params};

/// One send waiting for the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PilotSend {
    pub id: i64,
    pub pilot: String,
    pub forget: bool,
    /// The numbers, as JSON (`{}` for a forget).
    pub counts: String,
    /// Sent as the send's time: a retry carries the same.
    pub made_at: Millis,
}

/// Counts made while sharing was on and not sent yet are dropped when it goes off.
pub(crate) fn drop_unsent_counts(tx: &Transaction<'_>) -> Result<()> {
    tx.execute(
        "DELETE FROM pilot_sends WHERE kind = 'counts' AND sent_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM machine_settings
                           WHERE id = 1 AND share_counts = 'on' AND pilot_id = pilot_sends.pilot_id)",
        [],
    )?;
    Ok(())
}

fn pilot_id(tx: &Transaction<'_>) -> Result<Option<String>> {
    Ok(tx.query_row(
        "SELECT pilot_id FROM machine_settings WHERE id = 1",
        [],
        |r| r.get(0),
    )?)
}

impl Store {
    /// This machine's pilot id, while it is in the pilot.
    pub fn pilot_id(&mut self, now: Millis) -> Result<Option<String>> {
        self.read(now, pilot_id)
    }

    /// Joins with `pilot` (random, made by the caller) in the baseline week, sharing on. Refused
    /// when the machine is already in the pilot.
    pub fn pilot_join(&mut self, pilot: &str, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            let n = tx.execute(
                "UPDATE machine_settings SET pilot_id = ?1, share_counts = 'on',
                   pilot_phase = ?2, version = version + 1
                 WHERE id = 1 AND pilot_id IS NULL",
                params![pilot, PilotPhase::Baseline.as_str()],
            )?;
            if n != 1 {
                return Err(Refusal::with_message(
                    Code::WrongState,
                    "This computer is in the pilot already.",
                )
                .into());
            }
            Ok(())
        })
    }

    /// Moves the pilot's phase. Refused outside the pilot.
    pub fn pilot_phase(&mut self, phase: PilotPhase, now: Millis) -> Result<()> {
        if phase == PilotPhase::None {
            return Err(Refusal::with_message(Code::BadInput, "Use `rondun pilot leave`.").into());
        }
        self.write(now, |tx| {
            let n = tx.execute(
                "UPDATE machine_settings SET pilot_phase = ?1, version = version + 1
                 WHERE id = 1 AND pilot_id IS NOT NULL",
                [phase.as_str()],
            )?;
            if n != 1 {
                return Err(Refusal::with_message(
                    Code::WrongState,
                    "This computer isn't in the pilot.",
                )
                .into());
            }
            Ok(())
        })
    }

    /// Leaves: sharing off, no phase, no pilot id, unsent counts dropped, and a request to forget
    /// the id that waits until the server answers. `None` when not in the pilot.
    pub fn pilot_leave(&mut self, now: Millis) -> Result<Option<String>> {
        self.write(now, |tx| {
            let Some(id) = pilot_id(tx)? else {
                return Ok(None);
            };
            tx.execute(
                "UPDATE machine_settings SET pilot_id = NULL, share_counts = 'off',
                   pilot_phase = 'none', version = version + 1
                 WHERE id = 1 AND pilot_id = ?1",
                [&id],
            )?;
            drop_unsent_counts(tx)?;
            tx.execute(
                "INSERT INTO pilot_sends (pilot_id, kind, counts, made_at) VALUES (?1, 'forget', '{}', ?2)
                 ON CONFLICT (pilot_id) WHERE kind = 'forget' DO NOTHING",
                params![id, now.0],
            )?;
            Ok(Some(id))
        })
    }

    /// Queues a week's numbers, only while sharing is on: the guard sits in this write. Made
    /// again only when a number changed, and then sent again. `false`: nothing queued.
    pub fn pilot_queue_counts(&mut self, week: &str, counts: &str, now: Millis) -> Result<bool> {
        self.write(now, |tx| {
            let on: Option<String> = tx
                .query_row(
                    "SELECT pilot_id FROM machine_settings
                     WHERE id = 1 AND share_counts = 'on' AND pilot_id IS NOT NULL",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(id) = on else {
                return Ok(false);
            };
            let n = tx.execute(
                "INSERT INTO pilot_sends (pilot_id, kind, week, counts, made_at)
                 VALUES (?1, 'counts', ?2, ?3, ?4)
                 ON CONFLICT (pilot_id, week) WHERE kind = 'counts' DO UPDATE
                   SET counts = excluded.counts, made_at = excluded.made_at, sent_at = NULL
                   WHERE excluded.counts != pilot_sends.counts
                     AND excluded.made_at > pilot_sends.made_at",
                params![id, week, counts, now.0],
            )?;
            Ok(n == 1)
        })
    }

    /// Queues a team repository's week in the outbox (`team_week_counts_put`), only when the
    /// repository is in a team, and its numbers changed since the last time or were refused then
    /// ([`REFUSED_WEEK_AGAIN`]). The number of links goes only to a server that knows links: an
    /// older one refuses the whole week. It is a changed number once the server's board has them.
    /// `false`: nothing queued.
    pub fn queue_week_counts(
        &mut self,
        repository: &str,
        counts: &LedgerWeek,
        minutes: &[MinuteCount],
        now: Millis,
    ) -> Result<bool> {
        self.write(now, |tx| {
            let team: bool = tx
                .query_row(
                    "SELECT home = 'team' FROM repositories WHERE id = ?1",
                    [repository],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(false);
            if !team {
                return Ok(false);
            }
            let mut counts = counts.clone();
            if !crate::team_links::server_knows_links(tx, repository)? {
                counts.links = 0;
            }
            let week = counts.week.clone();
            let entity = format!("week:{week}");
            let numbers = serde_json::json!({ "counts": counts, "minutes": minutes }).to_string();
            let n = tx.execute(
                "INSERT INTO week_sends (repository_id, week, counts, at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (repository_id, week) DO UPDATE
                   SET counts = excluded.counts, at = excluded.at
                   WHERE excluded.at > week_sends.at
                     AND (excluded.counts != week_sends.counts
                       OR (excluded.at >= week_sends.at + ?5
                         AND (SELECT upload FROM outbox WHERE entity = ?6 AND repository_id = ?1
                              ORDER BY seq DESC LIMIT 1) = 'refused'))",
                params![
                    repository,
                    week,
                    numbers,
                    now.0,
                    REFUSED_WEEK_AGAIN.0,
                    entity
                ],
            )?;
            if n == 0 {
                return Ok(false);
            }
            let body = WeekCountsPut {
                machine: MachineId::new(crate::machine::id(tx)?),
                sent_at: now.into(),
                counts,
                minutes: minutes.to_vec(),
            };
            crate::outbox::enqueue_request(
                tx,
                repository,
                "team_week_counts_put",
                &[&week],
                &serde_json::to_value(body)?,
                &entity,
                rules::actions::Surface::Command,
                now,
            )?;
            Ok(true)
        })
    }

    /// What waits for the server: forget requests, and counts while sharing is still on.
    pub fn pilot_unsent(&mut self, now: Millis) -> Result<Vec<PilotSend>> {
        self.read(now, |tx| {
            let mut q = tx.prepare(
                "SELECT p.id, p.pilot_id, p.kind, p.counts, p.made_at FROM pilot_sends p
                 WHERE p.sent_at IS NULL AND (p.kind = 'forget' OR EXISTS (
                   SELECT 1 FROM machine_settings m
                   WHERE m.id = 1 AND m.share_counts = 'on' AND m.pilot_id = p.pilot_id))
                 ORDER BY p.id",
            )?;
            let rows = q.query_map([], |r| {
                Ok(PilotSend {
                    id: r.get(0)?,
                    pilot: r.get(1)?,
                    forget: r.get::<_, String>(2)? == "forget",
                    counts: r.get(3)?,
                    made_at: Millis(r.get(4)?),
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// The server answered `send` (taken, or refused for good). Numbers made again meanwhile
    /// stay to be sent.
    pub fn pilot_sent(&mut self, send: &PilotSend, now: Millis) -> Result<bool> {
        self.write(now, |tx| {
            Ok(tx.execute(
                "UPDATE pilot_sends SET sent_at = ?3 WHERE id = ?1 AND made_at = ?2 AND sent_at IS NULL",
                params![send.id, send.made_at.0, now.0],
            )? == 1)
        })
    }

    /// The person's grade of a takeover's restatement: once, with its tally in the same write.
    /// `false` when it was graded already.
    pub fn grade_takeover(
        &mut self,
        takeover: &str,
        grade: RestatementGrade,
        now: Millis,
    ) -> Result<bool> {
        self.write(now, |tx| {
            let repo: Option<String> = tx
                .query_row(
                    "SELECT i.repository_id FROM takeovers t JOIN items i ON i.id = t.item_id
                     WHERE t.id = ?1 AND t.state = 'confirmed'",
                    [takeover],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(repo) = repo else {
                return Err(Refusal::new(Code::NotFound).into());
            };
            let n = tx.execute(
                "INSERT INTO restatement_grades (takeover_id, grade, at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (takeover_id) DO NOTHING",
                params![takeover, grade.as_str(), now.0],
            )?;
            if n == 1 {
                crate::tallies::add(tx, &repo, grade.tally(), now)?;
            }
            Ok(n == 1)
        })
    }

    /// In a pilot: confirmed takeovers (the new session restated the work) that a session of this
    /// machine continued and nobody graded, newest first.
    pub fn ungraded_takeovers(&mut self, now: Millis) -> Result<Vec<String>> {
        self.read(now, |tx| {
            let mut q = tx.prepare(
                "SELECT t.id FROM takeovers t
                 WHERE t.state = 'confirmed' AND t.to_session IN (SELECT id FROM sessions
                                        WHERE machine_id = (SELECT id FROM machine WHERE one = 1))
                   AND NOT EXISTS (SELECT 1 FROM restatement_grades g WHERE g.takeover_id = t.id)
                   AND (SELECT pilot_phase FROM machine_settings WHERE id = 1) != 'none'
                 ORDER BY t.offered_at DESC LIMIT 20",
            )?;
            let ids = q
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(ids)
        })
    }
}

/// A grade's tally kind, for readers of the tallies.
pub fn graded(kind: TallyKind) -> Option<RestatementGrade> {
    match kind {
        TallyKind::RestatedRight => Some(RestatementGrade::Right),
        TallyKind::RestatedPartly => Some(RestatementGrade::Partly),
        TallyKind::RestatedWrong => Some(RestatementGrade::Wrong),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::*;
    use api::views::LedgerWeek;
    use rules::Millis;
    use rules::ledger::REFUSED_WEEK_AGAIN;
    use rules::repository::UploadState;
    use rules::settings::{ContinueWith, PilotPhase, ShareCounts, TeamFeatures};

    const PILOT: &str = "9f1e0000-0000-4000-8000-000000000001";

    fn change(db: &mut crate::Store, share: ShareCounts) {
        let v = db.settings(T0).unwrap().version;
        db.change_settings(
            &api::local::MachineSettingsChange {
                seen_version: v,
                continue_with: ContinueWith::Ask.into(),
                team_features: TeamFeatures::Off.into(),
                share_counts: share.into(),
                new_repositories: None,
                link_questions: None,
            },
            T0,
        )
        .unwrap()
        .unwrap();
    }

    #[test]
    fn with_sharing_off_nothing_is_queued_or_sent() {
        let mut db = store();
        // Not in the pilot: turning sharing on keeps it off, and nothing is made.
        change(&mut db, ShareCounts::On);
        assert_eq!(
            db.settings(T0).unwrap().share_counts.known(),
            Some(ShareCounts::Off)
        );
        assert!(!db.pilot_queue_counts("2026-W51", "{}", T0).unwrap());
        // In the pilot, then off: what was made isn't sent.
        db.pilot_join(PILOT, T0).unwrap();
        assert!(db.pilot_queue_counts("2026-W51", "{}", T0).unwrap());
        assert_eq!(db.pilot_unsent(T0).unwrap().len(), 1);
        change(&mut db, ShareCounts::Off);
        assert!(db.pilot_unsent(T0).unwrap().is_empty());
        assert!(!db.pilot_queue_counts("2026-W51", "{\"a\":1}", T0).unwrap());
    }

    #[test]
    fn counts_are_made_again_only_when_a_number_changed() {
        let mut db = store();
        db.pilot_join(PILOT, T0).unwrap();
        assert_eq!(
            db.settings(T0).unwrap().pilot_phase.known(),
            Some(PilotPhase::Baseline)
        );
        assert!(db.pilot_queue_counts("2026-W51", "a", T0).unwrap());
        let sent = db.pilot_unsent(T0).unwrap().remove(0);
        assert_eq!(sent.pilot, PILOT);
        // The same numbers later: nothing new.
        assert!(
            !db.pilot_queue_counts("2026-W51", "a", T0 + Millis(1))
                .unwrap()
        );
        // Changed before the answer: the old answer doesn't mark the new numbers sent.
        assert!(
            db.pilot_queue_counts("2026-W51", "b", T0 + Millis(2))
                .unwrap()
        );
        assert!(!db.pilot_sent(&sent, T0).unwrap());
        let again = db.pilot_unsent(T0).unwrap();
        assert_eq!(again[0].counts, "b");
        assert!(db.pilot_sent(&again[0], T0).unwrap());
        assert!(db.pilot_unsent(T0).unwrap().is_empty());
    }

    #[test]
    fn leaving_waits_for_the_server_to_forget() {
        let mut db = store();
        db.pilot_join(PILOT, T0).unwrap();
        assert!(db.pilot_join(PILOT, T0).is_err());
        db.pilot_queue_counts("2026-W51", "{}", T0).unwrap();
        assert_eq!(db.pilot_leave(T0).unwrap().as_deref(), Some(PILOT));
        let s = db.settings(T0).unwrap();
        assert_eq!(
            (s.share_counts.known(), s.pilot_phase.known()),
            (Some(ShareCounts::Off), Some(PilotPhase::None))
        );
        let unsent = db.pilot_unsent(T0).unwrap();
        assert_eq!(unsent.len(), 1);
        assert!(unsent[0].forget);
        assert_eq!(unsent[0].pilot, PILOT);
        // Leaving again changes nothing; the forget row is sent until answered.
        assert_eq!(db.pilot_leave(T0).unwrap(), None);
        assert!(db.pilot_sent(&unsent[0], T0).unwrap());
        assert!(db.pilot_unsent(T0).unwrap().is_empty());
        assert!(db.pilot_phase(PilotPhase::Continue, T0).is_err());
    }

    #[test]
    fn a_team_week_is_queued_once_per_change_and_never_for_this_machine_only() {
        use rules::repository::HomeMove;
        let mut db = store();
        let r = repo(&mut db);
        let queue = |db: &mut crate::Store, warnings: u32, at: Millis| {
            let week = LedgerWeek {
                week: "2026-W51".into(),
                warnings,
                ..Default::default()
            };
            db.queue_week_counts(&r.id, &week, &[], at).unwrap()
        };
        // This machine only: nothing goes to a team.
        assert!(!queue(&mut db, 1, T0));
        db.move_home(&r.id, HomeMove::ConfirmJoin, Some(("t", "tr")), T0)
            .unwrap();
        db.move_home(
            &r.id,
            HomeMove::JoinAnswered {
                pending_from_join: 0,
            },
            None,
            T0,
        )
        .unwrap();
        let rows = |db: &mut crate::Store| {
            db.pending(&r.id, 50, T0)
                .unwrap()
                .into_iter()
                .filter(|o| o.entity == "week:2026-W51")
                .count()
        };
        assert!(queue(&mut db, 1, T0));
        assert!(!queue(&mut db, 1, T0 + Millis(1)));
        assert_eq!(rows(&mut db), 1);
        assert!(queue(&mut db, 2, T0 + Millis(2)));
        assert_eq!(rows(&mut db), 2);
        let row = db.pending(&r.id, 50, T0).unwrap().pop().unwrap();
        assert_eq!(row.body["route"], "team_week_counts_put");
        assert_eq!(row.body["params"], serde_json::json!(["2026-W51"]));
        assert!(row.body["body"]["machine"].is_string());

        // The server refused it for good. The same numbers go once more a day later, and no more
        // once it takes them.
        let settle = |db: &mut crate::Store, to: UploadState, at: Millis| {
            let words = (to == UploadState::Refused).then_some("http_422");
            for row in db.pending(&r.id, 50, at).unwrap() {
                db.settle(row.seq, to, words, at).unwrap();
            }
        };
        settle(&mut db, UploadState::Refused, T0 + Millis(3));
        let day = T0 + Millis(2) + REFUSED_WEEK_AGAIN;
        assert!(!queue(&mut db, 2, day - Millis(1)));
        assert!(queue(&mut db, 2, day));
        assert!(!queue(&mut db, 2, day + Millis(1)));
        assert_eq!(rows(&mut db), 1);
        settle(&mut db, UploadState::Accepted, day);
        assert!(!queue(&mut db, 2, day + REFUSED_WEEK_AGAIN));
    }
}
