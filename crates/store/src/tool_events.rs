//! When a tool's hooks last ran on this machine: the app's Tools screen says "Connected" once
//! an event arrived after our entries were added, and "Waiting for the first event" before.

use crate::{Result, Store};
use rules::session::Agent;
use rules::{ClosedList, Millis};
use rusqlite::params;

impl Store {
    /// The time of the newest event of `agent`'s sessions on this machine, if there was one.
    pub fn last_event_of(&mut self, agent: Agent, now: Millis) -> Result<Option<Millis>> {
        self.read(now, |tx| {
            let at: Option<i64> = tx.query_row(
                "SELECT max(last_event_at) FROM sessions WHERE agent = ?1
                 AND machine_id = (SELECT id FROM machine WHERE one = 1)",
                params![agent.as_str()],
                |r| r.get(0),
            )?;
            Ok(at.map(Millis))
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
    }
}
