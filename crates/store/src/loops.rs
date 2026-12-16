//! A session's loop watch: repetition counts from hooks and from a bounded read of its
//! conversation. Whether a session *is* looping is `rules::ledger::loop_signal`, computed on read
//! with `now` and only while the session is working; the row keeps only the repetition counters
//! and what a warning or a person did (`state`). Fingerprints are SHA-256 digests; no command,
//! tool input or test text is kept here.
use crate::{Result, SessionRow, Store, tallies};
use rules::{
    ClosedList, Code, Millis, Refusal,
    ledger::{LoopFacts, LoopMove, LoopSignal, LoopState, TallyKind, loop_signal, loop_step},
    session::{Agent, PauseReason, SessionMove, SessionState, session_step},
};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

/// One tool invocation observed in an `after_tools` hook, already reduced to a SHA-256 digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDigest {
    pub fingerprint: [u8; 32],
    #[serde(default)]
    pub is_shell: bool,
    #[serde(default)]
    pub is_edit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Watch {
    pub session: String,
    pub repository: String,
    pub session_state: SessionState,
    /// Bytes of the conversation file already read.
    pub offset: u64,
    /// Monotonic count of `after_tools` hook writes since the last turn reset, used to guard
    /// `save_scan` against racing with a hook write.
    pub hook_events: u32,
    pub facts: LoopFacts,
    pub state: LoopState,
    pub warned_at: Option<Millis>,
    /// The tool process "Pause and save" interrupted: pid and start time.
    pub paused_process: Option<(i64, i64)>,
    /// The checkout folder the session works in, from its hooks.
    pub folder: Option<String>,
    pub agent: Agent,
    /// The conversation file the session's hooks named.
    pub transcript: Option<String>,
}

impl Watch {
    /// The signal now, only while the session is actively working.
    pub fn signal(&self, now: Millis) -> Option<LoopSignal> {
        if self.session_state != SessionState::Working {
            return None;
        }
        loop_signal(&self.facts, now)
    }

    /// Whether the core scans this session's transcript file for shell commands and test failures.
    pub fn scans_transcript(&self) -> bool {
        self.agent != Agent::Antigravity && self.transcript.is_some()
    }
}

pub(crate) fn find(tx: &Transaction<'_>, session: &str) -> Result<Option<Watch>> {
    tx.query_row(
        "SELECT w.transcript_offset, w.failing_fingerprint, w.failing_repeats,
           w.command_fingerprint, w.command_repeats, w.tool_calls_since_change,
           w.tool_fingerprint, w.tool_repeats, w.last_tool_at, w.state, w.warned_at,
           w.pause_pid, w.pause_started, s.repository_id, w.folder, s.agent,
           s.transcript_path, s.state
         FROM loop_watch w JOIN sessions s ON s.id = w.session_id WHERE w.session_id = ?1",
        [session],
        |row| {
            let pid: Option<i64> = row.get(11)?;
            let started: Option<i64> = row.get(12)?;
            Ok((
                Watch {
                    session: session.to_owned(),
                    repository: row.get(13)?,
                    session_state: SessionState::Working,
                    offset: row.get::<_, i64>(0)? as u64,
                    hook_events: row.get(5)?,
                    facts: LoopFacts {
                        failing_fingerprint: row.get(1)?,
                        failing_repeats: row.get(2)?,
                        command_fingerprint: row.get(3)?,
                        same_command_repeats: row.get(4)?,
                        tool_fingerprint: row.get(6)?,
                        same_tool_repeats: row.get(7)?,
                        last_tool_at: row.get::<_, Option<i64>>(8)?.map(Millis),
                    },
                    state: LoopState::Clear,
                    warned_at: row.get::<_, Option<i64>>(10)?.map(Millis),
                    paused_process: pid.zip(started),
                    folder: row.get(14)?,
                    agent: Agent::ClaudeCode,
                    transcript: row.get(16)?,
                },
                row.get::<_, String>(9)?,
                row.get::<_, String>(15)?,
                row.get::<_, String>(17)?,
            ))
        },
    )
    .optional()?
    .map(|(mut w, state, agent, session_state)| {
        w.state = state.parse()?;
        w.agent = agent.parse()?;
        w.session_state = session_state.parse()?;
        Ok(w)
    })
    .transpose()
}

pub(crate) fn get(tx: &Transaction<'_>, session: &str) -> Result<Watch> {
    find(tx, session)?.ok_or_else(|| Refusal::new(Code::NotFound).into())
}

