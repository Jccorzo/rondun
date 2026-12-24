//! Which agent session a commit comes from (open question G1). Each hook event names the
//! process of the tool it runs in (`platform::tool_process`, `Event::tool`), noted in the same
//! write; a git hook walks its own ancestors and asks which live session's tool is among them.
//! A command that only a person may run asks the same ([`SessionAbove`]).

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

/// What runs a command: whether a live session's tool is among the processes above it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionAbove {
    /// None is: a person runs it.
    None,
    /// The nearest that is holds this session.
    One(String),
    /// The nearest that is holds several, which can't be told apart. An agent of one of them runs
    /// it, not a person.
    Several,
    /// Nobody can tell: what started the command has ended (`platform::is_orphan`), as the shell of
    /// one that an agent sent to the background.
    Unknown,
}

impl SessionAbove {
    /// Whether a person runs the command, and no agent.
    pub fn is_a_person(&self) -> bool {
        *self == SessionAbove::None
    }

    /// The session, where it is known which.
    pub fn one(self) -> Option<String> {
        match self {
            SessionAbove::One(id) => Some(id),
            SessionAbove::None | SessionAbove::Several | SessionAbove::Unknown => None,
        }
    }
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

    /// Whether a live session's tool is one of `ancestors` (a command's own, nearest first). The
    /// nearest that is one decides. Never [`SessionAbove::Unknown`]: the caller knows whether
    /// `ancestors` are all there were.
    pub fn session_above(
        &mut self,
        ancestors: &[ToolProcess],
        now: Millis,
    ) -> Result<SessionAbove> {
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
                    if sessions::find(tx, &id)?.state.is_open() {
                        live.push(id);
                    }
                }
                match (live.pop(), live.is_empty()) {
                    (None, _) => continue,
                    (Some(id), true) => return Ok(SessionAbove::One(id)),
                    (Some(_), false) => return Ok(SessionAbove::Several),
                }
            }
            Ok(SessionAbove::None)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use crate::{SessionAbove, ToolProcess};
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
        let above = s.session_above(&[shell, tool, terminal], T0).unwrap();
        assert_eq!(above, SessionAbove::One(sess.id.clone()));
        assert!(!above.is_a_person());
        assert_eq!(above.one(), Some(sess.id));
        // The person's own commit in another terminal.
        let above = s.session_above(&[shell, terminal], T0).unwrap();
        assert_eq!(above, SessionAbove::None);
        assert!(above.is_a_person());
        // The same id, reused by another process later: nothing.
        let reused = ToolProcess {
            pid: 4242,
            started: 8,
        };
        let above = s.session_above(&[reused], T0).unwrap();
        assert_eq!(above, SessionAbove::None);
        // A second session in the same tool: whose commit it is isn't known, but it is no person's.
        let mut second = event(HookEvent::Start, 1);
        second.external_id = "conv-second".into();
        second.tool = Some(tool);
        s.apply_event(&second, T0).unwrap();
        let above = s.session_above(&[shell, tool, terminal], T0).unwrap();
        assert_eq!(above, SessionAbove::Several);
        assert!(!above.is_a_person());
        assert_eq!(above.one(), None);
        // Once a session ends, its tool's commits aren't the session's.
        s.apply_event(&event(HookEvent::End, 2), T0).unwrap();
        let above = s.session_above(&[tool], T0).unwrap();
        assert!(matches!(above, SessionAbove::One(_)), "the second goes on");
        second.event = api::Word(HookEvent::End);
        second.seq = 2;
        s.apply_event(&second, T0).unwrap();
        let above = s.session_above(&[tool], T0).unwrap();
        assert_eq!(above, SessionAbove::None);
    }
}
