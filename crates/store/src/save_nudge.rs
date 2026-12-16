//! The nudge at a turn's end (`rules::project_file::plan_like`): which repository files a
//! session changed since it was last looked at, whether it saved a project file meanwhile, and
//! the one write that moves the mark and leaves the words for the next event that carries text.
//!
//! The mark is `sessions.save_nudge_at`: the time of the last turn end that was looked at
//! (`NULL`: none yet). A file is named once per change: a later change of it counts again.

use crate::{Result, Store};
use rules::Millis;
use rusqlite::{OptionalExtension, params};

/// What a turn's end reads for the nudge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveNudgeFacts {
    /// The mark as read; [`Store::settle_save_nudge`] takes it back as its guard.
    pub seen: Option<i64>,
    /// Repository paths the session changed after the mark, in path order.
    pub touched: Vec<String>,
    /// The session wrote a project file after the mark.
    pub saved_project_file: bool,
}

impl Store {
    /// The facts since the mark; `None` for a session the store doesn't have.
    pub fn save_nudge_facts(
        &mut self,
        session: &str,
        now: Millis,
    ) -> Result<Option<SaveNudgeFacts>> {
        self.read(now, |tx| {
            let Some(seen) = tx
                .query_row(
                    "SELECT save_nudge_at FROM sessions WHERE id = ?1",
                    [session],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional()?
            else {
                return Ok(None);
            };
            let since = seen.unwrap_or(i64::MIN);
            let mut stmt = tx.prepare_cached(
                "SELECT path FROM touches WHERE session_id = ?1 AND last_at > ?2 ORDER BY path",
            )?;
            let touched = stmt
                .query_map(params![session, since], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            let saved: i64 = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM session_project_access
                   WHERE session_id = ?1 AND access = 'write' AND at > ?2)",
                params![session, since],
                |r| r.get(0),
            )?;
            Ok(Some(SaveNudgeFacts {
                seen,
                touched,
                saved_project_file: saved == 1,
            }))
        })
    }

    /// Moves the mark to `now`, and with `text` adds the nudge to the words that wait for the
    /// session's next event that carries text. Guarded by the mark as read: `false` when another
    /// hook moved it first, and then nothing changed.
    pub fn settle_save_nudge(
        &mut self,
        session: &str,
        seen: Option<i64>,
        text: Option<&str>,
        now: Millis,
    ) -> Result<bool> {
        self.write(now, |tx| {
            let changed = tx.execute(
                "UPDATE sessions SET save_nudge_at = ?3,
                   pending_warning = CASE
                     WHEN ?4 IS NULL THEN pending_warning
                     WHEN pending_warning IS NULL THEN ?4
                     ELSE pending_warning || char(10) || ?4 END
                 WHERE id = ?1 AND save_nudge_at IS ?2",
                params![session, seen, now.0, text],
            )?;
            Ok(changed == 1)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::Millis;
    use rules::session::HookEvent;

    #[test]
    fn a_file_is_named_once_per_change_and_a_saved_project_file_is_seen() {
        let mut s = store();
        let start = s.apply_event(&event(HookEvent::Start, 1), T0).unwrap();
        let id = start.session.unwrap().id;
        let mut edit = event(HookEvent::AfterTools, 2);
        edit.paths = vec!["docs/plan.md".into(), "src/a.rs".into()];
        s.apply_event(&edit, T0).unwrap();
        let f = s.save_nudge_facts(&id, T0).unwrap().unwrap();
        assert_eq!(f.seen, None);
        assert_eq!(f.touched, ["docs/plan.md", "src/a.rs"]);
        assert!(!f.saved_project_file);
        let at = Millis(T0.0 + 3);
        assert!(
            s.settle_save_nudge(&id, f.seen, Some("save it"), at)
                .unwrap()
        );
        // The same mark again: refused, nothing changes.
        assert!(
            !s.settle_save_nudge(&id, f.seen, Some("save it"), at)
                .unwrap()
        );
        let f = s.save_nudge_facts(&id, at).unwrap().unwrap();
        assert_eq!(f.seen, Some(at.0));
        assert!(f.touched.is_empty());
        // The words wait for the next event that carries text, once.
        let answer = s.apply_event(&event(HookEvent::Prompt, 4), at).unwrap();
        assert_eq!(answer.context.as_deref(), Some("save it"));
        // A later change of the file counts again.
        let mut again = event(HookEvent::AfterTools, 5);
        again.paths = vec!["docs/plan.md".into()];
        s.apply_event(&again, at).unwrap();
        let f = s.save_nudge_facts(&id, at).unwrap().unwrap();
        assert_eq!(f.touched, ["docs/plan.md"]);
        assert!(s.save_nudge_facts("no-such-session", at).unwrap().is_none());
    }
}
