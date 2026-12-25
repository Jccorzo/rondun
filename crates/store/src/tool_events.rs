//! When a tool's hooks last ran on this machine: the app's Tools screen says "Connected" once
//! an event arrived after our entries were added, and "Waiting for the first event" before.

use crate::{Result, Store};
use rules::session::Agent;
use rules::{ClosedList, Millis};
use rusqlite::{OptionalExtension, Transaction, params};

/// The time of the newest event of `agent`'s sessions or hook heartbeats on this machine.
fn last_event(tx: &Transaction<'_>, agent: Agent) -> Result<Option<Millis>> {
    let from_sessions: Option<i64> = tx
        .prepare_cached(
            "SELECT max(last_event_at) FROM sessions WHERE agent = ?1
         AND machine_id = (SELECT id FROM machine WHERE one = 1)",
        )?
        .query_row(params![agent.as_str()], |r| r.get(0))?;
    let from_heartbeat: Option<i64> = tx
        .prepare_cached("SELECT last_event_at FROM tool_heartbeats WHERE agent = ?1")?
        .query_row(params![agent.as_str()], |r| r.get(0))
        .optional()?;
    Ok(from_sessions.max(from_heartbeat).map(Millis))
}

impl Store {
    /// Records that a valid hook event arrived from `agent` on this machine at `at`, even when the
    /// hook fired outside a tracked repository. An event that a session took says that already:
    /// then nothing is written, so an ordinary hook writes the store once.
    pub fn note_tool_event(&mut self, agent: Agent, at: Millis) -> Result<()> {
        self.write(at, |tx| {
            if last_event(tx, agent)? >= Some(at) {
                return Ok(());
            }
            tx.execute(
                "INSERT INTO tool_heartbeats (agent, last_event_at) VALUES (?1, ?2)
                 ON CONFLICT (agent) DO UPDATE
                   SET last_event_at = max(tool_heartbeats.last_event_at, excluded.last_event_at)",
                params![agent.as_str(), at.0],
            )?;
            Ok(())
        })
    }

    /// The time of the newest event of `agent`'s sessions or hook heartbeats on this machine, if
    /// there was one.
    pub fn last_event_of(&mut self, agent: Agent, now: Millis) -> Result<Option<Millis>> {
        self.read(now, |tx| last_event(tx, agent))
    }
}

#[cfg(test)]
mod tests {
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use rules::session::{Agent, HookEvent};

    #[test]
    fn the_newest_event_of_a_tool_on_this_machine() {
        let mut s = store();
        assert_eq!(s.last_event_of(Agent::ClaudeCode, T0).unwrap(), None);
        s.apply_event(&event(HookEvent::Start, 1), T0).unwrap();
        s.apply_event(&event(HookEvent::TurnDone, 5), T0).unwrap();
        assert_eq!(
            s.last_event_of(Agent::ClaudeCode, T0).unwrap(),
            Some(rules::Millis(T0.0 + 5))
        );
        assert_eq!(s.last_event_of(Agent::Codex, T0).unwrap(), None);
        // The session's event says it: no write of its own.
        s.note_tool_event(Agent::ClaudeCode, rules::Millis(T0.0 + 5))
            .unwrap();
        let beats = |s: &crate::Store| -> i64 {
            s.conn()
                .query_row("SELECT count(*) FROM tool_heartbeats", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(beats(&s), 0);
        s.note_tool_event(Agent::Antigravity, rules::Millis(T0.0 + 9))
            .unwrap();
        assert_eq!(beats(&s), 1);
        assert_eq!(
            s.last_event_of(Agent::Antigravity, T0).unwrap(),
            Some(rules::Millis(T0.0 + 9))
        );
    }
}
