//! Recording an event in the local store, and what the store has to say back.
//!
//! One event is one short write in the store (`store::spool::record`). When the store's lock
//! isn't free in 500 ms, or the store can't be written, the event goes to `spool/` as a whole
//! file and the tool goes on; the next hook, or the core, reads it back.
//!
//! After the store's write, the hook also:
//!
//! - at a start with `RONDUN_TAKEOVER` set, accepts the takeover it names for the new
//!   session;
//! - refuses an edit while the session's accepted takeover isn't confirmed
//!   (`rules::takeover::edits_wait_for_confirm`), with `checkpoint::handover::confirm_hint()`,
//!   and checks the restatement against the tests run since acceptance;
//! - after answering, saves a checkpoint at a turn's end, and after tools when one is due
//!   (`checkpoint::due`), in a detached `rondun checkpoint save`, so a large repository never
//!   holds the tool up.
//!
//! A conversation that was taken over gets `Refused` from the store: its edits are refused with
//! the store's reason, like any refused edit.

use super::repo::Repo;
use adapters::{Event, Reply};
use api::Word;
use platform::Folders;
use rules::claim::EditVerdict;
use rules::session::{Agent, HookEvent};
use rules::{ClosedList, Millis};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// What the hook does with one event: the answer now, and a checkpoint to start after it.
#[derive(Debug, Default)]
pub struct Recorded {
    pub reply: Reply,
    pub then: Option<SaveCheckpoint>,
    /// The store's ids of the session and repository, for the project files' step.
    pub ids: super::files::Ids,
    /// The session as the store has it after the event, with the event's time and number: what
    /// a cloud session that pairs sends to the team server (`local_core::cloud_pair`).
    pub session: Option<store::SessionRow>,
    pub clock: Option<(Millis, i64)>,
}

/// Read only the tail of this conversation under the configured Claude projects folder.
fn missed_failure(ev: &Event) -> Option<(String, rules::session::PauseReason)> {
    use std::io::{Read, Seek, SeekFrom};
    if ev.agent != Agent::ClaudeCode || ev.event != HookEvent::End {
        return None;
    }
    let config = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(platform::Vars::from_process().ok()?.home?.join(".claude")))?;
    let projects = config.join("projects").canonicalize().ok()?;
    let root = adapters::ToolPath::new(&projects.to_string_lossy());
    let relative = ev.transcript.as_ref()?.in_repo(&root)?;
    let path = projects.join(relative).canonicalize().ok()?;
    if !path.starts_with(&projects)
        || path.file_name()?.to_str()? != format!("{}.jsonl", ev.session)
        || !path.is_file()
    {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    const MAX: u64 = 256 * 1024;
    let start = file.metadata().ok()?.len().saturating_sub(MAX);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    file.take(MAX).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    adapters::claude_shutdown(&ev.session, &text)
}

/// `ev` as it is kept until its repository is found. `None` for an event about files: without the
/// repository it says nothing.
pub fn unplaced(ev: &Event, clock: (Millis, i64)) -> Option<store::spool::Unplaced> {
    if matches!(ev.event, HookEvent::BeforeEdit | HookEvent::AfterTools) {
        return None;
    }
    let works_in = ev.cwd.as_ref().or(ev.workspace.as_ref());
    let nowhere = Repo {
        root: works_in.map(|p| PathBuf::from(&p.text)).unwrap_or_default(),
        root_key: String::new(),
        name: String::new(),
    };
    let event = store_event(ev, &nowhere, &[], clock);
    Some(store::spool::Unplaced::new(event))
}

/// Whose event `ev` is, for one that the store doesn't keep. Nothing to say.
pub fn known(ev: &Event, repo: &Repo) -> Option<Recorded> {
    let folders = Folders::from_env().ok()?;
    let now = local_core::daemon::system_now();
    let (session, item) = open(&folders)?
        .session_of_conversation(&repo.root_key, ev.agent, &ev.session, now)
        .ok()??;
    let ids = super::files::Ids {
        session: Some(session.id),
        repository: Some(session.repository_id),
        item,
    };
    Some(Recorded {
        ids,
        ..Recorded::default()
    })
}

