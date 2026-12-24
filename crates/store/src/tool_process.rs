//! Who runs a command: a person, an agent, or nobody can say ([`RunBy`], open question G1). Each hook
//! event names the process of the tool it runs in (`platform::tool_process`, `Event::tool`), noted
//! in the same write. A command looks at what is above it (`platform::above`) and asks which of
//! those is a tool's: for the session a commit comes from, and for what only a person decides.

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

/// Who runs a command: the one answer to that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunBy {
    /// No coding tool is above it, and who started it still runs.
    Person,
    /// The process of a coding tool is above it. The session, when the nearest tool that holds an
    /// open one holds only that. Several can't be told apart. And one that is over names nothing,
    /// but its agent goes on until its tool stops: after a takeover, or when its person ended it.
    Agent(Option<String>),
    /// Nobody can say: what started the command has ended (`platform::Above::starter_unknown`), as
    /// the shell of one that an agent sent to the background.
    Unknown,
}

impl RunBy {
    /// The session, where it is known which.
    pub fn session(self) -> Option<String> {
        match self {
            RunBy::Agent(session) => session,
            RunBy::Person | RunBy::Unknown => None,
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

    /// Who runs the command that `above` is above of.
    pub fn run_by(&mut self, above: &platform::Above, now: Millis) -> Result<RunBy> {
        self.read(now, |tx| {
            let mut a_tool = false;
            for p in &above.processes {
                let mut stmt = tx.prepare_cached(
                    "SELECT session_id FROM tool_processes WHERE pid = ?1 AND started = ?2",
                )?;
                let ids: Vec<String> = stmt
                    .query_map(params![p.pid, p.started as i64], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?;
                a_tool |= !ids.is_empty();
                let mut open = Vec::new();
                for id in ids {
                    if sessions::find(tx, &id)?.state.is_open() {
                        open.push(id);
                    }
                }
                if let Some(id) = open.pop() {
                    return Ok(RunBy::Agent(open.is_empty().then_some(id)));
                }
            }
            Ok(match (a_tool, above.starter_unknown) {
                (true, _) => RunBy::Agent(None),
                (false, true) => RunBy::Unknown,
                (false, false) => RunBy::Person,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::sessions::tests::event;
    use crate::test_support::*;
    use crate::{RunBy, ToolProcess};
    use platform::{Above, ProcessInfo};
    use rules::ClosedList;
    use rules::session::{HookEvent, SessionState};
    use rusqlite::params;

    /// What is above a command: processes by id and start time, nearest first.
    fn above(processes: &[(u32, u64)]) -> Above {
        let info = |&(pid, started): &(u32, u64)| ProcessInfo {
            pid,
            parent: 1,
            started,
            name: "x".into(),
            session: None,
        };
        Above {
            processes: processes.iter().map(info).collect(),
            starter_unknown: false,
        }
    }

    const SHELL: (u32, u64) = (4300, 9);
    const TOOL: (u32, u64) = (4242, 7);
    const TERMINAL: (u32, u64) = (100, 1);

    fn in_tool(kind: HookEvent, seq: i64) -> crate::Event {
        let mut e = event(kind, seq);
        e.tool = Some(ToolProcess {
            pid: TOOL.0,
            started: TOOL.1,
        });
        e
    }

    #[test]
    fn a_commit_belongs_to_the_live_session_whose_tool_is_above_it() {
        let mut s = store();
        let start = in_tool(HookEvent::Start, 1);
        let id = s.apply_event(&start, T0).unwrap().session.unwrap().id;
        // git ← shell ← the tool ← terminal: the agent's commit.
        let agents = above(&[SHELL, TOOL, TERMINAL]);
        let by = s.run_by(&agents, T0).unwrap();
        assert_eq!(by, RunBy::Agent(Some(id.clone())));
        assert_eq!(by.session(), Some(id));
        // The person's own commit in another terminal.
        let by = s.run_by(&above(&[SHELL, TERMINAL]), T0).unwrap();
        assert_eq!(by, RunBy::Person);
        assert_eq!(by.session(), None);
        // The same id, reused by another process later: nothing.
        let reused = above(&[(TOOL.0, TOOL.1 + 1)]);
        assert_eq!(s.run_by(&reused, T0).unwrap(), RunBy::Person);
        // A second session in the same tool: whose commit it is isn't known, but it is no person's.
        let mut second = in_tool(HookEvent::Start, 1);
        second.external_id = "conv-second".into();
        let second_id = s.apply_event(&second, T0).unwrap().session.unwrap().id;
        assert_eq!(s.run_by(&agents, T0).unwrap(), RunBy::Agent(None));
        // Once a session ends, its tool's commits aren't the session's.
        s.apply_event(&event(HookEvent::End, 2), T0).unwrap();
        let by = s.run_by(&agents, T0).unwrap();
        assert_eq!(by, RunBy::Agent(Some(second_id)), "the second goes on");
        second.event = api::Word(HookEvent::End);
        second.seq = 2;
        s.apply_event(&second, T0).unwrap();
        assert_eq!(s.run_by(&agents, T0).unwrap(), RunBy::Agent(None));
    }

    /// A takeover, an admin or a person ends a session, and its tool still runs: what it runs is an
    /// agent's, for no session. When another tool with an open one is further up, it is that one's.
    #[test]
    fn a_tool_whose_session_is_over_is_no_person() {
        let mut s = store();
        let start = in_tool(HookEvent::Start, 1);
        let id = s.apply_event(&start, T0).unwrap().session.unwrap().id;
        let agents = above(&[SHELL, TOOL, TERMINAL]);
        for &state in SessionState::ALL {
            s.write(T0, |tx| {
                let paused = (state == SessionState::Paused).then_some("person");
                let ended = (!state.is_open()).then_some(T0.0);
                tx.execute(
                    "UPDATE sessions SET state = ?2, pause_reason = ?3, ended_at = ?4 WHERE id = ?1",
                    params![id, state.as_str(), paused, ended],
                )?;
                Ok(())
            })
            .unwrap();
            let want = state.is_open().then(|| id.clone());
            let by = s.run_by(&agents, T0).unwrap();
            assert_eq!(by, RunBy::Agent(want), "{state}");
        }
        let mut outer = in_tool(HookEvent::Start, 1);
        outer.external_id = "conv-outer".into();
        outer.tool = Some(ToolProcess {
            pid: TERMINAL.0,
            started: TERMINAL.1,
        });
        let outer = s.apply_event(&outer, T0).unwrap().session.unwrap().id;
        assert_eq!(s.run_by(&agents, T0).unwrap(), RunBy::Agent(Some(outer)));
    }

    /// Who started the command has ended. A tool above it says more than that.
    #[test]
    fn nobody_can_say_who_started_what_has_no_starter() {
        let mut s = store();
        s.apply_event(&in_tool(HookEvent::Start, 1), T0).unwrap();
        for processes in [&[SHELL][..], &[]] {
            let mut alone = above(processes);
            alone.starter_unknown = true;
            assert_eq!(s.run_by(&alone, T0).unwrap(), RunBy::Unknown);
        }
        let mut agents = above(&[SHELL, TOOL]);
        agents.starter_unknown = true;
        let by = s.run_by(&agents, T0).unwrap();
        assert!(matches!(by, RunBy::Agent(Some(_))), "{by:?}");
    }
}