fn apply_edit(w: &mut Watch) {
    // An edit ends a warning and resets command/tool repeats; a pause in progress finishes first.
    // A warned or dismissed loop that ends with an edit also starts failing-test repeats over,
    // so the same old runs don't warn again at once.
    w.facts.command_fingerprint = None;
    w.facts.same_command_repeats = 0;
    w.facts.tool_fingerprint = None;
    w.facts.same_tool_repeats = 0;
    if let Ok(moved) = loop_step(w.state, LoopMove::Changed) {
        if moved == LoopState::Clear && w.state != LoopState::Clear {
            w.facts.failing_fingerprint = None;
            w.facts.failing_repeats = 0;
            w.warned_at = None;
        }
        w.state = moved;
    }
}

/// A tool event, in the hook's write: folds real tool-call digests into consecutive repeat counts,
/// resets on edits, and ignores non-tool heartbeats without inflating or breaking streaks.
pub(crate) fn after_tools(
    tx: &Transaction<'_>,
    s: &SessionRow,
    at: Millis,
    edited_paths: bool,
    digests: &[ToolDigest],
    folder: Option<&str>,
) -> Result<()> {
    tx.execute(
        "INSERT INTO loop_watch (session_id, last_change_at) VALUES (?1, ?2)
         ON CONFLICT (session_id) DO NOTHING",
        params![s.id, s.started_at.0],
    )?;
    let old = get(tx, &s.id)?;
    let mut next = old.clone();
    let scans = old.scans_transcript();
    let mut any_edit = false;
    if !digests.is_empty() {
        for d in digests {
            if d.is_edit {
                any_edit = true;
                apply_edit(&mut next);
            } else if d.is_shell {
                next.facts.tool_fingerprint = None;
                next.facts.same_tool_repeats = 0;
                if !scans {
                    if next.facts.command_fingerprint == Some(d.fingerprint) {
                        next.facts.same_command_repeats += 1;
                    } else {
                        next.facts.command_fingerprint = Some(d.fingerprint);
                        next.facts.same_command_repeats = 1;
                    }
                }
            } else {
                if !scans {
                    next.facts.command_fingerprint = None;
                    next.facts.same_command_repeats = 0;
                }
                if next.facts.tool_fingerprint == Some(d.fingerprint) {
                    next.facts.same_tool_repeats += 1;
                } else {
                    next.facts.tool_fingerprint = Some(d.fingerprint);
                    next.facts.same_tool_repeats = 1;
                }
            }
        }
    } else if edited_paths {
        any_edit = true;
        apply_edit(&mut next);
    }
    let changed = tx.execute(
        "UPDATE loop_watch SET last_tool_at = max(coalesce(last_tool_at, ?2), ?2),
           last_change_at = CASE WHEN ?3 THEN max(last_change_at, ?2) ELSE last_change_at END,
           tool_calls_since_change = tool_calls_since_change + 1,
           state = ?4, warned_at = CASE WHEN ?4 = 'clear' THEN NULL ELSE warned_at END,
           failing_fingerprint = ?6, failing_repeats = ?7,
           command_fingerprint = ?8, command_repeats = ?9,
           tool_fingerprint = ?10, tool_repeats = ?11,
           folder = coalesce(?12, folder)
         WHERE session_id = ?1 AND state = ?5",
        params![
            s.id,
            at.0,
            any_edit,
            next.state.as_str(),
            old.state.as_str(),
            next.facts.failing_fingerprint,
            next.facts.failing_repeats,
            next.facts.command_fingerprint,
            next.facts.same_command_repeats,
            next.facts.tool_fingerprint,
            next.facts.same_tool_repeats,
            folder.filter(|f| !f.is_empty()),
        ],
    )?;
    if changed != 1 {
        return Err(Refusal::new(Code::Stale).into());
    }
    // A multi-repo conversation shares one external_id across repositories: an edit in one
    // repository clears command/tool repeats and active warnings on its sibling open sessions.
    if any_edit {
        tx.execute(
            "UPDATE loop_watch
                SET state = CASE WHEN state IN ('warned', 'dismissed') THEN 'clear' ELSE state END,
                    warned_at = CASE WHEN state IN ('warned', 'dismissed') THEN NULL ELSE warned_at END,
                    failing_fingerprint = CASE WHEN state IN ('warned', 'dismissed') THEN NULL ELSE failing_fingerprint END,
                    failing_repeats = CASE WHEN state IN ('warned', 'dismissed') THEN 0 ELSE failing_repeats END,
                    command_fingerprint = NULL,
                    command_repeats = 0,
                    tool_fingerprint = NULL,
                    tool_repeats = 0,
                    last_change_at = max(last_change_at, ?2)
              WHERE session_id != ?1
                AND session_id IN (
                    SELECT id FROM sessions
                     WHERE machine_id = ?3 AND agent = ?4 AND external_id = ?5
                       AND ended_at IS NULL
                )",
            params![s.id, at.0, s.machine_id, s.agent.as_str(), s.external_id],
        )?;
    }
    Ok(())
}