/// Records `ev` for `repo`, with its files as repository paths. `clock`: the event's time and
/// number. Until the store or the spool has the event it is in `unsaved`. `None`: nothing to say,
/// nothing to do (no store folder, an event refused for good, or one that is still in `unsaved`).
pub fn record(
    ev: &Event,
    repo: &Repo,
    paths: &[String],
    clock: (Millis, i64),
    unsaved: &super::Unsaved,
) -> Option<Recorded> {
    let folders = Folders::from_env().ok()?;
    let (now, seq) = clock;
    if repo.root_key.starts_with("path:")
        && let Some(mut store) = open(&folders)
    {
        // The folder may hold another repository than the one that got an address there.
        let _ = local_core::files::before_an_event(&mut store, &repo.root_key);
    }
    let event = store_event(ev, repo, paths, clock);
    unsaved.keep(folders.spool(), vec![event.clone()]);
    let missed = missed_failure(ev);
    if let Some((uuid, reason)) = &missed {
        let mut failure = event.clone();
        failure.event = Word(HookEvent::TurnFailed);
        failure.reason = Some(Word(*reason));
        failure.seq = seq - 1;
        failure.repeat_key = Some(format!("claude-shutdown:{}:{uuid}", ev.session));
        unsaved.keep(folders.spool(), vec![failure.clone(), event.clone()]);
        match store::spool::record(folders.data(), &failure, now) {
            Ok(_) | Err(store::StoreError::Refused(_)) => {
                unsaved.keep(folders.spool(), vec![event.clone()]);
            }
            Err(_) => return None,
        }
    }
    let recorded = store::spool::record(folders.data(), &event, now);
    if let Ok(_) | Err(store::StoreError::Refused(_)) = &recorded {
        unsaved.done();
    }
    let answer = match recorded.ok()? {
        store::spool::Recorded::Applied(answer) => answer,
        // The event waits in the spool; nothing to say this time.
        store::spool::Recorded::Spooled(_) => return Some(Recorded::default()),
    };
    let mut reply = reply_of(ev.event, answer.verdict, answer.context.clone());
    let Some(session) = answer.session.as_ref() else {
        return Some(Recorded {
            reply,
            ..Recorded::default()
        });
    };
    let mut ids = super::files::Ids {
        session: Some(session.id.clone()),
        repository: Some(session.repository_id.clone()),
        item: answer.item.clone(),
    };
    if answer.outcome == store::EventOutcome::Refused {
        return Some(Recorded {
            reply,
            then: None,
            ids,
            ..Recorded::default()
        });
    }
    // The tool's process, so a commit made below it names this session (open question G1).
    if let Some(tool) = platform::tool_process()
        && let Some(mut store) = open(&folders)
    {
        let tool = store::ToolProcess {
            pid: tool.pid,
            started: tool.started,
        };
        let _ = store.note_tool_process(&session.id, tool, now);
    }
    match ev.event {
        HookEvent::Start => {
            if let Some(id) = std::env::var(checkpoint::handover::TAKEOVER_VAR)
                .ok()
                .filter(|v| !v.is_empty())
            {
                // The session holds the item it took over from now on: the line about the
                // project files names that item's plan.
                if let Some(item) = takeover::accept(
                    &folders,
                    &id,
                    &session.id,
                    ev.dialect == adapters::Dialect::Cursor,
                    now,
                ) {
                    ids.item = Some(item);
                }
            }
        }
        HookEvent::BeforeEdit if reply.verdict != EditVerdict::Refuse => {
            if std::env::var_os("RONDUN_REQUIRE_RESTATED").is_some_and(|v| !v.is_empty())
                && let Some(reason) = takeover::refuse_edit(&folders, &session.id, repo, paths, now)
            {
                reply = Reply {
                    verdict: EditVerdict::Refuse,
                    reason: Some(reason),
                    context: None,
                };
            }
        }
        HookEvent::TurnDone => {
            // The nudge to save plan-like Markdown as a project file, said at the next event
            // that carries text (`super::nudge`).
            let _ = std::panic::catch_unwind(|| {
                super::nudge::at_turn_end(&folders, &session.id, &repo.root, now)
            });
        }
        _ => {}
    }
    let then = (missed.is_some() || checkpoints::due_at(&folders, ev.event, &session.id, now))
        .then(|| SaveCheckpoint {
            session: session.id.clone(),
            agent: ev.agent,
            item: answer.item.clone(),
            transcript: ev.transcript.as_ref().map(|t| t.text.clone()),
            folder: repo.root.clone(),
        });
    Some(Recorded {
        reply,
        then,
        ids,
        session: Some(session.clone()),
        clock: Some((now, seq)),
    })
}

