//! Agent sessions and the hook events that move them (plan 01, 3.4 and section 5).
//!
//! One event is one write transaction: find or start the session, apply the move `rules`
//! decides with the old state in the `WHERE`, renew its claim, record what it edited, give
//! work without a ticket its item, and, for a team repository, add the change to the outbox.

use crate::claims;
use crate::error::word;
use crate::outbox;
use crate::repositories::{self, RepositorySpec};
use crate::{Result, Store, ToolProcess, new_id};
use api::Word;
use rules::actions::Surface;
use rules::claim::{ClaimMove, ClaimState, EditVerdict, claim_step, lease_length};
use rules::repository::{Home, ShareStatus, Watching};
use rules::session::{
    Agent, HookEvent, PauseReason, SessionMove, SessionState, SessionStatus, SessionWord,
    hook_move, session_step,
};
use rules::{ClosedList, Code, Millis, Refusal};
use rusqlite::{OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};

/// One hook event, as the hook gives it to the store, and as it is written to `spool/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// The cleaned origin address, else `path:<root>`: decided by the hook.
    pub root_key: String,
    pub repository_name: String,
    pub agent: Word<Agent>,
    /// The tool's own conversation id.
    pub external_id: String,
    /// The conversation this one belongs to, when the tool says (Antigravity's
    /// `rootConversationId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub event: Word<HookEvent>,
    /// For `turn_failed`: why, as the adapter read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Word<PauseReason>>,
    /// `Some(false)` for an agent nobody watches (release 3); `None` when the tool doesn't say,
    /// which counts as attended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attended: Option<bool>,
    /// When the event happened, by the machine's clock.
    pub at: i64,
    /// The machine's number for the event: it grows with time (the hook uses nanoseconds), so a
    /// late event, such as one read back from the spool, never undoes a newer one.
    pub seq: i64,
    /// Repository paths with `/` that the tool edited (`after_tools`) or is about to edit
    /// (`before_edit`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Tool invocations observed in `after_tools`, in order, as SHA-256 digests (no input text).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_digests: Vec<crate::loops::ToolDigest>,
    /// On `prompt`: the prompt's title, shortened and with secrets hidden by the adapter. The
    /// first one names work without a ticket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The same event delivered more than once (Grok's terminal runs the hook from 2 or 3 files)
    /// carries the same key; only the first is applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat_key: Option<String>,
    /// The turn ran a shell command.
    #[serde(default)]
    pub ran_shell: bool,
    /// Whether the tool shows text the hook answers with for this event. Antigravity can't at
    /// `before_edit`: a warning then waits for the session's next event that can.
    #[serde(default = "yes")]
    pub carries_context: bool,
    /// Whether what waits for the session's agent, and is said once, goes with that answer. Not
    /// with a subagent's: its own edit gets its reason, and the rest goes on waiting.
    #[serde(default = "yes")]
    pub takes_waiting: bool,
    /// On `start`: the tool's own transcript file (Claude Code's `transcript_path`), kept for
    /// checkpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    /// On `prompt`: the person's message word for word. It stays on this machine; a checkpoint
    /// redacts it before anything leaves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The checkout folder the tool works in (the folder that holds `.git`, as the system
    /// writes it); a repository can have several (worktrees). Kept even while watching is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// On `turn_failed` for a usage limit: when the limit resets, as the hook read it from the
    /// tool's words (`rules::stop::reset_at`). Only the time is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_resets_at: Option<i64>,
    /// The process of the tool the event comes from, so a commit made below it names this session
    /// (open question G1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolProcess>,
}

fn yes() -> bool {
    true
}

impl Event {
    pub fn repository(&self) -> RepositorySpec {
        RepositorySpec {
            root_key: self.root_key.clone(),
            name: self.repository_name.clone(),
        }
    }

    fn attended(&self) -> bool {
        self.attended.unwrap_or(true)
    }
}

/// What one event did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventOutcome {
    /// The session after the event.
    Applied,
    /// Older than an event already applied to the session: nothing changed.
    Late,
    /// Its repeat key was applied before: nothing changed.
    Repeated,
    /// The repository isn't watched, or an end arrived for a session never seen.
    Ignored,
    /// The conversation's work was taken over (or revoked): nothing changed, and the agent is
    /// told to stop. A `before_edit` gets the verdict `refuse`.
    Refused,
}

/// The store's answer to one event: what the hook tells the tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventAnswer {
    pub outcome: EventOutcome,
    /// The session after the event (`None` when ignored).
    pub session: Option<SessionRow>,
    /// The item the session holds after the event.
    pub item: Option<String>,
    /// For `before_edit`: allow, warn or refuse.
    pub verdict: Option<EditVerdict>,
    /// Text for the agent now: the verdict's reason, or a warning that waited for an event that
    /// carries context.
    pub context: Option<String>,
}

impl EventAnswer {
    fn nothing(outcome: EventOutcome, session: Option<SessionRow>) -> EventAnswer {
        EventAnswer {
            outcome,
            session,
            item: None,
            verdict: None,
            context: None,
        }
    }
}

/// A session, read with its derived status, word and share status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRow {
    pub id: String,
    pub repository_id: String,
    pub handle: String,
    pub agent: Agent,
    pub external_id: String,
    pub machine_id: String,
    pub generation: i64,
    pub attended: bool,
    pub state: SessionState,
    pub pause_reason: Option<PauseReason>,
    pub started_at: Millis,
    pub last_event_at: Millis,
    pub last_event_seq: i64,
    pub ended_at: Option<Millis>,
    pub status: SessionStatus,
    pub word: SessionWord,
    pub share: ShareStatus,
    pub title: Option<String>,
    /// While stopped at a usage limit: when it resets, when the tool said.
    pub limit_resets_at: Option<Millis>,
    /// Its last event that shows work (`rules::session_link::moves_mark`), and when.
    pub mark: i64,
    pub worked_at: Millis,
    /// Another conversation started it (a subagent).
    pub is_child: bool,
}

pub(crate) const COLUMNS: &str = "id, repository_id, agent, external_id, machine_id, generation, attended, state, pause_reason, started_at, last_event_at, last_event_seq, ended_at, status, word, share, title, limit_resets_at, coalesce(worked_seq, last_event_seq), coalesce(worked_at, last_event_at), parent_external_id IS NOT NULL";