/// A turn finished (`TurnDone`) or a new prompt started (`Prompt`): clear any live or dismissed
/// warning and start the turn's repetition counts over, keeping `transcript_offset` and `folder`.
/// A pause in progress or personal pause is left alone (cleared only by `resumed`).
pub(crate) fn turn_ended(tx: &Transaction<'_>, session: &str, at: Millis) -> Result<()> {
    let Some(old) = find(tx, session)? else {
        return Ok(());
    };
    let Ok(next) = loop_step(old.state, LoopMove::TurnEnded) else {
        return Ok(());
    };
    tx.execute(
        "UPDATE loop_watch SET state = ?2, warned_at = NULL,
           failing_fingerprint = NULL, failing_repeats = 0,
           command_fingerprint = NULL, command_repeats = 0,
           tool_fingerprint = NULL, tool_repeats = 0,
           tool_calls_since_change = 0, last_tool_at = NULL,
           last_change_at = max(last_change_at, ?3)
         WHERE session_id = ?1 AND state = ?4",
        params![session, next.as_str(), at.0, old.state.as_str()],
    )?;
    Ok(())
}

/// The session moved on from a personal pause (the person typed in the tool again): the
/// watch starts over, so the old counts don't warn again at once.
pub(crate) fn resumed(tx: &Transaction<'_>, session: &str, at: Millis) -> Result<()> {
    let Some(old) = find(tx, session)? else {
        return Ok(());
    };
    let Ok(next) = loop_step(old.state, LoopMove::Resume) else {
        return Ok(());
    };
    tx.execute(
        "UPDATE loop_watch SET state = ?2, warned_at = NULL, pause_pid = NULL,
           pause_started = NULL, failing_fingerprint = NULL, failing_repeats = 0,
           command_fingerprint = NULL, command_repeats = 0,
           tool_fingerprint = NULL, tool_repeats = 0,
           tool_calls_since_change = 0, last_tool_at = NULL,
           last_change_at = max(last_change_at, ?3)
         WHERE session_id = ?1 AND state = ?4",
        params![session, next.as_str(), at.0, old.state.as_str()],
    )?;
    Ok(())
}

/// Moves the watch with `mv`, guarded by the state it was read in.
fn step(tx: &Transaction<'_>, old: &Watch, mv: LoopMove, at: Millis) -> Result<LoopState> {
    let next = loop_step(old.state, mv)?;
    let changed = tx.execute(
        "UPDATE loop_watch SET state = ?2,
           warned_at = CASE WHEN ?2 = 'clear' THEN NULL ELSE coalesce(warned_at, ?3) END,
           pause_pid = CASE WHEN ?2 IN ('pausing', 'paused') THEN pause_pid END,
           pause_started = CASE WHEN ?2 IN ('pausing', 'paused') THEN pause_started END
         WHERE session_id = ?1 AND state = ?4",
        params![old.session, next.as_str(), at.0, old.state.as_str()],
    )?;
    if changed != 1 {
        return Err(Refusal::new(Code::Stale).into());
    }
    Ok(next)
}

impl Store {
    pub fn loop_watch(&mut self, session: &str, now: Millis) -> Result<Option<Watch>> {
        self.read(now, |tx| find(tx, session))
    }

