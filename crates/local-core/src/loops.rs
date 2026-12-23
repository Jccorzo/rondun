//! The loop watch pass, and "Pause and save".
//!
//! Every pass (with the tidy loop) reads the new part of each watched session's conversation:
//! only the file its hooks named (Claude Code, Codex, Grok Build's terminal), from the saved
//! offset. It keeps SHA-256 digests of commands and of failing test names, never their text.
//! Antigravity and Grok Build's app name no scanned file: their hooks supply SHA-256 digests of
//! repeated commands and tool calls. Whether a session loops is `rules::ledger::loop_signal`, on
//! read and only while working; the pass moves a `clear` watch to `warned` once
//! (`Store::warn_loop`).
//!
//! "Pause and save" takes a checkpoint first, then pauses the session and marks the watch
//! `pausing` in one write, then interrupts the tool. The pass finishes a pause the core did not
//! see through (a crash, a tool slow to exit).

use crate::stored::StoreLocal;
use checkpoint::tests_run::{Verdict, is_test_command, read_output};
use checkpoint::transcript::{self, Entry, Ran, Transcript};
use rules::ledger::LoopState;
use rules::session::Agent;
use rules::{Code, Millis, Refusal};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use store::loops::Watch;

/// At most this much of a conversation is read in one pass.
pub const READ_LIMIT: u64 = 1024 * 1024;

fn digest(kind: &str, text: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(kind.as_bytes());
    h.update([0]);
    h.update(text.as_bytes());
    h.finalize().into()
}

/// SHA-256 digest of a hook tool call's canonical key (normalized command for shell tools, or
/// canonical `tool\0<json>` for non-shell tools). Never stores text.
pub fn tool_digest(is_shell: bool, key: &str) -> [u8; 32] {
    digest(if is_shell { "command" } else { "tool" }, key)
}

/// File-editing tool names as they appear in conversation transcripts.
fn is_edit_tool(name: &str) -> bool {
    matches!(
        name,
        "Edit"
            | "Write"
            | "MultiEdit"
            | "NotebookEdit"
            | "StrReplace"
            | "EditNotebook"
            | "Delete"
            | "search_replace"
            | "hashline_edit"
            | "write"
            | "delete_file"
            | "apply_patch"
            | "write_file"
            | "edit_file"
            | "write_to_file"
            | "replace_file_content"
            | "multi_replace_file_content"
    )
}