pub(crate) fn from_row(r: &Row<'_>) -> Result<SessionRow> {
    let id: String = r.get(0)?;
    Ok(SessionRow {
        // Derived from the id, as the server derives it: never stored.
        handle: rules::session::handle(&id),
        id,
        repository_id: r.get(1)?,
        agent: word(&r.get::<_, String>(2)?)?,
        external_id: r.get(3)?,
        machine_id: r.get(4)?,
        generation: r.get(5)?,
        attended: r.get::<_, i64>(6)? == 1,
        state: word(&r.get::<_, String>(7)?)?,
        pause_reason: r
            .get::<_, Option<String>>(8)?
            .map(|w| word(&w))
            .transpose()?,
        started_at: Millis(r.get(9)?),
        last_event_at: Millis(r.get(10)?),
        last_event_seq: r.get(11)?,
        ended_at: r.get::<_, Option<i64>>(12)?.map(Millis),
        status: word(&r.get::<_, String>(13)?)?,
        word: word(&r.get::<_, String>(14)?)?,
        share: word(&r.get::<_, String>(15)?)?,
        title: r.get(16)?,
        limit_resets_at: r.get::<_, Option<i64>>(17)?.map(Millis),
        mark: r.get(18)?,
        worked_at: Millis(r.get(19)?),
        is_child: r.get(20)?,
    })
}

pub(crate) fn get(tx: &Transaction<'_>, id: &str) -> Result<SessionRow> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM temp.session_now WHERE id = ?1"
    ))?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(r) => from_row(r),
        None => Err(Refusal::new(Code::NotFound).into()),
    }
}