fn open(folders: &Folders) -> Option<store::Store> {
    store::Store::open(&folders.data().join(store::FILE_NAME)).ok()
}

/// The time by the machine's clock, and the event's number: nanoseconds, so it grows with time
/// and two events of one session never share one.
pub fn clock() -> (Millis, i64) {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let millis = i64::try_from(since.as_millis()).unwrap_or(i64::MAX);
    let nanos = i64::try_from(since.as_nanos()).unwrap_or(i64::MAX);
    (Millis(millis), nanos)
}

/// The store's event for a common event.
pub fn store_event(
    ev: &Event,
    repo: &Repo,
    paths: &[String],
    (now, seq): (Millis, i64),
) -> store::Event {
    store::Event {
        root_key: repo.root_key.clone(),
        repository_name: repo.name.clone(),
        agent: Word(ev.agent),
        external_id: ev.session.clone(),
        parent_id: ev.parent.clone(),
        event: Word(ev.event),
        reason: ev.pause.map(Word),
        attended: ev.attended,
        at: now.0,
        seq,
        paths: paths.to_vec(),
        tool_digests: ev
            .tool_actions
            .iter()
            .map(|a| store::ToolDigest {
                fingerprint: local_core::loops::tool_digest(a.is_shell, &a.key),
                is_shell: a.is_shell,
                is_edit: a.is_edit,
            })
            .collect(),
        title: ev.title.clone(),
        repeat_key: ev.repeat_key(),
        ran_shell: ev.ran_shell,
        carries_context: ev.is_heard(),
        takes_waiting: ev.gives_lines(),
        transcript_path: ev.transcript.as_ref().map(|t| t.text.clone()),
        prompt: ev.prompt.clone(),
        folder: Some(repo.root.to_string_lossy().into_owned()),
        limit_resets_at: limit_resets_at(ev, now, platform::utc_offset_minutes(now.0).ok()),
    }
}

/// When the usage limit of a failed turn resets: after the wait the tool said, or from the words
/// the adapter kept, read in this machine's time zone (`offset`: its offset from UTC now, `None`
/// when the system didn't say).
/// Only the time goes on; the words stop here.
fn limit_resets_at(ev: &Event, now: Millis, offset: Option<i32>) -> Option<i64> {
    if let Some(wait) = ev.limit_resets_in {
        return (wait <= rules::stop::RESET_MAX_AHEAD).then_some((now + wait).0);
    }
    let words = ev.limit_phrase.as_deref()?;
    rules::stop::reset_at(words, now, offset?).map(|at| at.0)
}

/// The tool's answer from the store's: before an edit, the verdict with its reason; at any other
/// event, the text that waited for one that carries it.
pub(super) fn reply_of(
    event: HookEvent,
    verdict: Option<EditVerdict>,
    context: Option<String>,
) -> Reply {
    match (event, verdict) {
        (HookEvent::BeforeEdit, Some(v @ (EditVerdict::Warn | EditVerdict::Refuse))) => Reply {
            verdict: v,
            reason: context,
            context: None,
        },
        _ => Reply {
            verdict: EditVerdict::Allow,
            reason: None,
            context,
        },
    }
}

/// A checkpoint to save once the tool has its answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveCheckpoint {
    /// The store's session id.
    pub session: String,
    pub agent: Agent,
    pub item: Option<String>,
    /// The tool's transcript, when this event names it.
    pub transcript: Option<String>,
    /// The repository's top folder.
    pub folder: PathBuf,
}

impl SaveCheckpoint {
    /// `rondun checkpoint save …`'s arguments. The command reads the session's prompts from
    /// the store, so no prompt goes on a command line other processes can see.
    pub fn args(&self) -> Vec<String> {
        let mut a = vec![
            "checkpoint".to_string(),
            "save".into(),
            "--session".into(),
            self.session.clone(),
            "--agent".into(),
            self.agent.as_str().to_string(),
        ];
        if let Some(item) = &self.item {
            a.extend(["--item".into(), item.clone()]);
        }
        if let Some(t) = &self.transcript {
            a.extend(["--transcript".into(), t.clone()]);
        }
        a
    }

