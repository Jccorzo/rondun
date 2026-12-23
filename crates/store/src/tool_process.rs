//! Which agent session a commit comes from (open question G1). Each hook event names the
//! process of the tool it runs in (`platform::tool_process`, `Event::tool`), noted in the same
//! write; a git hook walks its own ancestors and asks which live session's tool is among them.
//! Exactly one, or none.

use crate::sessions;
use crate::{Result, Store};
use rules::Millis;
use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

/// A process, by id and start time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolProcess {
    pub pid: u32,
    pub started: u64,
}

/// Notes the process of the tool `session` runs in. The newest note wins.
pub(crate) fn note(
    tx: &Transaction<'_>,
    session: &str,
    tool: ToolProcess,
    at: Millis,
) -> Result<()> {
    tx.execute(
        "INSERT INTO tool_processes (session_id, pid, started, seen_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (session_id) DO UPDATE
           SET pid = excluded.pid, started = excluded.started, seen_at = excluded.seen_at",
        params![session, tool.pid, tool.started as i64, at.0],
    )?;
    Ok(())
}

impl Store {
    /// [`note`] by itself, without an event.
    pub fn note_tool_process(
        &mut self,
        session: &str,
        tool: ToolProcess,
        now: Millis,
    ) -> Result<()> {
        self.write(now, |tx| note(tx, session, tool, now))
    }

    /// The live session whose tool is one of `ancestors` (a git hook's own, nearest first): the
    /// nearest that matches. `None` when none does, or when one process holds more than one
    /// live session (two conversations in one tool can't be told apart).
    pub fn session_of_ancestors(
        &mut self,
        ancestors: &[ToolProcess],
        now: Millis,
    ) -> Result<Option<String>> {
        self.read(now, |tx| {
            for p in ancestors {
                let mut stmt = tx.prepare_cached(
                    "SELECT session_id FROM tool_processes WHERE pid = ?1 AND started = ?2",
                )?;
                let ids: Vec<String> = stmt
                    .query_map(params![p.pid, p.started as i64], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?;
                let mut live = Vec::new();
                for id in ids {
                    if sessions::find(tx, &id).is_ok_and(|s| s.state.is_open()) {
                        live.push(id);
                    }
                }
                match live.len() {
                    0 => continue,
                    1 => return Ok(live.pop()),
                    _ => return Ok(None),
                }
            }
            Ok(None)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::ToolProcess;
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::session::HookEvent;

    #[test]
    fn a_commit_belongs_to_the_live_session_whose_tool_is_above_it() {
        let mut s = store();
        let tool = ToolProcess {
            pid: 4242,
            started: 7,
        };
        let mut start = event(HookEvent::Start, 1);
        start.tool = Some(tool);
        let sess = s.apply_event(&start, T0).unwrap().session.unwrap();
        let shell = ToolProcess {
            pid: 4300,
            started: 9,
        };
        let terminal = ToolProcess {
            pid: 100,
            started: 1,
        };
        // git ← shell ← the tool ← terminal: the agent's commit.
        assert_eq!(
            s.session_of_ancestors(&[shell, tool, terminal], T0)
                .unwrap(),
            Some(sess.id.clone())
        );
        // The person's own commit in another terminal: nothing.
        assert_eq!(
            s.session_of_ancestors(&[shell, terminal], T0).unwrap(),
            None
        );
        // The same id, reused by another process later: nothing.
        let reused = ToolProcess {
            pid: 4242,
            started: 8,
        };
        assert_eq!(s.session_of_ancestors(&[reused], T0).unwrap(), None);
        // Once the session ends, its tool's commits aren't the session's.
        s.apply_event(&event(HookEvent::End, 2), T0).unwrap();
        assert_eq!(s.session_of_ancestors(&[tool], T0).unwrap(), None);
    }
}