    /// Saves a conversation read. Refused (`false`) when the watch changed while the file was
    /// read; the next pass reads again from the saved offset.
    pub fn save_scan(&mut self, old: &Watch, new: &Watch, now: Millis) -> Result<bool> {
        let offset = i64::try_from(new.offset)
            .map_err(|_| Refusal::with_message(Code::BadInput, "The offset is too large."))?;
        self.write(now, |tx| {
            let n = tx.execute(
                "UPDATE loop_watch SET transcript_offset = ?1, failing_fingerprint = ?2,
                   failing_repeats = ?3, command_fingerprint = ?4, command_repeats = ?5
                 WHERE session_id = ?6 AND transcript_offset = ?7 AND last_tool_at IS ?8
                   AND state = ?9 AND tool_calls_since_change = ?10",
                params![
                    offset,
                    new.facts.failing_fingerprint,
                    new.facts.failing_repeats,
                    new.facts.command_fingerprint,
                    new.facts.same_command_repeats,
                    old.session,
                    old.offset as i64,
                    old.facts.last_tool_at.map(|t| t.0),
                    old.state.as_str(),
                    old.hook_events,
                ],
            )?;
            Ok(n == 1)
        })
    }

    /// This machine's working sessions with a watch, and any pause still to finish.
    pub fn watched_sessions(&mut self, now: Millis) -> Result<Vec<Watch>> {
        self.read(now, |tx| {
            let mut q = tx.prepare(
                "SELECT w.session_id FROM loop_watch w JOIN sessions s ON s.id = w.session_id
                 WHERE ((s.ended_at IS NULL AND s.state = 'working') OR w.state = 'pausing')
                   AND s.machine_id = (SELECT id FROM machine WHERE one = 1)",
            )?;
            let ids = q
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ids.iter().map(|id| get(tx, id)).collect()
        })
    }

    /// Warns once: `clear → warned` and a `loop_warning` tally in one write, only when the
    /// session is working and a repetition signal holds at `now` under the write lock.
    pub fn warn_loop(&mut self, session: &str, now: Millis) -> Result<Option<LoopSignal>> {
        self.write(now, |tx| {
            let Some(old) = find(tx, session)? else {
                return Ok(None);
            };
            let Some(signal) = old.signal(now) else {
                return Ok(None);
            };
            if old.state != LoopState::Clear {
                return Ok(None);
            }
            step(tx, &old, LoopMove::Warn, now)?;
            tallies::add(tx, &old.repository, TallyKind::LoopWarning, now)?;
            Ok(Some(signal))
        })
    }

    /// The person dismissed the warning: `warned → dismissed`.
    pub fn dismiss_loop(&mut self, session: &str, now: Millis) -> Result<Watch> {
        self.write(now, |tx| {
            let old = get(tx, session)?;
            step(tx, &old, LoopMove::Dismiss, now)?;
            get(tx, session)
        })
    }

    /// "Pause and save", after its checkpoint: the session becomes paused by the person and the
    /// watch `pausing`, with the tool process to interrupt, in one write.
    pub fn pause_loop(&mut self, session: &str, now: Millis) -> Result<Watch> {
        self.write(now, |tx| {
            let s = crate::sessions::get(tx, session)?;
            let to = session_step(Some(s.state), SessionMove::Pause(PauseReason::Person))?;
            let old = get(tx, session)?;
            step(tx, &old, LoopMove::Pause, now)?;
            let changed = tx.execute(
                "UPDATE sessions SET state = ?2, pause_reason = ?3 WHERE id = ?1 AND state = ?4",
                params![
                    session,
                    to.as_str(),
                    PauseReason::Person.as_str(),
                    s.state.as_str()
                ],
            )?;
            if changed != 1 {
                return Err(Refusal::new(Code::Stale).into());
            }
            tx.execute(
                "UPDATE loop_watch SET (pause_pid, pause_started) =
                   (SELECT pid, started FROM tool_processes WHERE session_id = ?1)
                 WHERE session_id = ?1",
                [session],
            )?;
            get(tx, session)
        })
    }