/// A session by its id or its handle, as typed (`rules::session::resolve_handle`: `s_` and six
/// or more of the id's letters and digits). A handle two sessions share is refused, naming the
/// longer handles; it never picks one.
/// The paths a session edited (`touches`), each with the last time it did, newest first.
pub(crate) fn touched(tx: &Transaction<'_>, session: &str) -> Result<Vec<(String, Millis)>> {
    let mut stmt = tx.prepare_cached(
        "SELECT path, last_at FROM touches WHERE session_id = ?1 ORDER BY last_at DESC, path",
    )?;
    let rows = stmt.query_map([session], |r| {
        Ok((r.get::<_, String>(0)?, Millis(r.get::<_, i64>(1)?)))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(crate) fn find(tx: &Transaction<'_>, id_or_handle: &str) -> Result<SessionRow> {
    let exact: Option<String> = tx
        .prepare_cached("SELECT id FROM sessions WHERE id = ?1")?
        .query_row([id_or_handle], |r| r.get(0))
        .optional()?;
    let id = match exact {
        Some(id) => id,
        None => {
            let mut stmt = tx.prepare_cached("SELECT id FROM sessions")?;
            let ids = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            let found =
                rules::session::resolve_handle(id_or_handle, ids.iter().map(String::as_str));
            match found {
                rules::session::HandleMatch::None => {
                    return Err(Refusal::with_message(
                        Code::NotFound,
                        format!("No session `{}` on this machine.", id_or_handle.trim()),
                    )
                    .into());
                }
                other => other.refusal(id_or_handle)?.to_owned(),
            }
        }
    };
    get(tx, &id)
}

fn open_states() -> String {
    SessionState::ALL
        .iter()
        .filter(|s| s.is_open())
        .map(|s| format!("'{}'", s.as_str()))
        .collect::<Vec<_>>()
        .join(",")
}

/// Leaves a line for the agent of an open session, for the context of its next hook event, after
/// what waits for it already. The same line isn't left twice.
pub(crate) fn warn(tx: &Transaction<'_>, session: &str, line: &str) -> Result<()> {
    tx.execute(
        &format!(
            "UPDATE sessions SET pending_warning = CASE
               WHEN pending_warning IS NULL THEN ?1
               WHEN instr(char(10) || pending_warning || char(10), char(10) || ?1 || char(10)) > 0
                 THEN pending_warning
               ELSE pending_warning || char(10) || ?1 END
             WHERE id = ?2 AND state IN ({})",
            open_states()
        ),
        params![line, session],
    )?;
    Ok(())
}

/// Gives what waits for the agent of `from`, a session that is over, to `to`, which goes on with
/// its work.
pub(crate) fn carry_warning(tx: &Transaction<'_>, from: &str, to: &str) -> Result<()> {
    let waiting: Option<String> = tx.query_row(
        "SELECT pending_warning FROM sessions WHERE id = ?1",
        [from],
        |r| r.get(0),
    )?;
    if let Some(line) = waiting {
        warn(tx, to, &line)?;
        tx.execute(
            "UPDATE sessions SET pending_warning = NULL WHERE id = ?1",
            [from],
        )?;
    }
    Ok(())
}

/// Starts a session row: `none → working`, with the next generation if the conversation ran
/// before.
fn start(
    tx: &Transaction<'_>,
    repo: &repositories::RepositoryRow,
    machine: &str,
    e: &Event,
    generation: i64,
) -> Result<String> {
    let state = session_step(None, SessionMove::Start)?;
    let length = lease_length(state, e.attended(), repo.lease, repo.idle_lease);
    let id = new_id();
    let mark: Option<(i64, i64)> = tx
        .query_row(
            "SELECT coalesce(worked_seq, last_event_seq), coalesce(worked_at, last_event_at)
             FROM sessions WHERE repository_id = ?1 AND agent = ?2 AND machine_id = ?3
               AND external_id = ?4 ORDER BY generation DESC LIMIT 1",
            params![repo.id, e.agent.0.as_str(), machine, e.external_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (worked_seq, worked_at) = mark.unwrap_or((e.seq, e.at));
    {
        tx.execute(
            "INSERT INTO sessions (id, repository_id, attended, agent, external_id,
               machine_id, generation, state, started_at, last_event_at, last_event_seq,
               fresh_until, parent_external_id, worked_seq, worked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                id,
                repo.id,
                e.attended() as i64,
                e.agent.0.as_str(),
                e.external_id,
                machine,
                generation,
                state.as_str(),
                e.at,
                // One less than the event, so the event that starts it applies.
                e.seq - 1,
                (Millis(e.at) + length).0,
                e.parent_id,
                worked_seq,
                worked_at,
            ],
        )?;
    }
    Ok(id)
}

/// Applies one event inside a write. Used by [`Store::apply_event`] and by the spool.
pub(crate) fn apply(tx: &Transaction<'_>, e: &Event, now: Millis) -> Result<EventAnswer> {
    let repo = repositories::ensure(tx, &e.repository())?;
    if let Some(folder) = e.folder.as_deref().filter(|f| !f.is_empty()) {
        tx.execute(
            "INSERT INTO checkouts (repository_id, folder, first_seen_at, last_seen_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT (repository_id, folder)
             DO UPDATE SET last_seen_at = max(last_seen_at, excluded.last_seen_at)",
            params![repo.id, folder, e.at],
        )?;
    }
    if repo.watching == Watching::Off {
        return Ok(EventAnswer::nothing(EventOutcome::Ignored, None));
    }
    let mut repeated_edit = false;
    if let Some(key) = &e.repeat_key {
        let fresh = tx.execute(
            "INSERT INTO applied_keys (key, at) VALUES (?1, ?2) ON CONFLICT (key) DO NOTHING",
            params![key, e.at],
        )?;
        if fresh == 0 {
            if e.event.0 != HookEvent::BeforeEdit {
                return Ok(EventAnswer::nothing(EventOutcome::Repeated, None));
            }
            // The hook must still check the takeover when the tool retries an edit.
            repeated_edit = true;
        }
    }
    let machine = crate::machine::id(tx)?;
    let open: Option<(String, i64)> = tx
        .query_row(
            &format!(
                "SELECT id, last_event_seq FROM sessions WHERE repository_id = ?1 AND agent = ?2
                 AND machine_id = ?3 AND external_id = ?4 AND state IN ({})",
                open_states()
            ),
            params![repo.id, e.agent.0.as_str(), machine, e.external_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if repeated_edit {
        let session = open.as_ref().map(|(id, _)| get(tx, id)).transpose()?;
        return Ok(EventAnswer::nothing(EventOutcome::Repeated, session));
    }
    let (id, fresh_start) = match open {
        Some((id, last)) => {
            if !rules::session::event_applies(Some(last), e.seq) {
                return Ok(EventAnswer::nothing(
                    EventOutcome::Late,
                    Some(get(tx, &id)?),
                ));
            }
            (id, false)
        }
        None => {
            let latest: Option<(i64, String, i64, String)> = tx
                .query_row(
                    "SELECT generation, state, last_event_seq, id FROM sessions
                      WHERE repository_id = ?1
                     AND agent = ?2 AND machine_id = ?3 AND external_id = ?4
                     ORDER BY generation DESC LIMIT 1",
                    params![repo.id, e.agent.0.as_str(), machine, e.external_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            // A late event of a closed session doesn't start a new one.
            if let Some((_, _, last, _)) = &latest
                && !rules::session::event_applies(Some(*last), e.seq)
            {
                return Ok(EventAnswer::nothing(EventOutcome::Late, None));
            }
            let latest_state = latest
                .as_ref()
                .map(|(_, s, ..)| word::<SessionState>(s))
                .transpose()?;
            // After a takeover, the old conversation's writes are refused (plan 01, 3.7).
            if let Err(refusal) = rules::session::closed_conversation_event(latest_state, e.event.0)
            {
                return Ok(EventAnswer {
                    outcome: EventOutcome::Refused,
                    session: None,
                    item: None,
                    verdict: (e.event.0 == HookEvent::BeforeEdit)
                        .then_some(rules::claim::EditVerdict::Refuse),
                    context: Some(refusal.message),
                });
            }
            // An end for a conversation never seen, or already ended, changes nothing.
            if e.event.0 == HookEvent::End {
                return Ok(EventAnswer::nothing(EventOutcome::Ignored, None));
            }
            let generation = match &latest {
                Some((g, ..)) if rules::session::start_needs_new_generation(latest_state) => g + 1,
                Some((g, ..)) => *g,
                None => 1,
            };
            // Tools don't always send a start (rondun connected mid-conversation): the
            // first event of any kind starts the session.
            let id = start(tx, &repo, &machine, e, generation)?;
            if let Some((_, _, _, before)) = &latest {
                carry_warning(tx, before, &id)?;
            }
            (id, true)
        }
    };
    let before = get(tx, &id)?;
    if rules::session::ends_process_only(e.event.0, before.pause_reason) {
        // Leave the failure's sequence intact so the sweep cannot reopen a dismissed stop.
        crate::launches::note_session_event(tx, &id, e.event.0, Millis(e.at))?;
        return Ok(EventAnswer::nothing(EventOutcome::Ignored, Some(before)));
    }
    let mv = hook_move(e.event.0, e.reason.map(|r| r.0));
    let to = match mv {
        // The start that made the row is already applied.
        Some(SessionMove::Start) if fresh_start => before.state,
        Some(mv) => session_step(Some(before.state), mv)?,
        None => before.state,
    };
    let pause_reason = match (to, mv) {
        (SessionState::Paused, Some(SessionMove::Pause(r))) => Some(r.as_str()),
        (SessionState::Paused, _) => before.pause_reason.map(|r| r.as_str()),
        _ => None,
    };
    // When a usage limit resets: the one rule of `rules`, which the server calls too.
    let limit_resets_at = rules::session::limit_resets_at(
        to,
        mv,
        e.limit_resets_at.map(Millis),
        before.limit_resets_at,
    )
    .map(|t| t.0);
    let ended_at = (!to.is_open()).then_some(now.0);
    let length = lease_length(to, e.attended(), repo.lease, repo.idle_lease);
    let title = e
        .title
        .as_deref()
        .filter(|t| rules::item::check_title(t).is_ok());
    if e.event.0 == HookEvent::Prompt {
        // The session's mark is still the one it stopped with.
        crate::session_links::keep_ended_stop(tx, &before, repo.lease, (e.seq, Millis(e.at)))?;
    }
    let changed = tx.execute(
        "UPDATE sessions SET state = ?1, pause_reason = ?2, ended_at = ?3,
           last_event_at = max(last_event_at, ?4), last_event_seq = ?5, fresh_until = ?6,
           title = coalesce(title, ?9), transcript_path = coalesce(?10, transcript_path),
           limit_resets_at = ?11, parent_external_id = coalesce(parent_external_id, ?13),
           worked_seq = iif(?12, ?5, coalesce(worked_seq, last_event_seq)),
           worked_at = iif(?12, max(coalesce(worked_at, 0), ?4), coalesce(worked_at, last_event_at))
         WHERE id = ?7 AND state = ?8 AND last_event_seq < ?5",
        params![
            to.as_str(),
            pause_reason,
            ended_at,
            e.at,
            e.seq,
            (Millis(e.at) + length).0,
            id,
            before.state.as_str(),
            title,
            e.transcript_path,
            limit_resets_at,
            rules::session_link::moves_mark(mv),
            e.parent_id,
        ],
    )?;
    if changed != 1 {
        return Err(Refusal::new(Code::Stale).into());
    }
    if let Some(tool) = e.tool {
        crate::tool_process::note(tx, &id, tool, Millis(e.at))?;
    }
    crate::launches::note_session_event(tx, &id, e.event.0, Millis(e.at))?;
    if let (HookEvent::Prompt, Some(text)) = (e.event.0, &e.prompt) {
        tx.execute(
            "INSERT INTO prompts (session_id, seq, at, text) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (session_id, seq) DO NOTHING",
            params![id, e.seq, e.at, text],
        )?;
    }

    let mut item = claims::held_item(tx, &id)?;
    if !to.is_open() {
        // The end hook releases its claim in the same write (plan 01, 3.4).
        if item.is_some() {
            let next = claim_step(
                ClaimState::Held,
                ClaimMove::Release {
                    by_its_session_or_person: true,
                },
            )?;
            tx.execute(
                "UPDATE claims SET state = ?1, ended_at = ?2 WHERE session_id = ?3 AND state = 'held'",
                params![next.as_str(), now.0, id],
            )?;
            item = None;
        }
    } else if item.is_some() {
        claims::renew(tx, &id, length, now)?;
    }

    let mut verdict = None;
    let mut context = None;
    if e.event.0 == HookEvent::BeforeEdit && !e.paths.is_empty() {
        let (v, reason) = claims::edit_check(tx, &repo, &id, &e.paths, now)?;
        verdict = Some(v);
        if let Some(reason) = reason {
            if e.carries_context {
                context = Some(reason);
            } else {
                warn(tx, &id, &reason)?;
            }
        }
    }
    if e.takes_waiting && context.is_none() {
        // A warning that waited for an event whose answer the session's agent reads, and what
        // became of its messages.
        let waiting: Option<String> = tx.query_row(
            "SELECT pending_warning FROM sessions WHERE id = ?1",
            [&id],
            |r| r.get(0),
        )?;
        if waiting.is_some() {
            tx.execute(
                "UPDATE sessions SET pending_warning = NULL WHERE id = ?1",
                [&id],
            )?;
        }
        let mut lines: Vec<String> = waiting.into_iter().collect();
        lines.extend(crate::sent::take_lines(tx, &repo.id, &id)?);
        context = (!lines.is_empty()).then(|| lines.join("\n"));
    }

    if repo.home != Home::Machine {
        let body = api::requests::ChangeBody::SessionEvent {
            session: api::SessionId::new(&id),
            agent: e.agent,
            external_id: e.external_id.clone(),
            generation: before.generation as i32,
            attended: e.attended(),
            event: e.event,
            reason: e.reason,
            title: title.map(str::to_owned),
            limit_resets_at: limit_resets_at.map(api::Time),
            child: before.is_child || e.parent_id.is_some(),
        };
        outbox::enqueue_change(tx, &repo.id, &id, body, e.seq, Millis(e.at))?;
    }

    if e.event.0 == HookEvent::AfterTools {
        crate::loops::after_tools(
            tx,
            &before,
            Millis(e.at),
            !e.paths.is_empty(),
            &e.tool_digests,
            e.folder.as_deref(),
        )?;
    }
    if before.pause_reason == Some(PauseReason::Person)
        && to != SessionState::Paused
        && to.is_open()
    {
        crate::loops::resumed(tx, &id, Millis(e.at))?;
    } else if matches!(e.event.0, HookEvent::TurnDone | HookEvent::Prompt) {
        crate::loops::turn_ended(tx, &id, Millis(e.at))?;
    }
    // After the event's own change, so the team knows the session before what it touched.
    if e.event.0 == HookEvent::AfterTools && !e.paths.is_empty() && to.is_open() {
        for path in &e.paths {
            tx.execute(
                "INSERT INTO touches (session_id, path, first_at, last_at) VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT (session_id, path) DO UPDATE SET last_at = max(last_at, excluded.last_at)",
                params![id, path, e.at],
            )?;
        }
        if repo.home != Home::Machine {
            // What was really edited, so teammates' edit checks see it.
            let body = api::requests::ChangeBody::Touched {
                session: api::SessionId::new(&id),
                paths: e.paths.clone(),
            };
            outbox::enqueue_change(tx, &repo.id, &id, body, e.seq, Millis(e.at))?;
        }
        // A session that edits files gets a work item by itself (plan 01, "Work without a
        // ticket").
        if item.is_none() {
            item = Some(create_local_work_item(
                tx,
                &repo,
                &id,
                e.seq,
                Millis(e.at),
                now,
            )?);
        }
    }

    // A session that stops (rate limit, billing, error) before editing also needs a work item
    // so the person can continue it right away.
    if to == SessionState::Paused && item.is_none() {
        item = Some(create_local_work_item(
            tx,
            &repo,
            &id,
            e.seq,
            Millis(e.at),
            now,
        )?);
    }

    if context.is_some() {
        // A warning the tool shows now, counted for the weekly view.
        crate::tallies::add(
            tx,
            &repo.id,
            rules::ledger::TallyKind::EditWarning,
            Millis(e.at),
        )?;
    }
    let session = get(tx, &id)?;
    crate::stops::observe(tx, &session, now)?;
    Ok(EventAnswer {
        outcome: EventOutcome::Applied,
        session: Some(session),
        item,
        verdict,
        context,
    })
}

/// Queues the end of a session this machine closed by itself, without a hook event, so the team
/// server closes it too. Once per session: an end already queued, sent or refused is not sent
/// again. Its number is the one after the session's last event, so the server takes it as newer
/// and a later event of the conversation is never late because of it.
pub(crate) fn queue_end(tx: &Transaction<'_>, id: &str, now: Millis) -> Result<()> {
    let s = get(tx, id)?;
    if repositories::get(tx, &s.repository_id)?.home == Home::Machine {
        return Ok(());
    }
    let queued: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM outbox WHERE entity = ?1 AND kind = 'change'
           AND json_extract(body, '$.event') = ?2)",
        params![id, HookEvent::End.as_str()],
        |r| r.get(0),
    )?;
    if queued {
        return Ok(());
    }
    let body = api::requests::ChangeBody::SessionEvent {
        session: api::SessionId::new(id),
        agent: s.agent.into(),
        external_id: s.external_id,
        generation: s.generation as i32,
        attended: s.attended,
        event: HookEvent::End.into(),
        reason: None,
        title: None,
        limit_resets_at: None,
        child: s.is_child,
    };
    let seq = s.last_event_seq.saturating_add(1);
    outbox::enqueue_change(tx, &s.repository_id, id, body, seq, now)?;
    Ok(())
}

/// The work item of a session that holds none: the item it held last, when that claim ended
/// only because its lease ran out ([`claims::lapsed_item`]) and the item is still free, else a
/// new item. The sweep that ends lapsed claims only tidies, so a session it tidied goes on with
/// its item as one it didn't.
fn create_local_work_item(
    tx: &Transaction<'_>,
    repo: &repositories::RepositoryRow,
    session_id: &str,
    seq: i64,
    at: Millis,
    now: Millis,
) -> Result<String> {
    let s = get(tx, session_id)?;
    if !s.state.is_open() {
        return Err(Refusal::new(Code::SessionOver).into());
    }
    if s.status.may_write()
        && let Some(item) = claims::lapsed_item(tx, session_id)?
    {
        match claims::take(tx, &item, session_id, None, Surface::Agent, now) {
            Ok(_) => return Ok(item),
            // Closed or taken meanwhile: this work gets an item of its own.
            Err(crate::StoreError::Refused(_)) => {}
            Err(e) => return Err(e),
        }
    }
    let title = s
        .title
        .clone()
        .unwrap_or_else(|| format!("Work in {}", repo.name));
    let new_item = crate::items::create_local(tx, &repo.id, &title, Some(session_id), now)?;
    if repo.home != Home::Machine {
        let body = api::requests::ChangeBody::ItemCreated {
            item: api::ItemId::new(&new_item),
            title,
        };
        outbox::enqueue_change(tx, &repo.id, &new_item, body, seq, at)?;
    }
    if s.status.may_write() {
        claims::take(tx, &new_item, session_id, None, Surface::Agent, now)?;
    } else {
        let claim_id = new_id();
        let length = lease_length(s.state, s.attended, repo.lease, repo.idle_lease);
        tx.execute(
            "INSERT INTO claims (id, item_id, session_id, lease_until, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![claim_id, new_item, session_id, (now + length).0, now.0],
        )?;
        if repo.home != Home::Machine {
            let body = serde_json::json!({
                "item": new_item,
                "session": session_id,
            });
            outbox::enqueue_request(
                tx,
                &repo.id,
                "claim",
                &[&claim_id],
                &body,
                &new_item,
                Surface::Agent,
                now,
            )?;
        }
    }
    Ok(new_item)
}

impl Store {
    /// Applies one hook event in one write transaction. [`crate::StoreError::Busy`] when the
    /// write lock isn't free within [`crate::LOCK_WAIT`]: the hook then spools the event
    /// ([`crate::spool::write`]).
    pub fn apply_event(&mut self, event: &Event, now: Millis) -> Result<EventAnswer> {
        self.write(now, |tx| apply(tx, event, now))
    }

    /// A session by its id or its handle.
    /// The paths a session edited, each with the last time it did, newest first.
    pub fn touched(&mut self, session: &str, now: Millis) -> Result<Vec<(String, Millis)>> {
        self.read(now, |tx| touched(tx, session))
    }

    pub fn session(&mut self, id_or_handle: &str, now: Millis) -> Result<SessionRow> {
        self.read(now, |tx| find(tx, id_or_handle))
    }

    /// The open session of the tool's conversation `external_id` in the repository `root_key`, and
    /// the item it holds: whose event it is, for one that isn't recorded.
    pub fn session_of_conversation(
        &mut self,
        root_key: &str,
        agent: Agent,
        external_id: &str,
        now: Millis,
    ) -> Result<Option<(SessionRow, Option<String>)>> {
        self.read(now, |tx| {
            let id: Option<String> = tx
                .query_row(
                    &format!(
                        "SELECT s.id FROM sessions s JOIN repositories r ON r.id = s.repository_id
                          WHERE r.root_key = ?1 AND s.agent = ?2 AND s.external_id = ?3
                            AND s.machine_id = (SELECT id FROM machine WHERE one = 1)
                            AND s.state IN ({})",
                        open_states()
                    ),
                    params![root_key, agent.as_str(), external_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(id) = id else {
                return Ok(None);
            };
            let item = claims::held_item(tx, &id)?;
            Ok(Some((get(tx, &id)?, item)))
        })
    }

    /// Ensures an open (working, idle, or paused) session holds a work item so a handover can
    /// offer a takeover even if the session never triggered an edit-path hook.
    pub fn ensure_session_item(&mut self, session_id: &str, now: Millis) -> Result<String> {
        self.write(now, |tx| {
            let s = find(tx, session_id)?;
            if let Some(existing) = claims::held_item(tx, &s.id)? {
                return Ok(existing);
            }
            let repo = repositories::get(tx, &s.repository_id)?;
            let seq = s.last_event_seq.saturating_add(1);
            create_local_work_item(tx, &repo, &s.id, seq, now, now)
        })
    }

    /// The open sessions of a repository on this machine, newest first.
    pub fn open_sessions(&mut self, repository: &str, now: Millis) -> Result<Vec<SessionRow>> {
        self.read(now, |tx| {
            let machine: Option<String> = tx
                .prepare_cached("SELECT id FROM machine WHERE one = 1")?
                .query_row([], |r| r.get(0))
                .optional()?;
            let mut stmt = tx.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM temp.session_now WHERE repository_id = ?1
                 AND machine_id = ?2 AND state IN ({}) ORDER BY last_event_at DESC, id",
                open_states()
            ))?;
            let mut rows = stmt.query(params![repository, machine])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(from_row(r)?);
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_support::*;

    pub fn event(kind: HookEvent, seq: i64) -> Event {
        Event {
            root_key: "path:/work/app".into(),
            repository_name: "app".into(),
            agent: Word(Agent::ClaudeCode),
            external_id: "conv-1".into(),
            parent_id: None,
            event: Word(kind),
            reason: None,
            attended: None,
            at: T0.0 + seq,
            seq,
            paths: vec![],
            tool_digests: vec![],
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: None,
            limit_resets_at: None,
            tool: None,
        }
    }

    fn session(a: EventAnswer) -> SessionRow {
        a.session.expect("a session")
    }

    #[test]
    fn events_move_the_session_and_a_late_one_changes_nothing() {
        let mut s = store();
        let a = session(s.apply_event(&event(HookEvent::Start, 1), T0).unwrap());
        assert_eq!(a.state, SessionState::Working);
        assert_eq!(a.word, SessionWord::Working);
        assert_eq!(a.share, ShareStatus::OnlyHere);
        let b = session(s.apply_event(&event(HookEvent::TurnDone, 3), T0).unwrap());
        assert_eq!(b.id, a.id);
        assert_eq!(b.state, SessionState::Idle);
        assert_eq!(b.word, SessionWord::Waiting);
        // A prompt from before the turn ended, read back late from the spool.
        let late = s.apply_event(&event(HookEvent::Prompt, 2), T0).unwrap();
        assert_eq!(late.outcome, EventOutcome::Late);
        assert_eq!(s.session(&a.id, T0).unwrap().state, SessionState::Idle);
    }

    #[test]
    fn the_transcript_path_and_every_prompt_are_kept() {
        let mut s = store();
        let mut st = event(HookEvent::Start, 1);
        st.transcript_path = Some("/home/ana/.claude/projects/x/conv-1.jsonl".into());
        let id = session(s.apply_event(&st, T0).unwrap()).id;
        for (seq, text) in [(2, "first, word for word"), (3, "second")] {
            let mut p = event(HookEvent::Prompt, seq);
            p.prompt = Some(text.into());
            s.apply_event(&p, T0).unwrap();
        }
        let path: Option<String> = s
            .conn()
            .query_row(
                "SELECT transcript_path FROM sessions WHERE id = ?1",
                [&id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            path.as_deref(),
            Some("/home/ana/.claude/projects/x/conv-1.jsonl")
        );
        let texts: Vec<String> = s
            .conn()
            .prepare("SELECT text FROM prompts WHERE session_id = ?1 ORDER BY seq")
            .unwrap()
            .query_map([&id], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(texts, ["first, word for word", "second"]);
    }

    #[test]
    fn a_repeated_event_is_applied_once() {
        let mut s = store();
        let mut e = event(HookEvent::Prompt, 1);
        e.repeat_key = Some("k1".into());
        assert_eq!(
            s.apply_event(&e, T0).unwrap().outcome,
            EventOutcome::Applied
        );
        e.seq = 2;
        assert_eq!(
            s.apply_event(&e, T0).unwrap().outcome,
            EventOutcome::Repeated
        );
    }

    #[test]
    fn a_pause_keeps_its_reason_and_any_later_event_works_again() {
        let mut s = store();
        let mut e = event(HookEvent::TurnFailed, 1);
        e.reason = Some(Word(PauseReason::RateLimit));
        let p = session(s.apply_event(&e, T0).unwrap());
        assert_eq!(p.state, SessionState::Paused);
        assert_eq!(p.pause_reason, Some(PauseReason::RateLimit));
        assert_eq!(p.word, SessionWord::Stopped);
        let w = session(s.apply_event(&event(HookEvent::Prompt, 2), T0).unwrap());
        assert_eq!(w.state, SessionState::Working);
        assert_eq!(w.pause_reason, None);
    }

    #[test]
    fn a_limit_keeps_when_it_resets_until_the_session_works_again() {
        let mut s = store();
        let resets = T0.0 + 3 * 3_600_000;
        let mut e = event(HookEvent::TurnFailed, 1);
        e.reason = Some(Word(PauseReason::RateLimit));
        e.limit_resets_at = Some(resets);
        let p = session(s.apply_event(&e, T0).unwrap());
        assert_eq!(p.limit_resets_at, Some(Millis(resets)));
        let board = s.board(&p.repository_id, Surface::App, T0).unwrap();
        assert_eq!(board.sessions[0].limit_resets_at, Some(api::Time(resets)));
        // Another failure without a time forgets it; billing has none.
        let mut again = event(HookEvent::TurnFailed, 2);
        again.reason = Some(Word(PauseReason::Billing));
        again.limit_resets_at = Some(resets);
        assert_eq!(
            session(s.apply_event(&again, T0).unwrap()).limit_resets_at,
            None
        );
        e.seq = 3;
        assert_eq!(
            session(s.apply_event(&e, T0).unwrap()).limit_resets_at,
            Some(Millis(resets))
        );
        // Working again: cleared.
        let w = session(s.apply_event(&event(HookEvent::Prompt, 4), T0).unwrap());
        assert_eq!(w.limit_resets_at, None);
    }

    #[test]
    fn a_session_goes_quiet_when_read_after_its_lease() {
        let mut s = store();
        let a = session(s.apply_event(&event(HookEvent::Prompt, 1), T0).unwrap());
        let later = T0 + rules::repository::LEASE_DEFAULT + Millis::MINUTE;
        assert_eq!(s.session(&a.id, later).unwrap().word, SessionWord::Quiet);
        // Nothing was written: read again at the old time, it is working.
        assert_eq!(s.session(&a.id, T0).unwrap().word, SessionWord::Working);
    }

    #[test]
    fn an_ended_conversation_starts_again_as_a_new_generation() {
        let mut s = store();
        let a = session(s.apply_event(&event(HookEvent::Start, 1), T0).unwrap());
        let ended = session(s.apply_event(&event(HookEvent::End, 2), T0).unwrap());
        assert_eq!(ended.state, SessionState::Ended);
        assert_eq!(ended.word, SessionWord::Ended);
        assert!(ended.ended_at.is_some());
        // A second end changes nothing.
        assert_eq!(
            s.apply_event(&event(HookEvent::End, 3), T0)
                .unwrap()
                .outcome,
            EventOutcome::Ignored
        );
        let b = session(s.apply_event(&event(HookEvent::Start, 4), T0).unwrap());
        assert_ne!(b.id, a.id);
        assert_eq!(b.generation, 2);
        // A late prompt of the old one starts nothing.
        assert_eq!(
            s.apply_event(&event(HookEvent::Prompt, 1), T0)
                .unwrap()
                .outcome,
            EventOutcome::Late
        );
    }

    #[test]
    fn editing_files_gives_work_without_a_ticket_its_item() {
        let mut s = store();
        let mut p = event(HookEvent::Prompt, 1);
        p.title = Some("Fix the login page".into());
        s.apply_event(&p, T0).unwrap();
        let mut e = event(HookEvent::AfterTools, 2);
        e.paths = vec!["src/main.rs".into()];
        let a = s.apply_event(&e, T0).unwrap();
        let item = a.item.expect("an item");
        let row = s.item(&item, T0).unwrap();
        assert_eq!(row.title, "Fix the login page");
        assert_eq!(row.holder.as_deref(), Some(a.session.unwrap().id.as_str()));
        assert_eq!(row.status, rules::item::ItemStatus::InProgress);
        // The end releases it in the same write.
        s.apply_event(&event(HookEvent::End, 3), T0).unwrap();
        let row = s.item(&item, T0).unwrap();
        assert_eq!(row.holder, None);
        assert_eq!(row.status, rules::item::ItemStatus::Ready);
    }

    /// A claim whose lease ran out is ended by the sweep, which only tidies. The session's next
    /// edit goes on with the same item; it got a second item for the same work.
    #[test]
    fn a_session_whose_claim_was_swept_goes_on_with_its_item() {
        let items = |s: &mut Store| -> i64 {
            s.conn()
                .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
                .unwrap()
        };
        let edit = |s: &mut Store, conversation: &str, seq: i64, now: Millis| {
            let mut e = event(HookEvent::AfterTools, seq);
            e.external_id = conversation.into();
            e.at = now.0;
            e.paths = vec!["src/main.rs".into()];
            s.apply_event(&e, now).unwrap()
        };
        let mut s = store();
        let first = edit(&mut s, "conv-1", 1, T0);
        let item = first.item.expect("an item");
        let me = first.session.unwrap().id;
        let later = T0 + Millis::hours(30);
        assert_eq!(s.sweep_claims(later).unwrap(), 1);
        let again = edit(&mut s, "conv-1", 2, later);
        assert_eq!(again.item.as_deref(), Some(item.as_str()));
        assert_eq!(items(&mut s), 1);
        assert_eq!(
            s.item(&item, later).unwrap().holder.as_deref(),
            Some(me.as_str())
        );

        // Swept again, and another session took the item meanwhile: this work gets a new item.
        let much_later = later + Millis::hours(30);
        assert_eq!(s.sweep_claims(much_later).unwrap(), 1);
        let other = edit(&mut s, "conv-2", 3, much_later);
        let other_item = other.item.expect("the other session's own item");
        s.release(
            &other.session.unwrap().id,
            rules::actions::Surface::Agent,
            much_later,
        )
        .unwrap();
        let theirs = {
            let mut e = event(HookEvent::Start, 4);
            e.external_id = "conv-3".into();
            e.at = much_later.0;
            s.apply_event(&e, much_later).unwrap().session.unwrap().id
        };
        s.claim(
            &item,
            &theirs,
            None,
            rules::actions::Surface::Agent,
            much_later,
        )
        .unwrap();
        let mine = edit(&mut s, "conv-1", 5, much_later);
        let new_item = mine.item.expect("a new item");
        assert!(new_item != item && new_item != other_item);

        // A claim the session released is not taken again by itself.
        s.release(&me, rules::actions::Surface::Agent, much_later)
            .unwrap();
        let after_release = edit(&mut s, "conv-1", 6, much_later);
        assert_ne!(after_release.item.as_deref(), Some(new_item.as_str()));
    }

    #[test]
    fn an_unwatched_repository_records_nothing() {
        let mut s = store();
        let r = repo(&mut s);
        s.set_watching(&r.id, Watching::Off, T0).unwrap();
        assert_eq!(
            s.apply_event(&event(HookEvent::Start, 1), T0)
                .unwrap()
                .outcome,
            EventOutcome::Ignored
        );
    }

    #[test]
    fn the_second_session_hears_about_the_first_before_it_edits_the_same_file() {
        let mut s = store();
        let mut a = event(HookEvent::AfterTools, 1);
        a.paths = vec!["src/lib.rs".into()];
        s.apply_event(&a, T0).unwrap();
        let mut b = event(HookEvent::BeforeEdit, 2);
        b.external_id = "conv-2".into();
        b.paths = vec!["src/lib.rs".into()];
        let answer = s.apply_event(&b, T0).unwrap();
        assert_eq!(answer.verdict, Some(EditVerdict::Warn));
        assert!(answer.context.unwrap().contains("src/lib.rs"));
        // Another file: allowed, nothing to say.
        b.seq = 3;
        b.paths = vec!["README.md".into()];
        let answer = s.apply_event(&b, T0).unwrap();
        assert_eq!(answer.verdict, Some(EditVerdict::Allow));
        assert_eq!(answer.context, None);
    }

    #[test]
    fn a_warning_waits_for_an_event_that_carries_context() {
        let mut s = store();
        let mut a = event(HookEvent::AfterTools, 1);
        a.paths = vec!["src/lib.rs".into()];
        s.apply_event(&a, T0).unwrap();
        let mut b = event(HookEvent::BeforeEdit, 2);
        b.agent = Word(Agent::Antigravity);
        b.external_id = "agy-1".into();
        b.paths = vec!["src/lib.rs".into()];
        b.carries_context = false;
        b.takes_waiting = false;
        let answer = s.apply_event(&b, T0).unwrap();
        assert_eq!(answer.verdict, Some(EditVerdict::Warn));
        assert_eq!(answer.context, None);
        let mut next = event(HookEvent::AfterTools, 3);
        next.agent = Word(Agent::Antigravity);
        next.external_id = "agy-1".into();
        let answer = s.apply_event(&next, T0).unwrap();
        assert!(answer.context.unwrap().contains("src/lib.rs"));
        // Said once.
        next.seq = 4;
        assert_eq!(s.apply_event(&next, T0).unwrap().context, None);
    }

    /// What waits already isn't lost to an edit's reason, and each reason is said once.
    #[test]
    fn a_warning_goes_after_what_waits_already() {
        let mut s = store();
        let mut other = event(HookEvent::AfterTools, 1);
        other.external_id = "other".into();
        other.paths = vec!["src/lib.rs".into(), "src/main.rs".into()];
        s.apply_event(&other, T0).unwrap();
        let me = session(s.apply_event(&event(HookEvent::Prompt, 2), T0).unwrap());
        s.settle_save_nudge(&me.id, None, Some("Save the plan."), T0)
            .unwrap();
        let mut edit = event(HookEvent::BeforeEdit, 2);
        edit.carries_context = false;
        edit.takes_waiting = false;
        for path in ["src/lib.rs", "src/main.rs", "src/lib.rs"] {
            edit.seq += 1;
            edit.paths = vec![path.into()];
            assert_eq!(s.apply_event(&edit, T0).unwrap().context, None);
        }
        let told = s.apply_event(&event(HookEvent::Prompt, 9), T0).unwrap();
        let told = told.context.unwrap();
        for once in ["Save the plan.", "src/lib.rs", "src/main.rs"] {
            assert_eq!(told.matches(once).count(), 1, "{once}: {told}");
        }
    }

    /// The conversation is closed before its agent hears what waits, and opened again.
    #[test]
    fn what_waits_goes_to_the_conversation_opened_again() {
        let mut s = store();
        let me = session(s.apply_event(&event(HookEvent::Prompt, 1), T0).unwrap());
        s.settle_save_nudge(&me.id, None, Some("Save the plan."), T0)
            .unwrap();
        let mut end = event(HookEvent::End, 2);
        end.carries_context = false;
        end.takes_waiting = false;
        s.apply_event(&end, T0).unwrap();
        let again = s.apply_event(&event(HookEvent::Start, 3), T0).unwrap();
        assert_ne!(again.session.unwrap().id, me.id);
        assert_eq!(again.context.as_deref(), Some("Save the plan."));
        let next = s.apply_event(&event(HookEvent::Prompt, 4), T0).unwrap();
        assert_eq!(next.context, None);
    }

    /// A subagent's own edit gets its reason, and takes nothing that waits for the session's agent.
    #[test]
    fn a_subagents_edit_leaves_what_waits() {
        let mut s = store();
        let mut other = event(HookEvent::AfterTools, 1);
        other.external_id = "other".into();
        other.paths = vec!["src/lib.rs".into()];
        s.apply_event(&other, T0).unwrap();
        let me = session(s.apply_event(&event(HookEvent::Prompt, 2), T0).unwrap());
        s.settle_save_nudge(&me.id, None, Some("Save the plan."), T0)
            .unwrap();
        let mut edit = event(HookEvent::BeforeEdit, 3);
        edit.takes_waiting = false;
        edit.paths = vec!["src/lib.rs".into()];
        let answer = s.apply_event(&edit, T0).unwrap();
        assert_eq!(answer.verdict, Some(EditVerdict::Warn));
        assert!(answer.context.unwrap().contains("src/lib.rs"));
        edit.seq = 4;
        edit.paths = vec!["src/main.rs".into()];
        assert_eq!(s.apply_event(&edit, T0).unwrap().context, None);
        edit.seq = 5;
        edit.takes_waiting = true;
        let own = s.apply_event(&edit, T0).unwrap().context;
        assert_eq!(own.as_deref(), Some("Save the plan."));
    }

    /// In a team repository, an edit is shared: the files it touched, and the work item it
    /// started, each before the claim that names it. Before, neither was sent, so teammates'
    /// edit checks never saw the files and the server refused the claim of an item it didn't
    /// know.
    #[test]
    fn a_team_edit_sends_what_it_touched_and_the_item_before_its_claim() {
        use rules::repository::HomeMove;
        let mut s = store();
        let r = repo(&mut s);
        s.move_home(&r.id, HomeMove::ConfirmJoin, Some(("t", "tr")), T0)
            .unwrap();
        s.move_home(
            &r.id,
            HomeMove::JoinAnswered {
                pending_from_join: 0,
            },
            None,
            T0,
        )
        .unwrap();
        let a = session(s.apply_event(&event(HookEvent::Start, 1), T0).unwrap());
        let mut edit = event(HookEvent::AfterTools, 2);
        edit.paths = vec!["src/login.rs".into()];
        let answer = s.apply_event(&edit, T0).unwrap();
        let item = answer.item.expect("work without a ticket");
        let rows = s.pending(&r.id, 10, T0).unwrap();
        let kinds: Vec<String> = rows
            .iter()
            .map(|row| match row.kind {
                crate::OutboxKind::Change => {
                    let c: api::requests::Change =
                        serde_json::from_value(row.body.clone()).unwrap();
                    match c.body {
                        api::requests::ChangeBody::SessionEvent { event, .. } => {
                            format!("event {}", event.0.as_str())
                        }
                        api::requests::ChangeBody::Touched { session, paths } => {
                            assert_eq!(session.as_str(), a.id);
                            format!("touched {}", paths.join(","))
                        }
                        api::requests::ChangeBody::ItemCreated { item: i, .. } => {
                            assert_eq!(i.as_str(), item);
                            "item".to_owned()
                        }
                        other => format!("{other:?}"),
                    }
                }
                _ => format!("request {}", row.body["route"].as_str().unwrap_or("?")),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                "event start",
                "event after_tools",
                "touched src/login.rs",
                "item",
                "request claim"
            ]
        );
    }

    /// A repository's checkout folders come from its hook events, the one seen last first, each
    /// once. Before, the store kept none, and the app's repository list had no folder.
    #[test]
    fn the_folders_a_repository_is_worked_in_are_kept() {
        let mut s = store();
        let mut first = event(HookEvent::Start, 1);
        first.folder = Some("/work/app".into());
        let r = s
            .apply_event(&first, T0)
            .unwrap()
            .session
            .unwrap()
            .repository_id;
        let mut other = event(HookEvent::Prompt, 2);
        other.external_id = "conv-2".into();
        other.folder = Some("/work/app-fix-login".into());
        s.apply_event(&other, T0).unwrap();
        let mut again = event(HookEvent::Prompt, 3);
        again.folder = Some("/work/app".into());
        s.apply_event(&again, T0).unwrap();
        assert_eq!(
            s.checkouts(&r, T0).unwrap(),
            vec!["/work/app".to_owned(), "/work/app-fix-login".to_owned()]
        );
        // A late event doesn't make its folder the latest.
        let mut late = event(HookEvent::Prompt, 4);
        late.external_id = "conv-2".into();
        late.at = T0.0 - 1000;
        late.folder = Some("/work/app-fix-login".into());
        s.apply_event(&late, T0).unwrap();
        assert_eq!(s.checkouts(&r, T0).unwrap()[0], "/work/app");
    }
}