/// A command with its spacing made plain, so `cargo  test` and `cargo test` are one.
fn normalized(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Adds one shell command, in order, to the watch's repeats.
pub fn fold(w: &mut Watch, ran: &Ran) {
    let command = normalized(&ran.command);
    let fp = digest("command", &command);
    if w.facts.command_fingerprint == Some(fp) {
        w.facts.same_command_repeats += 1;
    } else {
        w.facts.command_fingerprint = Some(fp);
        w.facts.same_command_repeats = 1;
    }
    if !is_test_command(&command) {
        return;
    }
    let (verdict, mut failing, _) = read_output(&ran.output);
    match verdict {
        Verdict::Failed => {
            failing.sort();
            failing.dedup();
            // A failure with no test names (a build error) is the command's own.
            let fp = if failing.is_empty() {
                digest("failing command", &command)
            } else {
                digest("failing tests", &failing.join("\n"))
            };
            if w.facts.failing_fingerprint == Some(fp) {
                w.facts.failing_repeats += 1;
            } else {
                w.facts.failing_fingerprint = Some(fp);
                w.facts.failing_repeats = 1;
            }
        }
        Verdict::Passed => {
            w.facts.failing_fingerprint = None;
            w.facts.failing_repeats = 0;
        }
        Verdict::Unknown => {}
    }
}

fn parse(agent: Agent, text: &str) -> Option<Transcript> {
    Some(match agent {
        Agent::ClaudeCode => transcript::claude_code(text),
        Agent::Codex => transcript::codex(text),
        Agent::Cursor => transcript::grok(text),
        Agent::Antigravity | Agent::OpenCode => return None,
    })
}

/// The first tool call whose result isn't written yet.
fn unanswered(t: &Transcript) -> Option<&str> {
    t.entries.iter().enumerate().find_map(|(i, e)| match e {
        Entry::Call { id, .. }
            if !t.entries[i + 1..]
                .iter()
                .any(|r| matches!(r, Entry::Result { id: rid, .. } if rid == id)) =>
        {
            Some(id.as_str())
        }
        _ => None,
    })
}

/// The watch after reading the conversation's new complete lines. `None`: nothing new, or
/// nothing this tool's file can tell.
pub fn scan(old: &Watch, path: &Path) -> Option<Watch> {
    if !path.is_absolute() {
        return None;
    }
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len == old.offset {
        return None;
    }
    // A file that got shorter was made again: read its end.
    let from = if len < old.offset { 0 } else { old.offset };
    let start = from.max(len.saturating_sub(READ_LIMIT));
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    f.take(READ_LIMIT).read_to_end(&mut bytes).ok()?;
    // Only whole lines: the tool may be writing the last one.
    let end = bytes.iter().rposition(|b| *b == b'\n')? + 1;
    // Reading started inside a line: skip to the next one.
    let begin = if start == 0 || start == old.offset {
        0
    } else {
        bytes[..end].iter().position(|b| *b == b'\n')? + 1
    };
    let chunk = &bytes[begin..end];
    let mut t = parse(old.agent, &String::from_utf8_lossy(chunk))?;
    let mut used = chunk.len();
    // A call whose result is still to come is read again next time, from its line.
    if let Some(id) = unanswered(&t).map(|id| format!("\"{id}\"")) {
        let mut at = 0;
        for line in chunk.split_inclusive(|b| *b == b'\n') {
            if line.windows(id.len()).any(|w| w == id.as_bytes()) {
                break;
            }
            at += line.len();
        }
        used = at;
        t = parse(old.agent, &String::from_utf8_lossy(&chunk[..used]))?;
    }
    let mut new = old.clone();
    if len < old.offset {
        new.facts.failing_fingerprint = None;
        new.facts.failing_repeats = 0;
        new.facts.command_fingerprint = None;
        new.facts.same_command_repeats = 0;
    }
    let mut commands = t.commands().into_iter();
    for entry in &t.entries {
        match entry {
            Entry::User { .. } => {
                new.facts.failing_fingerprint = None;
                new.facts.failing_repeats = 0;
                new.facts.command_fingerprint = None;
                new.facts.same_command_repeats = 0;
            }
            Entry::Call { name, input, .. } => {
                if transcript::shell_command(name, input).is_some() {
                    if let Some(ran) = commands.next() {
                        fold(&mut new, &ran);
                    }
                } else if is_edit_tool(name) {
                    // Edits between runs of the same command (e.g. `cargo check`) are progress,
                    // not a command loop; failing-test repeats stay so edit-and-fail loops still
                    // warn.
                    new.facts.command_fingerprint = None;
                    new.facts.same_command_repeats = 0;
                }
            }
            Entry::Agent { .. } | Entry::Result { .. } => {}
        }
    }
    new.offset = start + (begin + used) as u64;
    (new != *old).then_some(new)
}

/// What "Pause and save" saves before it stops anything.
pub trait SaveCheckpoint: Send + Sync {
    fn save(&self, w: &Watch) -> Result<(), String>;
}

/// `rondun checkpoint save` in the session's folder, as the hook runs it at a turn's end.
pub struct CommandSave {
    pub rondun: PathBuf,
}

impl SaveCheckpoint for CommandSave {
    fn save(&self, w: &Watch) -> Result<(), String> {
        let folder = w
            .folder
            .as_deref()
            .ok_or("The session's folder isn't known yet.")?;
        let mut cmd = std::process::Command::new(&self.rondun);
        cmd.args([
            "checkpoint",
            "save",
            "--session",
            &w.session,
            "--agent",
            rules::ClosedList::as_str(w.agent),
        ]);
        if let Some(t) = &w.transcript {
            cmd.args(["--transcript", t]);
        }
        let out = cmd
            .current_dir(folder)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("rondun checkpoint save: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }
}

fn refusal(e: store::StoreError) -> Refusal {
    match e {
        store::StoreError::Refused(r) => r,
        other => Refusal::with_message(Code::LocalStore, other.to_string()),
    }
}

/// Interrupts the paused tool and, once it is gone, finishes the pause. `true` when finished.
pub fn finish_pause(local: &StoreLocal, w: &Watch) -> bool {
    let gone = match w.paused_process {
        None => true,
        Some((pid, started)) => match (u32::try_from(pid), u64::try_from(started)) {
            (Ok(pid), Ok(started)) => {
                match platform::stop_process(pid, started, platform::ProcessSignal::Interrupt) {
                    Ok(platform::StopOutcome::Gone) => true,
                    Ok(platform::StopOutcome::Signalled) => {
                        platform::process_info(pid).is_none_or(|p| p.started != started)
                    }
                    // No signals here (Windows): the person stops the tool; don't wait forever.
                    Err(_) => true,
                }
            }
            _ => true,
        },
    };
    gone && local
        .with(|s, now| s.loop_stopped(&w.session, now))
        .unwrap_or(false)
}

/// "Pause and save": (1) a checkpoint now; (2) the session paused by the person and the watch
/// `pausing`, in one write; (3) the tool interrupted; (4) `paused` once it is gone, here or in a
/// later pass.
pub fn pause_and_save(
    local: &StoreLocal,
    saver: &dyn SaveCheckpoint,
    session: &str,
) -> Result<Watch, Refusal> {
    let w = local
        .with(|s, now| s.loop_watch(session, now))
        .map_err(refusal)?
        .ok_or_else(|| Refusal::new(Code::NotFound))?;
    // Checked before the checkpoint; the write checks again under its lock.
    rules::ledger::loop_step(w.state, rules::ledger::LoopMove::Pause)?;
    saver
        .save(&w)
        .map_err(|why| Refusal::with_message(Code::Unavailable, why))?;
    let w = local
        .with(|s, now| s.pause_loop(session, now))
        .map_err(refusal)?;
    // A tool that exits at once is finished now; one that takes longer, by the next pass.
    for _ in 0..20 {
        if finish_pause(local, &w) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    local
        .with(|s, now| s.loop_watch(session, now))
        .map_err(refusal)?
        .ok_or_else(|| Refusal::new(Code::NotFound))
}

/// One pass over this machine's watched sessions. `true` when a watch moved.
pub fn pass(local: &StoreLocal) -> bool {
    let watches = local
        .with(|s, now| s.watched_sessions(now))
        .unwrap_or_default();
    let mut moved = false;
    for w in watches {
        if w.state == LoopState::Pausing {
            moved |= finish_pause(local, &w);
            continue;
        }
        if let Some(path) = w.transcript.as_deref()
            && let Some(new) = scan(&w, Path::new(path))
        {
            // Refused when a hook moved the watch meanwhile: the next pass reads again.
            let _ = local.with(|s, now| s.save_scan(&w, &new, now));
        }
        if let Ok(Some(_)) = local.with(|s, now| s.warn_loop(&w.session, now)) {
            moved = true;
        }
    }
    moved
}

/// The view of a session's watch, with its signal now.
pub fn view(w: &Watch, now: Millis) -> api::views::LoopView {
    api::views::LoopView {
        session: api::SessionId::new(&w.session),
        state: w.state.into(),
        signal: w.signal(now).map(Into::into),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::ledger::LoopFacts;
    use rules::session::{HookEvent, PauseReason};
    use std::sync::{Arc, Mutex};
    use testkit::fake_agent::FakeAgent;

    const NOW: Millis = Millis(1_700_000_000_000);

    fn root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("rc-{name}-{}", &store::new_id()[..8]));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn event(root: &Path, kind: HookEvent, seq: i64, transcript: Option<&Path>) -> store::Event {
        store::Event {
            root_key: format!("path:{}", root.display()),
            repository_name: "demo".into(),
            agent: api::Word(Agent::ClaudeCode),
            external_id: "conv-1".into(),
            parent_id: None,
            event: api::Word(kind),
            reason: None,
            attended: Some(true),
            at: NOW.0 + seq,
            seq,
            paths: vec![],
            tool_digests: vec![],
            title: None,
            repeat_key: None,
            ran_shell: true,
            carries_context: true,
            takes_waiting: true,
            transcript_path: transcript.map(|t| t.to_string_lossy().into_owned()),
            prompt: None,
            folder: Some(root.to_string_lossy().into_owned()),
            limit_resets_at: None,
            tool: None,
        }
    }

    fn failing_run(agent: &mut FakeAgent) {
        agent.bash(
            "cargo test -p shop",
            "running 2 tests\ntest cart::adds ... ok\ntest cart::totals ... FAILED\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored",
            101,
        );
    }

    fn tally(local: &StoreLocal, kind: rules::ledger::TallyKind) -> u32 {
        local
            .with(|s, now| s.ledger_facts(Millis(0), "", None, now))
            .unwrap()
            .tallies
            .iter()
            .filter(|(_, k, _)| *k == kind)
            .map(|(_, _, n)| n)
            .sum()
    }

    /// A Claude Code session whose conversation ran the same failing test three times.
    fn looping_session(root: &Path) -> (StoreLocal, String) {
        let mut agent = FakeAgent::new(&root.join("conversations"), "conv-1");
        agent.user("Fix the cart totals");
        let mut db = store::Store::open_in_memory().unwrap();
        let start = event(root, HookEvent::Start, 1, Some(&agent.transcript));
        let id = db.apply_event(&start, NOW).unwrap().session.unwrap().id;
        for seq in 2..=4 {
            failing_run(&mut agent);
            db.apply_event(&event(root, HookEvent::AfterTools, seq, None), NOW)
                .unwrap();
        }
        // The core reads a minute after the last tool call.
        (StoreLocal::new(db, || Millis(1_700_000_060_000)), id)
    }

    #[test]
    fn three_identical_failing_test_runs_warn_once() {
        let root = root("loop3");
        let (local, id) = looping_session(&root);
        assert!(pass(&local));
        assert!(!pass(&local));
        let w = local.with(|s, t| s.loop_watch(&id, t)).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Warned);
        assert_eq!(w.facts.failing_repeats, 3);
        assert_eq!(
            local.try_with(|_, now| w.signal(now)).unwrap(),
            Some(rules::ledger::LoopSignal::SameTestFailing)
        );
        assert_eq!(tally(&local, rules::ledger::TallyKind::LoopWarning), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_failures_and_a_pass_do_not_warn() {
        let root = root("loop-pass");
        let mut agent = FakeAgent::new(&root.join("conversations"), "conv-1");
        let mut db = store::Store::open_in_memory().unwrap();
        let start = event(&root, HookEvent::Start, 1, Some(&agent.transcript));
        let id = db.apply_event(&start, NOW).unwrap().session.unwrap().id;
        failing_run(&mut agent);
        failing_run(&mut agent);
        agent.bash(
            "cargo test -p shop",
            "test result: ok. 2 passed; 0 failed",
            0,
        );
        failing_run(&mut agent);
        db.apply_event(&event(&root, HookEvent::AfterTools, 2, None), NOW)
            .unwrap();
        let local = StoreLocal::new(db, || NOW);
        assert!(!pass(&local));
        let w = local.with(|s, t| s.loop_watch(&id, t)).unwrap().unwrap();
        assert_eq!((w.state, w.facts.failing_repeats), (LoopState::Clear, 1));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn edits_between_command_runs_do_not_warn_as_same_command() {
        let root = root("loop-edit-cmd");
        let mut agent = FakeAgent::new(&root.join("conversations"), "conv-1");
        let mut db = store::Store::open_in_memory().unwrap();
        let start = event(&root, HookEvent::Start, 1, Some(&agent.transcript));
        let id = db.apply_event(&start, NOW).unwrap().session.unwrap().id;
        for i in 0..6 {
            agent.write(&root, "src/lib.rs", &format!("// step {i}\n"));
            agent.bash("cargo check", "Finished dev", 0);
        }
        db.apply_event(&event(&root, HookEvent::AfterTools, 2, None), NOW)
            .unwrap();
        let local = StoreLocal::new(db, || NOW);
        assert!(!pass(&local));
        let w = local.with(|s, t| s.loop_watch(&id, t)).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Clear);
        assert_eq!(w.facts.same_command_repeats, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn user_turn_in_transcript_resets_prior_failures() {
        let root = root("loop-turn-reset");
        let mut agent = FakeAgent::new(&root.join("conversations"), "conv-1");
        let mut db = store::Store::open_in_memory().unwrap();
        let start = event(&root, HookEvent::Start, 1, Some(&agent.transcript));
        let id = db.apply_event(&start, NOW).unwrap().session.unwrap().id;
        failing_run(&mut agent);
        failing_run(&mut agent);
        agent.user("Try a different approach");
        failing_run(&mut agent);
        db.apply_event(&event(&root, HookEvent::AfterTools, 2, None), NOW)
            .unwrap();
        let local = StoreLocal::new(db, || NOW);
        assert!(!pass(&local));
        let w = local.with(|s, t| s.loop_watch(&id, t)).unwrap().unwrap();
        assert_eq!((w.state, w.facts.failing_repeats), (LoopState::Clear, 1));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_call_without_its_result_is_read_again_next_time() {
        let dir = root("loop-cut");
        let mut agent = FakeAgent::new(&dir, "conv-1");
        failing_run(&mut agent);
        failing_run(&mut agent);
        let whole = std::fs::read_to_string(&agent.transcript).unwrap();
        let lines: Vec<&str> = whole.lines().collect();
        // The second call is written; its result isn't yet.
        let cut = format!("{}\n", lines[..lines.len() - 1].join("\n"));
        std::fs::write(&agent.transcript, &cut).unwrap();
        let old = Watch {
            session: "s".into(),
            repository: "r".into(),
            session_state: rules::session::SessionState::Working,
            offset: 0,
            hook_events: 0,
            facts: LoopFacts::default(),
            state: LoopState::Clear,
            warned_at: None,
            paused_process: None,
            folder: None,
            agent: Agent::ClaudeCode,
            transcript: None,
        };
        let first = scan(&old, &agent.transcript).unwrap();
        assert_eq!(first.facts.failing_repeats, 1);
        assert!(first.offset < cut.len() as u64);
        std::fs::write(&agent.transcript, &whole).unwrap();
        let second = scan(&first, &agent.transcript).unwrap();
        assert_eq!(second.facts.failing_repeats, 2);
        assert_eq!(second.offset, whole.len() as u64);
        assert_eq!(scan(&second, &agent.transcript), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Records whether the session was still open when the checkpoint was saved.
    struct Recorder {
        local: StoreLocal,
        seen: Mutex<Vec<String>>,
    }
    impl SaveCheckpoint for Recorder {
        fn save(&self, w: &Watch) -> Result<(), String> {
            let s = self
                .local
                .with(|s, t| s.session(&w.session, t))
                .map_err(|e| e.to_string())?;
            self.seen
                .lock()
                .unwrap()
                .push(rules::ClosedList::as_str(s.state).to_owned());
            Ok(())
        }
    }

    fn tool_process(local: &StoreLocal, id: &str) -> std::process::Child {
        let child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let info = platform::process_info(child.id()).expect("process info");
        local
            .with(|s, t| {
                s.note_tool_process(
                    id,
                    store::ToolProcess {
                        pid: info.pid,
                        started: info.started,
                    },
                    t,
                )
            })
            .unwrap();
        child
    }

    #[test]
    fn pause_and_save_checkpoints_before_it_stops_the_process() {
        if platform::Os::current() == platform::Os::Windows {
            return;
        }
        let root = root("loop-pause");
        let (local, id) = looping_session(&root);
        pass(&local);
        let mut child = tool_process(&local, &id);
        let saver = Recorder {
            local: local.clone(),
            seen: Mutex::new(Vec::new()),
        };
        let w = pause_and_save(&local, &saver, &id).unwrap();
        // The checkpoint was taken while the session still worked.
        assert_eq!(*saver.seen.lock().unwrap(), vec!["working".to_owned()]);
        let _ = child.wait();
        if w.state == LoopState::Pausing {
            assert!(pass(&local));
        }
        let w = local.with(|s, t| s.loop_watch(&id, t)).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Paused);
        let s = local.with(|s, t| s.session(&id, t)).unwrap();
        assert_eq!(s.pause_reason, Some(PauseReason::Person));
        assert!(platform::process_info(child.id()).is_none());
        assert_eq!(tally(&local, rules::ledger::TallyKind::LoopPaused), 1);
        // Again: refused, and no second checkpoint.
        assert!(pause_and_save(&local, &saver, &id).is_err());
        assert_eq!(saver.seen.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_checkpoint_pauses_nothing() {
        struct Fails;
        impl SaveCheckpoint for Fails {
            fn save(&self, _: &Watch) -> Result<(), String> {
                Err("disk full".into())
            }
        }
        let root = root("loop-nosave");
        let (local, id) = looping_session(&root);
        pass(&local);
        assert!(pause_and_save(&local, &Fails, &id).is_err());
        let w = local.with(|s, t| s.loop_watch(&id, t)).unwrap().unwrap();
        assert_eq!(w.state, LoopState::Warned);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_crash_while_pausing_is_finished_on_restart() {
        if platform::Os::current() == platform::Os::Windows {
            return;
        }
        let root = root("loop-crash");
        let (local, id) = looping_session(&root);
        pass(&local);
        let mut child = tool_process(&local, &id);
        // The core stopped right after the write, before it interrupted the tool.
        local.with(|s, t| s.pause_loop(&id, t)).unwrap();
        let restarted = Arc::new(local);
        // The restarted core's pass interrupts the tool, and finishes once it is gone.
        let first = pass(&restarted);
        let _ = child.wait();
        let finished = first || pass(&restarted);
        assert!(finished);
        let w = restarted
            .with(|s, t| s.loop_watch(&id, t))
            .unwrap()
            .unwrap();
        assert_eq!(w.state, LoopState::Paused);
        assert_eq!(tally(&restarted, rules::ledger::TallyKind::LoopPaused), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
