//! Settings changes (plan 01, 2 "Changing a tool's settings"): one row per change of one tool's
//! settings file, in `setup_changes`. `rules::setup` decides the moves; the table's CHECKs and
//! its unique index make the impossible rows unrepresentable (two live changes of one file, a
//! backup of a file we created).
//!
//! The settings writer loads every row, changes them and saves them in one call
//! ([`Store::update_setup_changes`]), all inside one write that holds the store's lock, so two
//! processes can't both move a row. Each changed row is written with its old state in the
//! `WHERE`.

use crate::error::word;
use crate::{Result, Store};
use rules::setup::{SetupMove, SetupState, setup_step};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{Transaction, params};

/// One settings change: one tool, one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupChangeRow {
    pub id: String,
    /// The agent's word, such as `claude-code`.
    pub tool: String,
    /// The settings file's path.
    pub file: String,
    /// SHA-256 of the file before the change, in hex; `None` when there was no file, so the
    /// change created it. An empty file is `Some`, the hash of no bytes.
    pub sha_before: Option<String>,
    /// The exact texts inserted, in the order of the file.
    pub pieces: Vec<String>,
    /// The members created, as paths of keys.
    pub created: Vec<Vec<String>>,
    /// Where a copy of the file before the change is.
    pub backup: Option<String>,
    pub state: SetupState,
    pub changed_ms: Millis,
}

impl SetupChangeRow {
    /// Whether the change created the file: there was none before. Kept in the table's
    /// `created_file` column too, which a CHECK ties to `sha_before`.
    pub fn created_file(&self) -> bool {
        self.sha_before.is_none()
    }
}

/// Whether one move of `rules::setup` takes a change from `from` to `to`.
fn a_move_leads(from: Option<SetupState>, to: SetupState) -> bool {
    let moves = [
        SetupMove::Plan {
            live_change_exists: false,
        },
        SetupMove::Write {
            file_unchanged: true,
        },
        SetupMove::Write {
            file_unchanged: false,
        },
        SetupMove::Undo { pieces_found: 1 },
        SetupMove::Gone,
        SetupMove::Settle {
            piece_in_file: true,
        },
        SetupMove::Settle {
            piece_in_file: false,
        },
    ];
    moves.iter().any(|m| setup_step(from, *m) == Ok(to))
}

const COLUMNS: &str =
    "id, tool, file, sha_before, pieces, created, created_file, backup, state, changed_ms";

fn read_all(tx: &Transaction<'_>) -> Result<Vec<SetupChangeRow>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM setup_changes ORDER BY changed_ms, id"
    ))?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(SetupChangeRow {
            id: r.get(0)?,
            tool: r.get(1)?,
            file: r.get(2)?,
            sha_before: r.get(3)?,
            pieces: serde_json::from_str(&r.get::<_, String>(4)?)?,
            created: serde_json::from_str(&r.get::<_, String>(5)?)?,
            backup: r.get(7)?,
            state: word(&r.get::<_, String>(8)?)?,
            changed_ms: Millis(r.get(9)?),
        });
    }
    Ok(out)
}

/// Inserts a row; `false` when a row with its id is already there (nothing changes).
fn insert(tx: &Transaction<'_>, c: &SetupChangeRow) -> Result<bool> {
    let n = tx.execute(
        &format!(
            "INSERT INTO setup_changes ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (id) DO NOTHING"
        ),
        params![
            c.id,
            c.tool,
            c.file,
            c.sha_before,
            serde_json::to_string(&c.pieces)?,
            serde_json::to_string(&c.created)?,
            c.created_file() as i64,
            c.backup,
            c.state.as_str(),
            c.changed_ms.0,
        ],
    )?;
    Ok(n == 1)
}

fn refused(message: &str) -> crate::StoreError {
    Refusal::with_message(Code::WrongState, message.to_owned()).into()
}

impl Store {
    /// Every settings change, oldest first.
    pub fn setup_changes(&mut self, now: Millis) -> Result<Vec<SetupChangeRow>> {
        self.read(now, read_all)
    }