    /// Starts the save in a process of its own, which outlives the hook. Errors are dropped: a
    /// missed checkpoint is taken at the next turn's end.
    pub fn start(&self) {
        let Ok(me) = std::env::current_exe() else {
            return;
        };
        let mut cmd = std::process::Command::new(me);
        cmd.args(self.args()).current_dir(&self.folder);
        let _ = platform::spawn_detached(&mut cmd);
    }
}

/// Checkpoints at the hook (plan 01, section 6).
mod checkpoints {
    use super::*;

    /// Whether `event` saves a checkpoint of `session`: always at a turn's end, and after tools
    /// when the newest one is older than `checkpoint::EVERY`.
    pub fn due_at(folders: &Folders, event: HookEvent, session: &str, now: Millis) -> bool {
        match event {
            HookEvent::TurnDone | HookEvent::TurnFailed => true,
            HookEvent::AfterTools => {
                let shelf = checkpoint::Shelf::new(folders.checkpoints());
                let last = shelf
                    .newest(session, now)
                    .map(|s| Millis::from(s.facts.saved_at));
                checkpoint::due(last, now)
            }
            _ => false,
        }
    }
}

/// Takeovers at the hook (plan 01, 3.7).
pub(crate) mod takeover {
    use super::*;

    /// At a start with `RONDUN_TAKEOVER=<id>`: `session` accepts that takeover, continuing
    /// from the old session's newest checkpoint. Accepting again is a no-op; an offer that is
    /// gone or another session's is left alone, and the session works as a new one. The item
    /// the session holds afterwards.
    pub fn accept(
        folders: &Folders,
        id: &str,
        session: &str,
        grok_desktop: bool,
        now: Millis,
    ) -> Option<String> {
        let mut store = open(folders)?;
        let from_seq = store.takeover(id, now).ok().and_then(|t| {
            checkpoint::Shelf::new(folders.checkpoints())
                .newest(&t.from_session, now)
                .map(|s| s.seq())
        });
        let offset = store
            .session_transcript(session, now)
            .ok()
            .flatten()
            .and_then(|p| std::fs::metadata(p).ok())
            .filter(|m| m.is_file())
            .map(|m| m.len());
        let _ = store.accept_at_offset(id, session, from_seq, offset, grok_desktop, now);
        store
            .held_claim(session, now)
            .ok()
            .flatten()
            .map(|c| c.item_id)
    }

    /// Before an edit, while the session's takeover waits for a confirm: the refusal's reason,
    /// or `None` to let the edit go on.
    pub fn refuse_edit(
        folders: &Folders,
        session: &str,
        repo: &Repo,
        paths: &[String],
        now: Millis,
    ) -> Option<String> {
        let mut db = open(folders)?;
        let mine = db.takeover_of_session(session, now).ok().flatten()?;
        let state = Some(mine.state);
        if !rules::takeover::edits_wait_for_confirm(state)
            && !rules::takeover::edits_wait_for_tests(state, mine.tests_seen_at.is_some())
        {
            return None;
        }
        gate(paths, &repo.root, |r| {
            confirm(&mut db, folders, &mine, &repo.root, r, now)
        })
    }

    /// How long the gate may take to print OpenCode's conversation: OpenCode's plugin stops a
    /// hook after 4.5 seconds and then lets the edit go on, so the print must end well before.
    const OPENCODE_PRINT: std::time::Duration = std::time::Duration::from_secs(3);