    /// The interrupted process is gone: `pausing → paused` and a `loop_paused` tally in one
    /// write. `false` when another pass finished it first.
    pub fn loop_stopped(&mut self, session: &str, now: Millis) -> Result<bool> {
        self.write(now, |tx| {
            let Some(old) = find(tx, session)? else {
                return Ok(false);
            };
            if old.state != LoopState::Pausing {
                return Ok(false);
            }
            step(tx, &old, LoopMove::Stopped, now)?;
            tallies::add(tx, &old.repository, TallyKind::LoopPaused, now)?;
            Ok(true)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::ToolDigest;
    use crate::{sessions::tests::event, test_support::*};
    use rules::{
        ClosedList, Millis,
        ledger::{LoopSignal, LoopState, SAME_COMMAND, SAME_TOOL_CALLS},
        session::{Agent, HookEvent, PauseReason, SessionState},
    };

    fn tally(db: &crate::Store, kind: &str) -> i64 {
        db.conn()
            .query_row(
                "SELECT coalesce(sum(n), 0) FROM tallies WHERE kind = ?1",
                [kind],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn session_id(db: &mut crate::Store) -> String {
        db.conn()
            .query_row("SELECT id FROM sessions", [], |r| r.get(0))
            .unwrap()
    }

    fn tool(fp: u8) -> ToolDigest {
        ToolDigest {
            fingerprint: [fp; 32],
            is_shell: false,
            is_edit: false,
        }
    }

    fn shell(fp: u8) -> ToolDigest {
        ToolDigest {
            fingerprint: [fp; 32],
            is_shell: true,
            is_edit: false,
        }
    }

    fn edit(fp: u8) -> ToolDigest {
        ToolDigest {
            fingerprint: [fp; 32],
            is_shell: false,
            is_edit: true,
        }
    }

    /// Repeated identical non-shell tool calls so `SameToolCall` holds at `now`.
    fn looping(db: &mut crate::Store) -> (String, Millis) {
        for seq in 1..=i64::from(SAME_TOOL_CALLS) {
            let mut e = event(HookEvent::AfterTools, seq);
            e.at = T0.0 + seq * 1_000;
            e.tool_digests = vec![tool(9)];
            db.apply_event(&e, Millis(e.at)).unwrap();
        }
        let id = session_id(db);
        let now = Millis(T0.0 + i64::from(SAME_TOOL_CALLS) * 1_000);
        (id, now)
    }

    #[test]
    fn repeated_identical_tool_calls_count_up_and_an_edit_or_other_call_resets() {
        let mut db = store();
        // Distinct tool calls never build a repeat streak, even past 20 minutes.
        for seq in 1..=25 {
            let mut e = event(HookEvent::AfterTools, seq);
            e.at = T0.0 + seq * Millis::minutes(1).0;
            e.tool_digests = vec![tool(seq as u8)];
            db.apply_event(&e, Millis(e.at)).unwrap();
        }
        let id = session_id(&mut db);
        let t = Millis(T0.0 + 25 * Millis::minutes(1).0);
        assert_eq!(db.warn_loop(&id, t).unwrap(), None);

        // Five identical calls warn once as SameToolCall, even with heartbeats in between.
        for i in 1..=i64::from(SAME_TOOL_CALLS) {
            let mut e = event(HookEvent::AfterTools, 100 + i * 2);
            e.at = t.0 + i * 1_000;
            e.tool_digests = vec![tool(42)];
            db.apply_event(&e, Millis(e.at)).unwrap();
            // A non-tool heartbeat (empty digests) neither increments nor breaks the streak.
            let mut hb = event(HookEvent::AfterTools, 100 + i * 2 + 1);
            hb.at = t.0 + i * 1_000 + 500;
            db.apply_event(&hb, Millis(hb.at)).unwrap();
        }
        let now = Millis(t.0 + i64::from(SAME_TOOL_CALLS) * 1_000 + 500);
        let w = db.loop_watch(&id, now).unwrap().unwrap();
        assert_eq!(w.facts.same_tool_repeats, SAME_TOOL_CALLS);
        assert_eq!(
            db.warn_loop(&id, now).unwrap(),
            Some(LoopSignal::SameToolCall)
        );

        // An edit (even without repo code_paths, e.g. a plan file) clears the warning and count.
        let mut ed = event(HookEvent::AfterTools, 200);
        ed.at = now.0 + 1_000;
        ed.tool_digests = vec![edit(1)];
        db.apply_event(&ed, Millis(ed.at)).unwrap();
        let w = db.loop_watch(&id, Millis(ed.at)).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Clear);
        assert_eq!(w.facts.same_tool_repeats, 0);
    }

    #[test]
    fn antigravity_repeated_shell_commands_warn_and_edits_reset() {
        let mut db = store();
        for seq in 1..=i64::from(SAME_COMMAND) {
            let mut e = event(HookEvent::AfterTools, seq);
            e.agent = api::Word(Agent::Antigravity);
            e.at = T0.0 + seq * 1_000;
            e.ran_shell = true;
            e.tool_digests = vec![shell(7)];
            db.apply_event(&e, Millis(e.at)).unwrap();
        }
        let id = session_id(&mut db);
        let now = Millis(T0.0 + i64::from(SAME_COMMAND) * 1_000);
        assert_eq!(
            db.warn_loop(&id, now).unwrap(),
            Some(LoopSignal::SameCommand)
        );
    }

    #[test]
    fn turn_done_and_new_prompt_clear_warnings_and_idle_sessions_never_warn() {
        let mut db = store();
        let (id, now) = looping(&mut db);
        assert_eq!(
            db.warn_loop(&id, now).unwrap(),
            Some(LoopSignal::SameToolCall)
        );
        // Turn finishes ("Your turn"): warning clears and session leaves watched_sessions.
        let mut done = event(HookEvent::TurnDone, 50);
        done.at = now.0 + 1_000;
        db.apply_event(&done, Millis(done.at)).unwrap();
        let w = db.loop_watch(&id, Millis(done.at)).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Clear);
        assert_eq!(w.facts.same_tool_repeats, 0);
        assert!(db.watched_sessions(Millis(done.at)).unwrap().is_empty());

        // Starting a new prompt resets any partial repeat count from before.
        let mut p = event(HookEvent::Prompt, 51);
        p.at = now.0 + 2_000;
        db.apply_event(&p, Millis(p.at)).unwrap();
        for i in 1..i64::from(SAME_TOOL_CALLS) {
            let mut e = event(HookEvent::AfterTools, 51 + i);
            e.at = now.0 + 2_000 + i * 1_000;
            e.tool_digests = vec![tool(3)];
            db.apply_event(&e, Millis(e.at)).unwrap();
        }
        let mut p2 = event(HookEvent::Prompt, 70);
        p2.at = now.0 + 10_000;
        db.apply_event(&p2, Millis(p2.at)).unwrap();
        let mut one_more = event(HookEvent::AfterTools, 71);
        one_more.at = now.0 + 11_000;
        one_more.tool_digests = vec![tool(3)];
        db.apply_event(&one_more, Millis(one_more.at)).unwrap();
        let w = db.loop_watch(&id, Millis(one_more.at)).unwrap().unwrap();
        assert_eq!(w.facts.same_tool_repeats, 1);
        assert_eq!(db.warn_loop(&id, Millis(one_more.at)).unwrap(), None);
    }

    #[test]
    fn editing_in_a_sibling_repo_clears_a_multi_repo_sessions_warning() {
        let mut db = store();
        let (id_a, now) = looping(&mut db);
        assert!(db.warn_loop(&id_a, now).unwrap().is_some());
        // Same conversation (conv-1) edits a file in a second repository.
        let mut sibling = event(HookEvent::AfterTools, 100);
        sibling.root_key = "path:/work/other".into();
        sibling.repository_name = "other".into();
        sibling.at = now.0 + 1_000;
        sibling.tool_digests = vec![edit(5)];
        db.apply_event(&sibling, Millis(sibling.at)).unwrap();
        let w = db.loop_watch(&id_a, Millis(sibling.at)).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Clear);
        assert_eq!(w.facts.same_tool_repeats, 0);
    }

    #[test]
    fn a_loop_is_warned_once_and_counted_once() {
        let mut db = store();
        let (id, now) = looping(&mut db);
        assert!(db.warn_loop(&id, now).unwrap().is_some());
        assert!(db.warn_loop(&id, now).unwrap().is_none());
        assert_eq!(tally(&db, "loop_warning"), 1);
        let w = db.dismiss_loop(&id, now).unwrap();
        assert_eq!(w.state, LoopState::Dismissed);
        assert!(db.warn_loop(&id, now).unwrap().is_none());
        // An edit clears it; a new loop is warned again.
        let mut edit = event(HookEvent::AfterTools, 100);
        edit.at = now.0;
        edit.paths.push("src/lib.rs".into());
        db.apply_event(&edit, now).unwrap();
        let w = db.loop_watch(&id, now).unwrap().unwrap();
        assert_eq!((w.state, w.warned_at), (LoopState::Clear, None));
    }

    #[test]
    fn no_warning_without_a_signal() {
        let mut db = store();
        db.apply_event(&event(HookEvent::AfterTools, 1), T0)
            .unwrap();
        let id = session_id(&mut db);
        assert_eq!(db.warn_loop(&id, T0).unwrap(), None);
        assert!(db.dismiss_loop(&id, T0).is_err());
        assert!(db.pause_loop(&id, T0).is_err());
    }

    #[test]
    fn pausing_pauses_the_session_and_finishes_once() {
        let mut db = store();
        let (id, now) = looping(&mut db);
        db.warn_loop(&id, now).unwrap().unwrap();
        db.conn()
            .execute(
                "INSERT INTO tool_processes (session_id, pid, started, seen_at) VALUES (?1, 4242, 77, 0)",
                [&id],
            )
            .unwrap();
        let w = db.pause_loop(&id, now).unwrap();
        assert_eq!(w.state, LoopState::Pausing);
        assert_eq!(w.paused_process, Some((4242, 77)));
        let (state, reason): (String, String) = db
            .conn()
            .query_row(
                "SELECT state, pause_reason FROM sessions WHERE id = ?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(state, SessionState::Paused.as_str());
        assert_eq!(reason, PauseReason::Person.as_str());
        // A pause in progress is still watched, and finished once.
        assert_eq!(db.watched_sessions(now).unwrap().len(), 1);
        assert!(db.loop_stopped(&id, now).unwrap());
        assert!(!db.loop_stopped(&id, now).unwrap());
        assert_eq!(tally(&db, "loop_paused"), 1);
        // The tool's end hook after the interrupt leaves the personal pause.
        db.apply_event(&event(HookEvent::End, 500), now).unwrap();
        let w = db.loop_watch(&id, now).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Paused);
        // The person types again: the session works and the watch starts over.
        let mut prompt = event(HookEvent::Prompt, 501);
        prompt.at = now.0 + 1;
        db.apply_event(&prompt, now).unwrap();
        let w = db.loop_watch(&id, now).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Clear);
        assert_eq!(w.facts.same_tool_repeats, 0);
        assert_eq!(w.paused_process, None);
    }

    #[test]
    fn a_scan_is_dropped_when_the_tool_ran_meanwhile() {
        let mut db = store();
        db.apply_event(&event(HookEvent::AfterTools, 1), T0)
            .unwrap();
        let id = session_id(&mut db);
        let old = db.loop_watch(&id, T0).unwrap().unwrap();
        let mut new = old.clone();
        new.offset = 900;
        new.facts.failing_repeats = 2;
        new.facts.failing_fingerprint = Some([7; 32]);
        db.apply_event(&event(HookEvent::AfterTools, 2), T0)
            .unwrap();
        assert!(!db.save_scan(&old, &new, T0).unwrap());
        let old = db.loop_watch(&id, T0).unwrap().unwrap();
        assert!(db.save_scan(&old, &new, T0).unwrap());
        let saved = db.loop_watch(&id, T0).unwrap().unwrap();
        assert_eq!((saved.offset, saved.facts.failing_repeats), (900, 2));
    }

    #[test]
    fn an_edit_after_a_warning_starts_the_repeats_over_and_the_folder_is_kept() {
        let mut db = store();
        let (id, now) = looping(&mut db);
        let old = db.loop_watch(&id, now).unwrap().unwrap();
        let mut new = old.clone();
        new.facts.failing_repeats = 3;
        new.facts.failing_fingerprint = Some([1; 32]);
        assert!(db.save_scan(&old, &new, now).unwrap());
        db.warn_loop(&id, now).unwrap().unwrap();
        let mut edit = event(HookEvent::AfterTools, 100);
        edit.at = now.0;
        edit.folder = Some("/work/app".into());
        edit.paths.push("src/lib.rs".into());
        db.apply_event(&edit, now).unwrap();
        let w = db.loop_watch(&id, now).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Clear);
        assert_eq!(w.facts.failing_repeats, 0);
        assert_eq!(w.facts.failing_fingerprint, None);
        assert_eq!(w.folder.as_deref(), Some("/work/app"));
    }

    #[test]
    fn a_warning_said_to_the_tool_is_counted() {
        let mut db = store();
        let mut other = event(HookEvent::AfterTools, 1);
        other.external_id = "conv-2".into();
        other.paths.push("src/lib.rs".into());
        db.apply_event(&other, T0).unwrap();
        let mut before = event(HookEvent::BeforeEdit, 2);
        before.paths.push("src/lib.rs".into());
        let answer = db.apply_event(&before, T0).unwrap();
        assert_eq!(answer.context.is_some(), tally(&db, "edit_warning") == 1);
        assert!(answer.context.is_some());
    }
}