    /// Loads every settings change, lets `f` read and change them, and saves what `f` changed,
    /// all in one write that holds the store's lock. `f` may add rows (`planned`) and move rows
    /// by a move of `rules::setup`, with their `changed_ms` and `backup`; anything else (a row
    /// removed, another column changed, a move `rules` has not) is refused and nothing is saved.
    pub fn update_setup_changes(
        &mut self,
        now: Millis,
        f: &mut dyn FnMut(&mut Vec<SetupChangeRow>),
    ) -> Result<()> {
        self.write(now, |tx| {
            let before = read_all(tx)?;
            let mut after = before.clone();
            f(&mut after);
            for old in &before {
                if !after.iter().any(|c| c.id == old.id) {
                    return Err(refused("A settings change can't be deleted."));
                }
            }
            for c in &after {
                match before.iter().find(|b| b.id == c.id) {
                    None => {
                        if !a_move_leads(None, c.state) {
                            return Err(refused("A new settings change starts planned."));
                        }
                        insert(tx, c)?;
                    }
                    Some(old) if old == c => {}
                    Some(old) => {
                        let same_change = SetupChangeRow {
                            state: old.state,
                            changed_ms: old.changed_ms,
                            backup: old.backup.clone(),
                            ..c.clone()
                        };
                        if &same_change != old {
                            return Err(refused("Only a change's state and backup can change."));
                        }
                        if old.state != c.state && !a_move_leads(Some(old.state), c.state) {
                            return Err(refused(&format!(
                                "A settings change can't go from {} to {}.",
                                old.state, c.state
                            )));
                        }
                        let n = tx.execute(
                            "UPDATE setup_changes SET state = ?1, changed_ms = ?2, backup = ?3
                             WHERE id = ?4 AND state = ?5",
                            params![
                                c.state.as_str(),
                                c.changed_ms.0,
                                c.backup,
                                c.id,
                                old.state.as_str()
                            ],
                        )?;
                        if n != 1 {
                            return Err(Refusal::new(Code::Stale).into());
                        }
                    }
                }
            }
            Ok(())
        })
    }

