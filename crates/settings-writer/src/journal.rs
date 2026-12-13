//! The record of each settings change (plan 01, 2: the `setup_changes` rows), and where it is
//! kept.
//!
//! Every change of state goes through [`Journal::update`], which loads the rows, lets the caller
//! change them, and saves them whole, all under one lock. The callers check the old state inside
//! that call, so two processes can't both move the same row. The moves themselves are
//! `rules::setup::setup_step`.

use crate::edit::{self, J};
use crate::jsonc::{self, Node};
use rules::setup::SetupState;
use rules::{ClosedList, Millis};
use std::io;
use std::sync::Mutex;

/// One settings change: one tool, one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub id: String,
    /// The agent's word, such as `claude-code`.
    pub tool: String,
    /// The settings file's path.
    pub file: String,
    /// SHA-256 of the file before the change, in hex; `None` when there was no file, so the
    /// change created it. An empty file is `Some`, the hash of no bytes.
    pub sha_before: Option<String>,
    /// The exact texts we inserted, in the order of the file.
    pub pieces: Vec<String>,
    /// The members we created, as paths of keys.
    pub created: Vec<Vec<String>>,
    /// Where a copy of the file before the change is, if there was a file. Never used to undo:
    /// that would delete what the person changed since.
    pub backup: Option<String>,
    pub state: SetupState,
    pub changed_ms: Millis,
}

impl Change {
    /// Whether the change created the file: there was none before. Undo deletes it when
    /// nothing else is left in it.
    pub fn created_file(&self) -> bool {
        self.sha_before.is_none()
    }

    /// Whether the change is `planned` or `applied`: at most one per tool and file.
    pub fn is_live(&self) -> bool {
        matches!(self.state, SetupState::Planned | SetupState::Applied)
    }
}

/// Where the rows are kept.
pub trait Journal {
    /// Loads every row, lets `f` read and change them, and saves them if `f` changed them, all
    /// under one lock.
    fn update(&self, f: &mut dyn FnMut(&mut Vec<Change>)) -> io::Result<()>;

    /// Every row, read under the lock.
    fn rows(&self) -> io::Result<Vec<Change>> {
        let mut out = Vec::new();
        self.update(&mut |rows| out = rows.clone())?;
        Ok(out)
    }
}

/// Rows in memory, for tests and for the app's previews.
#[derive(Debug, Default)]
pub struct MemoryJournal(Mutex<Vec<Change>>);

impl Journal for MemoryJournal {
    fn update(&self, f: &mut dyn FnMut(&mut Vec<Change>)) -> io::Result<()> {
        let mut rows = self
            .0
            .lock()
            .map_err(|_| io::Error::other("the journal's lock was poisoned"))?;
        f(&mut rows);
        Ok(())
    }
}

const FORMAT: i64 = 1;

/// The text of the journal file this crate kept before the store had `setup_changes`; the
/// command imports such a file once.
pub fn encode(rows: &[Change]) -> String {
    let row = |c: &Change| {
        J::obj([
            ("id", J::str(&c.id)),
            ("tool", J::str(&c.tool)),
            ("file", J::str(&c.file)),
            ("sha_before", J::str(c.sha_before.as_deref().unwrap_or(""))),
            (
                "pieces",
                J::Arr(c.pieces.iter().map(|p| J::str(p.as_str())).collect()),
            ),
            (
                "created",
                J::Arr(
                    c.created
                        .iter()
                        .map(|p| J::Arr(p.iter().map(|k| J::str(k.as_str())).collect()))
                        .collect(),
                ),
            ),
            ("created_file", J::Bool(c.created_file())),
            (
                "backup",
                c.backup.as_ref().map_or(J::str(""), |b| J::str(b.as_str())),
            ),
            ("state", J::str(c.state.as_str())),
            ("changed_ms", J::Int(c.changed_ms.0)),
        ])
    };
    let doc = J::obj([
        ("format", J::Int(FORMAT)),
        ("changes", J::Arr(rows.iter().map(row).collect())),
    ]);
    let mut text = edit::pretty(&doc, "", &edit::Style::new_file());
    text.push('\n');
    text
}

fn bad(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the settings journal can't be read: {what}"),
    )
}

/// The rows in a journal file's text.
pub fn decode(bytes: &[u8]) -> io::Result<Vec<Change>> {
    let text = std::str::from_utf8(bytes).map_err(|_| bad("not UTF-8"))?;
    let doc = jsonc::parse(text).map_err(|e| bad(&e.to_string()))?;
    let format = doc.get("format").and_then(|m| match &m.value.kind {
        jsonc::Kind::Number(n) => n.parse::<i64>().ok(),
        _ => None,
    });
    if format != Some(FORMAT) {
        return Err(bad("unknown format"));
    }
    let str_of = |n: &Node, key: &str| -> io::Result<String> {
        n.get(key)
            .and_then(|m| m.value.as_str())
            .map(str::to_string)
            .ok_or_else(|| bad(key))
    };
    let strings = |n: &Node| -> io::Result<Vec<String>> {
        n.as_array()
            .ok_or_else(|| bad("a list"))?
            .iter()
            .map(|i| {
                i.value
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| bad("a text"))
            })
            .collect()
    };
    let list = doc
        .get("changes")
        .and_then(|m| m.value.as_array())
        .ok_or_else(|| bad("changes"))?;
    list.iter()
        .map(|item| {
            let n = &item.value;
            let state = str_of(n, "state")?;
            let backup = str_of(n, "backup")?;
            // A created file's row had no real hash; its text is ignored.
            let created_file = n
                .get("created_file")
                .is_some_and(|m| m.value.kind == jsonc::Kind::Bool(true));
            Ok(Change {
                id: str_of(n, "id")?,
                tool: str_of(n, "tool")?,
                file: str_of(n, "file")?,
                sha_before: if created_file {
                    None
                } else {
                    Some(str_of(n, "sha_before")?)
                },
                pieces: strings(&n.get("pieces").ok_or_else(|| bad("pieces"))?.value)?,
                created: n
                    .get("created")
                    .and_then(|m| m.value.as_array())
                    .ok_or_else(|| bad("created"))?
                    .iter()
                    .map(|p| strings(&p.value))
                    .collect::<io::Result<_>>()?,
                backup: (!backup.is_empty()).then_some(backup),
                state: SetupState::parse(&state).ok_or_else(|| bad("an unknown state"))?,
                changed_ms: Millis(
                    n.get("changed_ms")
                        .and_then(|m| match &m.value.kind {
                            jsonc::Kind::Number(x) => x.parse().ok(),
                            _ => None,
                        })
                        .ok_or_else(|| bad("changed_ms"))?,
                ),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_read_back_the_same() {
        let rows = vec![Change {
            id: "a1".into(),
            tool: "claude-code".into(),
            file: "C:\\Users\\Ana\\.claude\\settings.json".into(),
            sha_before: None,
            pieces: vec![",\r\n    \"hooks\": {\"x\": \"\\\"\"}".into()],
            created: vec![vec!["hooks".into()], vec!["hooks".into(), "Stop".into()]],
            backup: None,
            state: SetupState::Applied,
            changed_ms: Millis(1_700_000_000_000),
        }];
        assert_eq!(decode(encode(&rows).as_bytes()).unwrap(), rows);
        // The file the old writer kept named a created file's hash "none".
        let old = encode(&rows).replace("\"sha_before\": \"\"", "\"sha_before\": \"none\"");
        assert!(old.contains("\"none\""), "{old}");
        assert_eq!(decode(old.as_bytes()).unwrap(), rows);
        assert!(decode(b"{\"format\": 2, \"changes\": []}").is_err());
    }
}