    /// Both the edit hook and an explicit confirm use the same evidence. `folder` is the
    /// checkout the session works in.
    pub(crate) fn confirm(
        db: &mut store::Store,
        folders: &Folders,
        mine: &store::TakeoverRow,
        folder: &Path,
        r: checkpoint::handover::Restated,
        now: Millis,
    ) -> Result<(), String> {
        let id = mine
            .to_session
            .as_deref()
            .ok_or("The next session has not started yet.")?;
        let session = db.session(id, now).map_err(|e| e.to_string())?;
        let path = match &mine.tests_path {
            Some(p) => Some(p.clone()),
            None => db.session_transcript(id, now).map_err(|e| e.to_string())?,
        };
        let restatement_only = session.agent == Agent::Antigravity
            || (session.agent == Agent::Cursor && mine.grok_desktop);
        let check =
            rules::takeover::edits_wait_for_tests(Some(mine.state), mine.tests_seen_at.is_some())
                && !restatement_only;
        if check {
            let read = |p: &Path| {
                checkpoint::tests_run::after_accept(
                    session.agent,
                    p,
                    mine.tests_offset,
                    mine.accepted_at.unwrap_or(session.started_at),
                    now,
                )
            };
            // OpenCode keeps its conversations in its database: printed now, read, removed.
            let run = if session.agent == Agent::OpenCode {
                crate::cmd::checkpoint::read_opencode(id, folder, OPENCODE_PRINT, now, read)
                    .map_err(|why| eprintln!("rondun: OpenCode's conversation wasn't read: {why}"))
                    .ok()
                    .flatten()
            } else {
                path.as_deref().and_then(|p| read(Path::new(p)))
            };
            let run = run.ok_or_else(|| {
                let command = mine
                    .from_seq
                    .and_then(|seq| {
                        checkpoint::Shelf::new(folders.checkpoints()).load(&mine.from_session, seq)
                    })
                    .and_then(|c| c.facts.last_test)
                    .map(|t| t.command)
                    .unwrap_or_else(|| "run this project's tests and show their output".into());
                rules::takeover::tests_required(&command).message
            })?;
            checkpoint::tests_run::check_restatement(&run, &r.test_result)?;
        }
        db.confirm_takeover(
            &mine.id,
            &store::Restated {
                goal: r.goal,
                done: r.done,
                failed: r.failed,
                next: r.next,
                test_result: r.test_result,
                plan: r.plan,
            },
            now,
        )
        .map_err(|e| e.to_string())?;
        if check {
            db.note_takeover_tests(&mine.id, id, now)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// The gate on its own. The agent may write its restatement; once the restatement reads and
    /// the takeover is confirmed, edits go on; else the hint says what to do.
    pub(super) fn gate(
        paths: &[String],
        top: &Path,
        confirm: impl FnOnce(checkpoint::handover::Restated) -> Result<(), String>,
    ) -> Option<String> {
        if !paths.is_empty()
            && paths
                .iter()
                .all(|p| checkpoint::handover::is_restatement(p))
        {
            return None;
        }
        let hint = checkpoint::handover::confirm_hint();
        let written = top
            .join(checkpoint::handover::DIR)
            .join(checkpoint::handover::RESTATED)
            .is_file();
        match checkpoint::handover::read_restated(top) {
            Ok(restated) => confirm(restated).err(),
            // Written but refused: the reason `checkpoint confirm` and `sync_confirm` give,
            // then what to do.
            Err(why) if written => Some(format!("{why} {hint}")),
            Err(_) => Some(hint),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recorded Grok Build limit ("Try again in 3 hours") and a clock time read in this
    /// machine's zone; only the time goes on to the store.
    #[test]
    fn a_limits_words_become_its_reset_time() {
        let now = Millis(1_797_440_400_000);
        let s = testkit::hooks::sample("grok/stop-failure");
        let flag = Agent::parse(&s.agent_flag).unwrap();
        let adapters::Parsed::Event(mut ev) =
            adapters::parse(flag, &s.event_arg, &s.input, adapters::Env(&s.env))
        else {
            panic!("an event")
        };
        assert_eq!(
            limit_resets_at(&ev, now, Some(60)),
            Some(now.0 + 3 * 3_600_000)
        );
        // A clock time needs the machine's offset: none without it.
        ev.limit_phrase = Some("resets 7pm".into());
        assert_eq!(limit_resets_at(&ev, now, None), None);
        assert_eq!(limit_resets_at(&ev, now, Some(60)), Some(now.0 + 3_600_000));
        ev.limit_phrase = None;
        assert_eq!(limit_resets_at(&ev, now, Some(60)), None);
    }

    #[test]
    fn warnings_and_refusals_answer_the_edit_and_other_text_goes_to_context() {
        let r = reply_of(
            HookEvent::BeforeEdit,
            Some(EditVerdict::Warn),
            Some("w".into()),
        );
        assert_eq!(
            (r.verdict, r.reason.as_deref(), r.context),
            (EditVerdict::Warn, Some("w"), None)
        );
        let r = reply_of(HookEvent::BeforeEdit, Some(EditVerdict::Allow), None);
        assert_eq!(r.verdict, EditVerdict::Allow);
        let r = reply_of(HookEvent::Prompt, None, Some("held".into()));
        assert_eq!(
            (r.verdict, r.context.as_deref()),
            (EditVerdict::Allow, Some("held"))
        );
    }

    #[test]
    fn the_takeover_gate_lets_the_restatement_through_and_refuses_the_rest() {
        let top = std::env::temp_dir().join(format!("as-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let restated = format!(
            "{}/{}",
            checkpoint::handover::DIR,
            checkpoint::handover::RESTATED
        );
        let mut confirmed = false;
        assert_eq!(gate_of(&[restated], &top, &mut confirmed), None);
        assert!(!confirmed);
        assert_eq!(
            gate_of(&["src/a.rs".into()], &top, &mut confirmed),
            Some(checkpoint::handover::confirm_hint())
        );
        assert!(!confirmed);
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn the_gate_says_why_a_restatement_was_refused() {
        use checkpoint::handover::{DIR, PLAN_FILE, PLAN_MISSING, RESTATED};
        let top = std::env::temp_dir().join(format!("as-gate-why-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let dir = top.join(DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(PLAN_FILE), "# Plan\n\n- [ ] Add tests\n").unwrap();
        std::fs::write(
            dir.join(RESTATED),
            "## Goal\nStats.\n## Done\nCounting.\n## Failed\nnothing\n## Next\nIndent.\n## Tests\n3 failed\n",
        )
        .unwrap();
        let mut confirmed = false;
        let why = gate_of(&["src/a.rs".into()], &top, &mut confirmed).expect("refused");
        assert!(!confirmed);
        // The words `checkpoint confirm` and `sync_confirm` give, from the same place.
        assert!(why.starts_with(PLAN_MISSING), "{why}");
        let _ = std::fs::remove_dir_all(&top);
    }

    fn gate_of(paths: &[String], top: &Path, confirmed: &mut bool) -> Option<String> {
        takeover::gate(paths, top, |_| {
            *confirmed = true;
            Ok(())
        })
    }

    #[test]
    fn a_checkpoint_save_names_the_session_and_never_a_prompt() {
        let s = SaveCheckpoint {
            session: "s1".into(),
            agent: Agent::ClaudeCode,
            item: Some("i1".into()),
            transcript: Some("/t.jsonl".into()),
            folder: PathBuf::from("/r"),
        };
        assert_eq!(
            s.args().join(" "),
            "checkpoint save --session s1 --agent claude-code --item i1 --transcript /t.jsonl"
        );
    }

    /// The samples' repository.
    fn shop() -> Repo {
        Repo {
            root: PathBuf::from("/Users/someone/work/shop"),
            root_key: "github.com/someone/shop".into(),
            name: "shop".into(),
        }
    }

    /// One saved sample, with its session renamed, through the adapter and into `store`.
    fn apply(
        store: &mut store::Store,
        name: &str,
        session: Option<&str>,
        seq: &mut i64,
    ) -> store::EventAnswer {
        let s = testkit::hooks::sample(name);
        let mut input = String::from_utf8(s.input.clone()).unwrap();
        let mut env = s.env.clone();
        if let (Some(new), Some(old)) = (session, s.expect["session"].as_str()) {
            input = input.replace(old, new);
            for (_, v) in env.iter_mut() {
                *v = v.replace(old, new);
            }
        }
        let flag = Agent::parse(&s.agent_flag).unwrap();
        let adapters::Parsed::Event(ev) =
            adapters::parse(flag, &s.event_arg, input.as_bytes(), adapters::Env(&env))
        else {
            panic!("{name} is ignored");
        };
        let repo = shop();
        let paths = ev.repo_paths(&adapters::ToolPath::new(&repo.root.to_string_lossy()));
        *seq += 1_000_000;
        let now = Millis(*seq / 1_000_000);
        store
            .apply_event(&store_event(&ev, &repo, &paths, (now, *seq)), now)
            .unwrap()
    }

    const T0: i64 = 1_800_000_000_000 * 1_000_000;

    #[test]
    fn the_second_session_hears_about_the_first_before_it_edits_the_same_file() {
        let mut store = store::Store::open_in_memory().unwrap();
        let mut seq = T0;
        for (name, session) in [
            ("claude-code/session-start", "one"),
            ("claude-code/user-prompt-submit", "one"),
            ("claude-code/pre-tool-use-edit", "one"),
            ("claude-code/post-tool-use-edit", "one"),
            ("claude-code/session-start", "two"),
        ] {
            let a = apply(&mut store, name, Some(session), &mut seq);
            assert_eq!(a.outcome, store::EventOutcome::Applied, "{name} {session}");
            assert_ne!(a.verdict, Some(EditVerdict::Warn), "{name} {session}");
        }
        let a = apply(
            &mut store,
            "claude-code/pre-tool-use-edit",
            Some("two"),
            &mut seq,
        );
        assert_eq!(a.verdict, Some(EditVerdict::Warn));
        let reply = reply_of(HookEvent::BeforeEdit, a.verdict, a.context);
        assert!(reply.reason.is_some_and(|r| !r.is_empty()));
    }

    /// Grok's terminal runs one edit's hook from its own file, `.claude/settings.json` and
    /// `.cursor/hooks.json`: the store counts it once.
    #[test]
    fn an_event_delivered_three_times_counts_once() {
        let mut store = store::Store::open_in_memory().unwrap();
        let mut seq = T0;
        apply(&mut store, "grok/session-start", None, &mut seq);
        let outcomes: Vec<_> = [
            "grok/pre-tool-use-search-replace",
            "grok/pre-tool-use-via-claude-settings",
            "grok/pre-tool-use-via-cursor-hooks",
        ]
        .iter()
        .map(|n| apply(&mut store, n, None, &mut seq).outcome)
        .collect();
        assert_eq!(
            outcomes,
            [
                store::EventOutcome::Applied,
                store::EventOutcome::Repeated,
                store::EventOutcome::Repeated
            ]
        );
    }

    /// A stop hook can send the agent back to work, so one turn stops twice: the second stop
    /// counts too, and the session doesn't stay "working".
    #[test]
    fn the_second_stop_of_one_turn_counts() {
        let mut store = store::Store::open_in_memory().unwrap();
        let mut seq = T0;
        let mut last = None;
        for n in [
            "claude-code/session-start",
            "claude-code/user-prompt-submit",
            "claude-code/stop",
            "claude-code/pre-tool-use-edit",
            "claude-code/stop",
        ] {
            let a = apply(&mut store, n, Some("one"), &mut seq);
            assert_eq!(a.outcome, store::EventOutcome::Applied, "{n}");
            last = a.session;
        }
        assert_eq!(last.unwrap().state, rules::session::SessionState::Idle);
    }

    /// Every tool's saved events, in the order a session sends them, make one session each.
    #[test]
    fn each_tool_makes_one_session_from_its_events() {
        for (tool, names) in [
            (
                "claude-code",
                &[
                    "session-start",
                    "user-prompt-submit",
                    "pre-tool-use-edit",
                    "post-tool-batch-write",
                    "stop",
                    "session-end",
                ][..],
            ),
            (
                "antigravity",
                &[
                    "session-start",
                    "pre-invocation-first",
                    "pre-tool-use-write-file",
                    "post-tool-use-write-file",
                    "stop",
                ][..],
            ),
            (
                "codex",
                &[
                    "session-start",
                    "user-prompt-submit",
                    "pre-tool-use-apply-patch",
                    "post-tool-use-apply-patch",
                    "stop",
                    "session-end",
                ][..],
            ),
            (
                "cursor",
                &[
                    "session-start",
                    "before-submit-prompt",
                    "pre-tool-use-write",
                    "post-tool-use-write",
                    "stop-completed",
                    "session-end",
                ][..],
            ),
        ] {
            let mut store = store::Store::open_in_memory().unwrap();
            let mut seq = T0;
            let mut sessions = std::collections::BTreeSet::new();
            for n in names {
                // The saved events come from more than one run: give them one session.
                let a = apply(&mut store, &format!("{tool}/{n}"), Some("one"), &mut seq);
                assert_eq!(a.outcome, store::EventOutcome::Applied, "{tool}/{n}");
                sessions.extend(a.session.map(|s| s.id));
            }
            assert_eq!(sessions.len(), 1, "{tool}: {sessions:?}");
        }
    }
}