    /// Adds rows kept elsewhere before (the settings writer's old file), in one write. A row
    /// whose id is already here is left as it is, so importing the same rows again changes
    /// nothing. Returns how many were added.
    pub fn import_setup_changes(&mut self, rows: &[SetupChangeRow], now: Millis) -> Result<usize> {
        self.write(now, |tx| {
            let mut added = 0;
            for c in rows {
                if insert(tx, c)? {
                    added += 1;
                }
            }
            Ok(added)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;

    fn planned(id: &str, file: &str) -> SetupChangeRow {
        SetupChangeRow {
            id: id.into(),
            tool: "claude-code".into(),
            file: file.into(),
            sha_before: Some("a".repeat(64)),
            pieces: vec![",\n  \"hooks\": {}".into()],
            created: vec![vec!["hooks".into()]],
            backup: None,
            state: SetupState::Planned,
            changed_ms: T0,
        }
    }

    fn set_state(id: &str, to: SetupState) -> impl FnMut(&mut Vec<SetupChangeRow>) {
        let id = id.to_owned();
        move |rows| {
            if let Some(r) = rows.iter_mut().find(|r| r.id == id) {
                r.state = to;
            }
        }
    }

    #[test]
    fn rows_move_only_by_the_rules() {
        let mut s = store();
        s.update_setup_changes(T0, &mut |rows| {
            rows.push(planned("a", "/h/.claude/settings.json"))
        })
        .unwrap();
        s.update_setup_changes(T0, &mut set_state("a", SetupState::Applied))
            .unwrap();
        // Back to planned: no move of rules::setup does that. Nothing is saved.
        let err = s
            .update_setup_changes(T0, &mut set_state("a", SetupState::Planned))
            .unwrap_err();
        assert_eq!(err.code(), Some(Code::WrongState));
        assert_eq!(s.setup_changes(T0).unwrap()[0].state, SetupState::Applied);
        // A row can't be deleted, nor its pieces changed.
        assert!(
            s.update_setup_changes(T0, &mut |rows| rows.clear())
                .is_err()
        );
        assert!(
            s.update_setup_changes(T0, &mut |rows| rows[0].pieces.clear())
                .is_err()
        );
        // A new row starts planned.
        let mut applied = planned("b", "/h/other.json");
        applied.state = SetupState::Applied;
        assert!(
            s.update_setup_changes(T0, &mut |rows| rows.push(applied.clone()))
                .is_err()
        );
        assert_eq!(s.setup_changes(T0).unwrap().len(), 1);
        // A second live change of the same tool and file is refused by the table itself.
        assert!(
            s.update_setup_changes(T0, &mut |rows| rows
                .push(planned("c", "/h/.claude/settings.json")))
                .is_err()
        );
        s.update_setup_changes(T0, &mut set_state("a", SetupState::Undone))
            .unwrap();
        s.update_setup_changes(T0, &mut |rows| {
            rows.push(planned("c", "/h/.claude/settings.json"))
        })
        .unwrap();
        let rows = s.setup_changes(T0).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1], planned("c", "/h/.claude/settings.json"));
    }

    #[test]
    fn impossible_rows_are_refused_by_the_table() {
        let mut s = store();
        // A file we created has no copy of a file before.
        let mut made = planned("a", "/h/f.json");
        made.sha_before = None;
        made.backup = Some("/b/a.bak".into());
        assert!(s.import_setup_changes(&[made.clone()], T0).is_err());
        // A copy named before the change was applied.
        let mut early = planned("b", "/h/g.json");
        early.backup = Some("/b/b.bak".into());
        assert!(s.import_setup_changes(&[early], T0).is_err());
        // A tool the rules don't know.
        let mut odd = planned("c", "/h/h.json");
        odd.tool = "notepad".into();
        assert!(s.import_setup_changes(&[odd], T0).is_err());
        made.backup = None;
        assert_eq!(s.import_setup_changes(&[made], T0).unwrap(), 1);
    }

    /// A file connect created has no hash before; its row is written, read back the same, and
    /// moves like any other. An empty file that existed is not a created file.
    #[test]
    fn a_created_files_row_is_written() {
        let mut s = store();
        let mut made = planned("a", "/h/.claude/settings.json");
        made.sha_before = None;
        made.pieces = vec!["{\n  \"hooks\": {}\n}\n".into()];
        let mut empty = planned("b", "/h/.codex/hooks.json");
        empty.tool = "codex".into();
        // SHA-256 of no bytes.
        empty.sha_before =
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into());
        s.update_setup_changes(T0, &mut |rows| rows.extend([made.clone(), empty.clone()]))
            .unwrap();
        s.update_setup_changes(T0, &mut set_state("a", SetupState::Applied))
            .unwrap();
        let rows = s.setup_changes(T0).unwrap();
        assert_eq!(rows[0].sha_before, None);
        assert!(rows[0].created_file());
        assert_eq!(rows[0].state, SetupState::Applied);
        assert_eq!(rows[1], empty);
        assert!(!rows[1].created_file());
        // The column and the hash can't disagree.
        let conn = s.conn();
        for (sha, created) in [
            ("NULL", 0),
            (
                "'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'",
                1,
            ),
        ] {
            let sql = format!(
                "INSERT INTO setup_changes (id, tool, file, sha_before, pieces, created,
                   created_file, state, changed_ms)
                 VALUES ('x', 'codex', '/h/x.json', {sha}, '[]', '[]', {created}, 'planned', 0)"
            );
            assert!(conn.execute(&sql, []).is_err(), "accepted: {sql}");
        }
    }

    #[test]
    fn an_import_is_one_write_and_a_repeat_adds_nothing() {
        let mut s = store();
        let mut applied = planned("a", "/h/.claude/settings.json");
        applied.state = SetupState::Applied;
        let mut undone = planned("b", "/h/.codex/hooks.json");
        undone.state = SetupState::Undone;
        undone.tool = "codex".into();
        // The third row is impossible: the write stops there and the first two aren't kept.
        let mut bad = planned("c", "/h/x.json");
        bad.sha_before = Some("short".into());
        assert!(
            s.import_setup_changes(&[applied.clone(), undone.clone(), bad], T0)
                .is_err()
        );
        assert!(s.setup_changes(T0).unwrap().is_empty());
        let rows = [applied, undone];
        assert_eq!(s.import_setup_changes(&rows, T0).unwrap(), 2);
        // A row moved since is not moved back by importing the old file again.
        s.update_setup_changes(T0, &mut set_state("a", SetupState::Undone))
            .unwrap();
        assert_eq!(s.import_setup_changes(&rows, T0).unwrap(), 0);
        let now: Vec<SetupState> = s
            .setup_changes(T0)
            .unwrap()
            .iter()
            .map(|r| r.state)
            .collect();
        assert_eq!(now, vec![SetupState::Undone, SetupState::Undone]);
    }
}
