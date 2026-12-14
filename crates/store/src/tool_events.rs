//! When a tool's hooks last ran on this machine: the app's Tools screen says "Connected" once
//! an event arrived after our entries were added, and "Waiting for the first event" before.

use crate::{Result, Store};
use rules::session::Agent;
use rules::{ClosedList, Millis};
use rusqlite::params;

impl Store {
    /// Records that a valid hook event arrived from `agent` on this machine, even when the hook
    /// fired outside a tracked repository.
    pub fn note_tool_event(&mut self, agent: Agent, now: Millis) -> Result<()> {
        self.write(now, |tx| {
            tx.execute(
                "INSERT INTO tool_heartbeats (agent, last_event_at) VALUES (?1, ?2)
                 ON CONFLICT (agent) DO UPDATE
                   SET last_event_at = max(tool_heartbeats.last_event_at, excluded.last_event_at)",
                params![agent.as_str(), now.0],
            )?;
            Ok(())
        })
    }

    /// The time of the newest event of `agent`'s sessions or hook heartbeats on this machine, if
    /// there was one.
    pub fn last_event_of(&mut self, agent: Agent, now: Millis) -> Result<Option<Millis>> {
        self.read(now, |tx| {
            let from_sessions: Option<i64> = tx.query_row(
                "SELECT max(last_event_at) FROM sessions WHERE agent = ?1
                 AND machine_id = (SELECT id FROM machine WHERE one = 1)",
                params![agent.as_str()],
                |r| r.get(0),
            )?;
            let from_heartbeat: Option<i64> = tx
                .query_row(
                    "SELECT last_event_at FROM tool_heartbeats WHERE agent = ?1",
                    params![agent.as_str()],
                    |r| r.get(0),
                )
                .ok();
            let newest = match (from_sessions, from_heartbeat) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            Ok(newest.map(Millis))
        })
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
        s.note_tool_event(Agent::Antigravity, rules::Millis(T0.0 + 9))
            .unwrap();
        assert_eq!(
            s.last_event_of(Agent::Antigravity, T0).unwrap(),
            Some(rules::Millis(T0.0 + 9))
        );
    }
}
