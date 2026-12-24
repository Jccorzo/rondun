//! Shared continue engine used by `local_continue_start` (desktop app) and
//! `rondun continue` (CLI).
//!
//! One path prepares a takeover from a stop or session (creating a local work item if the session
//! never triggered an edit-path hook), restores the checkpoint into a fresh git worktree, writes
//! `.rondun/handoff/` (including any linked project plan), and writes `.rondun/handoff/start.sh`
//! using each tool's own sandbox and isolation flags so existing logins stay intact.

use crate::config::SignIn;
use crate::stored::StoreLocal;
use api::error::Current;
use api::local::{ContinueStart, ContinueStarted};
use api::views::FenceView;
use api::{LaunchId, Time};
use checkpoint::facts::ItemRef;
use checkpoint::git::Repo;
use checkpoint::handover;
use checkpoint::launch;
use checkpoint::redact::Redactor;
use checkpoint::{CheckpointMode, Saved, Shelf, Take, restore, transcript};
use platform::fence::{FenceSpec, wrap};
use platform::socket::CoreListener;
use platform::{CoreAddress, Folders, Os};
use rules::fence::{self, FenceRefusal, FenceSupport};
use rules::launch::LaunchMove;
#[cfg(test)]
use rules::session::PauseReason;
use rules::session::{Agent, SessionWord};
use rules::stop::StopKind;
use rules::takeover::TakeoverReason;
use rules::{ClosedList, Code, Millis, Refusal};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use store::Store;
use store::probes::Probe;

/// Standard extra directories where user-installed provider binaries live on macOS/Linux
/// when `rondun core` is launched from a GUI app with a minimal `PATH`.
fn search_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path).filter(|p| p.is_absolute()));
    }
    if let Some(home) = home {
        for rel in [
            ".local/bin",
            ".grok/bin",
            ".rondun/bin",
            ".cargo/bin",
            ".npm-global/bin",
        ] {
            let p = home.join(rel);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    if std::env::var_os(platform::HOME_VARIABLE).is_none() {
        for sys in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let p = PathBuf::from(sys);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs
}

/// Finds `agent`'s CLI binary on `PATH` or in standard user install directories. On Windows
/// each folder is tried for `<tool>.exe` first, then `<tool>.cmd` and `<tool>.bat` in
/// `PATHEXT`'s order ([`platform::program_file_names`]): npm installs tools as `.cmd` files.
pub fn find_executable(agent: Agent) -> Option<PathBuf> {
    let home = platform::Vars::from_process().ok().and_then(|v| v.home);
    let names = platform::program_file_names(launch::program(agent));
    search_dirs(home.as_deref()).into_iter().find_map(|d| {
        names.iter().map(|n| d.join(n)).find(|p| {
            // Windows has no run bit (`None`): any file with one of the names counts.
            p.metadata()
                .is_ok_and(|m| m.is_file() && platform::is_executable(&m) != Some(false))
        })
    })
}

/// Finds the `rondun` CLI binary for running the `fence try-read` probe.
pub(crate) fn rondun_executable(folders: &Folders) -> Option<PathBuf> {
    let installed = folders.command();
    if installed.is_file() {
        return Some(installed);
    }
    std::env::current_exe().ok().filter(|p| p.is_file())
}

fn completed(mut command: Process) -> Result<String, FenceRefusal> {
    use std::io::Read;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| FenceRefusal::ProbeFailed)?;
    let start = Instant::now();
    loop {
        match child.try_wait().map_err(|_| FenceRefusal::ProbeFailed)? {
            Some(status) if status.success() => break,
            Some(_) => return Err(FenceRefusal::ProbeFailed),
            None if start.elapsed() < Duration::from_secs(6) => {
                std::thread::sleep(Duration::from_millis(15))
            }
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(FenceRefusal::ProbeFailed);
            }
        }
    }
    let mut out = String::new();
    child
        .stdout
        .take()
        .ok_or(FenceRefusal::ProbeFailed)?
        .take(1024)
        .read_to_string(&mut out)
        .map_err(|_| FenceRefusal::ProbeFailed)?;
    Ok(out)
}

/// A verified launch context: unique launch id, kernel fence spec, and bound private socket.
/// The scratch `tmpdir` stays on disk until the launch ends (because `fence.sb` lives inside it).
pub struct VerifiedFence {
    pub id: String,
    pub spec: FenceSpec,
    pub listener: CoreListener,
    pub checked_at: Millis,
}

/// Verifies `agent` can run inside a fence for `repo`, reusing a recent cached probe or running
/// a live `rondun fence try-read` probe and persisting the verdict in `fence_probes`.
///
/// Must be called inside a Tokio runtime (for `CoreListener::bind_new`).
pub fn verify_fence_for_launch(
    store: &mut Store,
    folders: &Folders,
    agent: Agent,
    repo: &Repo,
    now: Millis,
) -> Result<VerifiedFence, (FenceRefusal, FenceView)> {
    let mut probe = Probe {
        agent,
        version: String::new(),
        system: platform::fence::system_build(),
        checked_at: now,
        result: Ok(()),
    };
    let prev = store.probe(agent, now).ok().flatten();
    let res = prepare_fence(folders, repo, &mut probe, prev.as_ref());
    if let Err(reason) = &res {
        probe.result = Err(*reason);
    }
    if res.is_err() || res.as_ref().is_ok_and(|c| c.checked_at == probe.checked_at) {
        let _ = store.record_probe(&probe);
    }
    res.map_err(|reason| {
        let view = FenceView {
            support: FenceSupport::Refused.into(),
            refusal: Some(reason.into()),
            checked_at: Some(Time(probe.checked_at.0)),
        };
        (reason, view)
    })
}

fn prepare_fence(
    folders: &Folders,
    repo: &Repo,
    p: &mut Probe,
    prev: Option<&Probe>,
) -> Result<VerifiedFence, FenceRefusal> {
    use FenceRefusal::{ProbeFailed, ToolMissing};
    if folders.os() == Os::Windows {
        return Err(FenceRefusal::Windows);
    }
    let agent = p.agent;
    let binary = find_executable(agent).ok_or(ToolMissing)?;
    let me = rondun_executable(folders).ok_or(ProbeFailed)?;
    let home = platform::Vars::from_process()
        .map_err(|_| ProbeFailed)?
        .home
        .ok_or(ProbeFailed)?;
    let id = store::new_id();
    let dir = std::env::temp_dir().join(format!("rondun-{id}"));
    fs::create_dir(&dir).map_err(|_| ProbeFailed)?;
    if platform::make_private_dir(&dir).is_err() {
        let _ = fs::remove_dir_all(&dir);
        return Err(ProbeFailed);
    }
    let socket = crate::fence::address(folders, &id);
    let listener = match CoreListener::bind_new(&socket) {
        Ok(l) => l,
        Err(_) => {
            let _ = fs::remove_dir_all(&dir);
            return Err(ProbeFailed);
        }
    };
    let cleanup = |dir: &Path, socket: &Path| {
        let _ = fs::remove_file(socket);
        let _ = fs::remove_dir_all(dir);
    };

    let mut spec = FenceSpec {
        home,
        worktree: repo.top.clone(),
        git_common_dir: repo.common_dir.clone(),
        tmpdir: dir.clone(),
        allow_rw: vec![],
        allow_ro: vec![],
        deny: vec![],
        socket: socket.clone(),
    };
    spec.protect(agent, folders);
    for &(owner, rel) in fence::PRIVATE_FOLDERS {
        if owner == Some(agent) && rel != ".cursor" {
            let path = spec.home.join(rel);
            if path.exists() {
                spec.allow_rw.push(path);
            }
        }
    }
    for file in [
        binary.clone(),
        me.clone(),
        spec.home.join(".gitconfig"),
        spec.home.join(".config/git"),
    ] {
        if file.exists()
            && !spec
                .allow_rw
                .iter()
                .chain([&spec.worktree, &spec.tmpdir])
                .any(|existing| file.starts_with(existing))
        {
            spec.allow_ro.push(file);
        }
    }

    let mut version = Process::new(&binary);
    version.arg("--version");
    let wrapped_ver = match wrap(&spec, version) {
        Ok(c) => c,
        Err(r) => {
            cleanup(&dir, &socket);
            return Err(r);
        }
    };
    let ver_out = match completed(wrapped_ver) {
        Ok(o) => o,
        Err(r) => {
            cleanup(&dir, &socket);
            return Err(r);
        }
    };
    p.version = ver_out.lines().next().unwrap_or_default().trim().to_owned();
    if p.version.is_empty() || p.version.len() > 256 || p.version.chars().any(char::is_control) {
        p.version.clear();
        cleanup(&dir, &socket);
        return Err(ProbeFailed);
    }

    let os = p.as_result().os;
    let cached = fence::support(
        agent,
        os,
        Some(&p.version),
        true,
        prev.map(Probe::as_result),
        p.checked_at,
    );
    let checked_at = if cached.is_ok()
        && let Some(old) = prev
        && old.system == p.system
    {
        old.checked_at
    } else {
        let CoreAddress::Socket(core) = folders.core_address() else {
            cleanup(&dir, &socket);
            return Err(FenceRefusal::Windows);
        };
        let mut command = Process::new(&me);
        command
            .args(["fence", "try-read"])
            .arg(&spec.socket)
            .arg(core)
            .arg(&spec.worktree)
            .args(&spec.deny);
        let wrapped_probe = match wrap(&spec, command) {
            Ok(c) => c,
            Err(r) => {
                cleanup(&dir, &socket);
                return Err(r);
            }
        };
        if let Err(r) = completed(wrapped_probe) {
            cleanup(&dir, &socket);
            return Err(r);
        }
        if let Err(r) = fence::support(
            agent,
            os,
            Some(&p.version),
            true,
            Some(p.as_result()),
            p.checked_at,
        ) {
            cleanup(&dir, &socket);
            return Err(r);
        }
        p.checked_at
    };

    Ok(VerifiedFence {
        id,
        spec,
        listener,
        checked_at,
    })
}

fn unique_worktree(repo: &Repo, session: &str, seq: i64) -> (PathBuf, String) {
    let name = repo
        .top
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "work".into());
    let short: String = session.chars().take(8).collect();
    let base_branch = format!("rondun/continue-{short}-{seq}");
    let base_dir = repo
        .top
        .with_file_name(format!("{name}.continue-{short}-{seq}"));
    if !base_dir.exists() && !branch_exists(&repo.top, &base_branch) {
        return (base_dir, base_branch);
    }
    for n in 2..1000u32 {
        let branch = format!("{base_branch}-{n}");
        let dir = repo
            .top
            .with_file_name(format!("{name}.continue-{short}-{seq}-{n}"));
        if !dir.exists() && !branch_exists(&repo.top, &branch) {
            return (dir, branch);
        }
    }
    let suffix = &store::new_id()[..6];
    (
        repo.top
            .with_file_name(format!("{name}.continue-{short}-{seq}-{suffix}")),
        format!("{base_branch}-{suffix}"),
    )
}

fn branch_exists(repo_dir: &Path, branch: &str) -> bool {
    Process::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(repo_dir)
        .status()
        .is_ok_and(|s| s.success())
}

fn fallback_checkpoint(
    local: &StoreLocal,
    shelf: &Shelf,
    session: &store::SessionRow,
    now: Millis,
) -> Result<Saved, Refusal> {
    let checkouts = local
        .with(|store, t| store.checkouts(&session.repository_id, t))
        .unwrap_or_default();
    let folder = checkouts
        .iter()
        .map(PathBuf::from)
        .find(|p| p.join(".git").exists())
        .or_else(|| {
            checkouts
                .into_iter()
                .map(PathBuf::from)
                .find(|p| p.is_dir())
        })
        .ok_or_else(|| {
            Refusal::with_message(
                Code::NotFound,
                "No saved checkpoint or local folder was found for this session.",
            )
        })?;
    let repo = Repo::discover(&folder).map_err(|_| {
        Refusal::with_message(
            Code::NotFound,
            "No saved checkpoint for this session, and its folder is not a git repository.",
        )
    })?;
    let (prompts, item) = local
        .try_with(|s, t| {
            (
                s.prompts(&session.id, t).unwrap_or_default(),
                held_item(s, &session.id, t),
            )
        })
        .map_err(store_refusal)?;
    let redactor = Redactor::for_checkout(&repo.top);
    let attempt = shelf.take(Take {
        session: &session.id,
        agent: session.agent,
        item,
        mode: CheckpointMode::Code,
        now,
        folder: &repo.top,
        transcript_path: None,
        hook_prompts: prompts,
        redactor: &redactor,
        plan: None,
    });
    // The stop hook saves in another process. Wait for its atomic rename without
    // holding the store lock, so normal hook traffic can keep going.
    if matches!(attempt, Err(checkpoint::TakeError::Busy)) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if let Some(saved) = shelf.newest(&session.id, now) {
                return Ok(saved);
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    attempt.map_err(|e| {
        Refusal::with_message(
            Code::Unavailable,
            format!("Could not snapshot this session before continuing: {e}."),
        )
    })
}

mod prepare;
mod review;
pub use prepare::{Prepared, Request, Source, held_item, of_this_repository, prepare};
pub(crate) use review::start_review;

pub fn start_local(
    local: Arc<StoreLocal>,
    folders: &Folders,
    req: &ContinueStart,
    now: Millis,
) -> Result<ContinueStarted, (Refusal, Option<Box<Current>>)> {
    start_with_server(&local, folders, &SignIn::Out, req, now).map_err(|e| (e, None))
}

/// A native resume keeps the same session, claim and transcript. The next prompt
/// hook closes the stop. A takeover would instead close the original session.
fn resume_limit(
    local: &StoreLocal,
    folders: &Folders,
    row: &store::SessionRow,
    chosen: &[String],
    now: Millis,
    find: impl Fn(Agent) -> Option<PathBuf>,
) -> Result<ContinueStarted, Refusal> {
    if !row.state.is_open()
        || rules::stop::stop_of(row.word, row.pause_reason) != Some(StopKind::Limit)
        || row.machine_id != local.with(|s, t| s.machine_id(t)).map_err(store_refusal)?
    {
        return Err(Refusal::with_message(
            Code::WrongState,
            "Only a usage-limit stop on this computer can reopen its conversation.",
        ));
    }
    if row.limit_resets_at.is_some_and(|at| at.is_after(now)) {
        return Err(Refusal::with_message(
            Code::WrongState,
            "The usage limit has not reset yet.",
        ));
    }
    let exe = find(row.agent).ok_or_else(|| {
        Refusal::with_message(
            Code::NotAllowed,
            format!("{} was not found on this computer.", row.agent.label()),
        )
    })?;
    let folder = local
        .with(|s, t| s.loop_watch(&row.id, t))
        .map_err(store_refusal)?
        .and_then(|w| w.folder)
        .or_else(|| {
            Shelf::new(folders.checkpoints())
                .newest(&row.id, now)
                .map(|s| s.facts.folder)
        })
        .or_else(|| {
            // A limit before the first tool call may leave only a checkout.
            // Never guess between worktrees.
            let paths = local.with(|s, t| s.checkouts(&row.repository_id, t)).ok()?;
            (paths.len() == 1).then(|| paths[0].clone())
        })
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .ok_or_else(|| {
            Refusal::with_message(
                Code::NotFound,
                "The original conversation folder could not be found.",
            )
        })?;
    let id = store::new_id();
    let script = folders.run().join(format!("resume-{id}.sh"));
    launch::resume(
        row.agent,
        &folder,
        &row.external_id,
        chosen,
        script.clone(),
        exe.parent(),
    )
    .map_err(|e| Refusal::with_message(Code::Unavailable, e.to_string()))?;
    Ok(ContinueStarted {
        launch: LaunchId::new(id),
        script: script.to_string_lossy().into_owned(),
        folder: folder.to_string_lossy().into_owned(),
    })
}

pub(crate) fn start_with_server(
    local: &StoreLocal,
    folders: &Folders,
    sign_in: &SignIn,
    req: &ContinueStart,
    now: Millis,
) -> Result<ContinueStarted, Refusal> {
    let (session_id, agent) = match req {
        ContinueStart::Stop { stop, with, .. } => {
            let stop = local
                .with(|s, t| s.stop(stop.as_str(), t))
                .map_err(store_refusal)?;
            (stop.session.0, with.0)
        }
        ContinueStart::Session { session, with, .. } => (session.0.clone(), with.0),
    };
    // Refused before anything is saved, offered or written.
    let chosen = rules::launch::choice_args(agent, &req.choice())?;
    let row = local
        .with(|s, t| s.session(&session_id, t))
        .map_err(store_refusal)?;
    if row.agent == agent {
        return resume_limit(local, folders, &row, &chosen, now, find_executable);
    }
    if let Some(existing) = local
        .with(|s, t| s.active_launch_for_session(&session_id, t))
        .map_err(store_refusal)?
    {
        let folder = PathBuf::from(&existing.folder);
        let script = folder.join(handover::DIR).join("start.sh");
        let recent = now.0.saturating_sub(existing.started_at.0) <= 30_000;
        let is_clean_direct = !existing.fenced
            && existing.agent == agent
            && existing.session.is_none()
            && recent
            && script.is_file()
            && fs::read_to_string(&script).is_ok_and(|text| {
                // A second click with another model or effort gets a new script.
                !text.contains("sandbox-exec") && launch::written_for(&text, &chosen)
            });
        if is_clean_direct {
            return Ok(ContinueStarted {
                launch: LaunchId::new(existing.id),
                folder: existing.folder,
                script: script.to_string_lossy().into_owned(),
            });
        }
        if existing.session.is_none() || existing.fenced {
            local
                .with(|s, t| s.move_launch(&existing.id, LaunchMove::End, t))
                .map_err(store_refusal)?;
        }
    }
    let work = prepare(
        local,
        folders,
        sign_in,
        Request {
            source: Source::Click(&session_id),
            here: false,
            worktree: None,
            start: Some(agent),
            chosen,
        },
        now,
    )?;
    Ok(ContinueStarted {
        launch: work.launch.ok_or_else(|| Refusal::new(Code::WrongState))?,
        script: work
            .folder
            .join(handover::DIR)
            .join("start.sh")
            .to_string_lossy()
            .into_owned(),
        folder: work.folder.to_string_lossy().into_owned(),
    })
}

fn store_refusal(e: store::StoreError) -> Refusal {
    match e {
        store::StoreError::Refused(r) => r,
        other => Refusal::with_message(Code::LocalStore, other.to_string()),
    }
}

/// Processes takeovers whose `stop_old` is `pending`: sends SIGINT to the old agent's verified
/// `(pid, started)`, escalates to SIGTERM after 10 seconds, and marks `done` or `gone`.
pub fn sweep_old_processes(local: &StoreLocal) -> bool {
    let pending = local
        .with(|s, t| s.pending_old_stops(t))
        .unwrap_or_default();
    let mut changed = false;
    for p in pending {
        let outcome = platform::stop_process(p.pid, p.started, platform::ProcessSignal::Interrupt);
        match outcome {
            Ok(platform::StopOutcome::Gone) => {
                if local
                    .with(|s, t| {
                        s.finish_stop_old(&p.takeover_id, rules::launch::StopOldMove::Gone, t)
                    })
                    .unwrap_or(false)
                {
                    changed = true;
                }
            }
            Ok(platform::StopOutcome::Signalled) => {
                // Give the old process a brief moment; if it exits quickly, mark done right away,
                // otherwise escalate to SIGTERM on a subsequent sweep (> 10 s after offer).
                let elapsed = local.clock() - p.offered_at;
                if elapsed >= Millis(10_000) {
                    let _ = platform::stop_process(
                        p.pid,
                        p.started,
                        platform::ProcessSignal::Terminate,
                    );
                }
                if platform::process_info(p.pid).is_none_or(|info| info.started != p.started)
                    && local
                        .with(|s, t| {
                            s.finish_stop_old(
                                &p.takeover_id,
                                rules::launch::StopOldMove::Stopped,
                                t,
                            )
                        })
                        .unwrap_or(false)
                {
                    changed = true;
                }
            }
            Err(_) => {
                // On platforms without process signalling (e.g. Windows), mark gone rather than
                // looping forever.
                if local
                    .with(|s, t| {
                        s.finish_stop_old(&p.takeover_id, rules::launch::StopOldMove::Gone, t)
                    })
                    .unwrap_or(false)
                {
                    changed = true;
                }
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{ApiCall, Surface};
    use crate::local_routes::{LocalRoutes, MachineFacts};
    use api::Method;
    use rules::session::HookEvent;
    use rules::settings::{ContinueWith, PilotPhase, ShareCounts, TeamFeatures};

    fn test_folders(root: &Path) -> Folders {
        Folders::resolve(
            Os::current(),
            &platform::Vars {
                home: Some(root.join("home")),
                rondun_home: Some(root.join("rn")),
                user_id: Some("test".into()),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn paused_event(root: &Path, now: Millis) -> store::Event {
        store::Event {
            root_key: format!("path:{}", root.display()),
            repository_name: "demo".into(),
            agent: api::Word(Agent::Codex),
            external_id: "codex-1".into(),
            parent_id: None,
            event: api::Word(HookEvent::TurnFailed),
            reason: Some(api::Word(PauseReason::RateLimit)),
            attended: Some(true),
            at: now.0,
            seq: 1,
            paths: vec![],
            tool_digests: vec![],
            title: Some("Implement C3 continue".into()),
            repeat_key: None,
            ran_shell: true,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: Some(root.to_string_lossy().into_owned()),
            limit_resets_at: None,
            tool: None,
        }
    }

    #[test]
    fn resume_after_reset_preserves_the_original_session_and_claim() {
        let root = std::env::temp_dir().join(format!("rc-resume-{}", store::new_id()));
        fs::create_dir_all(&root).unwrap();
        let folders = test_folders(&root);
        folders.create().unwrap();
        let mut db = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let now = testkit::NOW.into();
        let mut ev = paused_event(&root, now);
        ev.external_id = store::new_id();
        let reset = now + Millis::minutes(5);
        ev.limit_resets_at = Some(reset.0);
        let row = db.apply_event(&ev, now).unwrap().session.unwrap();
        let claim = db.held_claim(&row.id, now).unwrap().unwrap();
        let local = StoreLocal::new(db, || testkit::NOW.into());
        let resume = |at| {
            resume_limit(&local, &folders, &row, &[], at, |_| {
                Some(root.join("codex"))
            })
        };
        assert_eq!(resume(now).unwrap_err().code, Code::WrongState);
        let started = resume(reset).unwrap();
        let script = fs::read_to_string(started.script).unwrap();
        assert!(script.contains("exec codex resume "));
        assert!(script.contains(&ev.external_id));
        assert_eq!(Path::new(&started.folder), root);
        assert!(!root.join(handover::DIR).exists());
        local.with(|s, t| {
            assert_eq!(s.held_claim(&row.id, t).unwrap().unwrap().id, claim.id);
            assert_eq!(s.session(&row.id, t).unwrap().state, row.state);
            assert!(s.active_launch_for_session(&row.id, t).unwrap().is_none());
        });
        drop(local);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn team_click_recovers_local_stop_without_server_holder() {
        use crate::net::{Server, http_client};
        let fake = testkit::server::FakeServer::start().await;
        let person = fake.add_person("Ana");
        let team = fake.add_team(&person);
        let root = std::env::temp_dir().join(format!("rc-team-{}", store::new_id()));
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let folders = test_folders(&root);
        folders.create().unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-qm",
                "first",
            ],
        ] {
            assert!(
                Process::new("git")
                    .args(args)
                    .current_dir(&repo)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let now = fake.clock.now();
        let mut db = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let ev = paused_event(&repo, now);
        let r = db
            .ensure_repository(
                &store::RepositorySpec {
                    root_key: ev.root_key.clone(),
                    name: ev.repository_name.clone(),
                },
                now,
            )
            .unwrap();
        let seq = db.start_join(&r.id, team.as_str(), &[], now).unwrap();
        db.join_answered(
            seq,
            &api::requests::JoinAnswer {
                server_time: api::Time(now.0),
                repository: fake.add_repository(&team, "demo"),
                items: vec![],
                skipped: vec![],
            },
            now,
        )
        .unwrap();
        let session = db.apply_event(&ev, now).unwrap().session.unwrap();
        let token = fake.add_machine(&person, &api::MachineId::new(&session.machine_id), "mac");
        let server = Server::new(
            http_client(&Default::default()).unwrap(),
            &fake.url,
            Some(token),
        );
        let local = StoreLocal::new(db, || testkit::NOW.into());
        let shelf = Shelf::new(folders.checkpoints());
        let saved = fallback_checkpoint(&local, &shelf, &session, now).unwrap();
        assert!(saved.facts.item.is_some());
        let click = || {
            tokio::task::block_in_place(|| {
                prepare(
                    &local,
                    &folders,
                    &SignIn::In(server.clone()),
                    Request {
                        source: Source::Click(&session.id),
                        here: false,
                        worktree: None,
                        start: None,
                        chosen: vec![],
                    },
                    now,
                )
            })
        };
        fake.refuse_once("takeover_offer", Refusal::new(Code::NotAllowed));
        assert_eq!(click().err().unwrap().code, Code::NotAllowed);
        fake.refuse_once("takeover_offer", Refusal::new(Code::WrongState));
        let work = click().unwrap();
        assert_eq!(work.session, session.id);
        assert_eq!(work.seq, saved.seq());
        assert_eq!(fake.count("item_checkpoint"), 0);
        let offer = local
            .with(|s, t| s.takeover(&work.takeover.unwrap(), t))
            .unwrap();
        assert!(!offer.on_server);
        assert_eq!(offer.from_session, session.id);

        // A later checkpoint after the lease expired no longer names the item.
        let later = now + Millis::hours(24);
        assert_eq!(local.with(|s, _| s.sweep_claims(later)).unwrap(), 1);
        let latest = fallback_checkpoint(&local, &shelf, &session, now).unwrap();
        assert!(latest.facts.item.is_none());
        fake.refuse_once("takeover_offer", Refusal::new(Code::WrongState));
        let retry = click().unwrap();
        assert_eq!(retry.seq, latest.seq());
        assert_eq!(retry.session, session.id);
        drop(local);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paused_session_without_edits_gets_item_and_stops_and_settings_routes_work() {
        let root = std::env::temp_dir().join(format!("rc-c3-{}", &store::new_id()[..8]));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("home")).unwrap();
        let folders = test_folders(&root);
        folders.create().unwrap();
        let now = Millis(1_700_000_000_000);
        let mut db = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let ev = paused_event(&root, now);
        let ans = db.apply_event(&ev, now).unwrap();
        assert!(
            ans.item.is_some(),
            "paused session must get a local work item even without edit paths"
        );
        let local = Arc::new(StoreLocal::new(db, || Millis(1_700_000_000_000)));
        local.keep_files_in(folders.clone());
        let routes = LocalRoutes {
            setup: Err("not needed".into()),
            facts: local.clone() as Arc<dyn MachineFacts>,
            now: || Millis(1_700_000_000_000),
        };

        // GET /v0/local/stops returns the open limit stop.
        let stops_ans = routes
            .answer(&ApiCall {
                method: Method::Get,
                path: "/v0/local/stops",
                body: None,
                surface: Surface::App,
            })
            .unwrap();
        assert_eq!(stops_ans.status, 200);
        let stops: api::local::LocalStops = serde_json::from_value(stops_ans.body).unwrap();
        assert_eq!(stops.stops.len(), 1);
        let stop_id = stops.stops[0].id.as_str().to_owned();

        // POST /v0/local/stops/{stop}/notified sets notified_at.
        let notif_path = format!("/v0/local/stops/{stop_id}/notified");
        let notif_ans = routes
            .answer(&ApiCall {
                method: Method::Post,
                path: &notif_path,
                body: None,
                surface: Surface::App,
            })
            .unwrap();
        assert_eq!(notif_ans.status, 200);
        assert!(notif_ans.body["notified_at"].is_i64(), "{}", notif_ans.body);

        // GET & PUT /v0/local/settings with compare-and-set.
        let get_s = routes
            .answer(&ApiCall {
                method: Method::Get,
                path: "/v0/local/settings",
                body: None,
                surface: Surface::App,
            })
            .unwrap();
        assert_eq!(get_s.status, 200);
        let cur: api::local::MachineSettings = serde_json::from_value(get_s.body).unwrap();
        assert_eq!(cur.continue_with.known(), Some(ContinueWith::Ask));
        assert_eq!(cur.pilot_phase.known(), Some(PilotPhase::None));

        let change = serde_json::to_value(api::local::MachineSettingsChange {
            seen_version: cur.version,
            continue_with: ContinueWith::Antigravity.into(),
            team_features: TeamFeatures::On.into(),
            share_counts: ShareCounts::Off.into(),
            new_repositories: None,
            link_questions: None,
        })
        .unwrap();
        let put_s = routes
            .answer(&ApiCall {
                method: Method::Put,
                path: "/v0/local/settings",
                body: Some(&change),
                surface: Surface::App,
            })
            .unwrap();
        assert_eq!(put_s.status, 200);
        let saved: api::local::MachineSettings = serde_json::from_value(put_s.body).unwrap();
        assert_eq!(saved.continue_with.known(), Some(ContinueWith::Antigravity));
        assert_eq!(saved.version, cur.version + 1);

        // Stale PUT gets 409 with current settings.
        let stale = routes
            .answer(&ApiCall {
                method: Method::Put,
                path: "/v0/local/settings",
                body: Some(&change),
                surface: Surface::App,
            })
            .unwrap();
        assert_eq!(stale.status, 409);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn accepting_marks_old_process_pending_and_sweep_stops_it() {
        if Os::current() == Os::Windows {
            return;
        }
        let root = std::env::temp_dir().join(format!("rc-stop-{}", &store::new_id()[..8]));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("home")).unwrap();
        let folders = test_folders(&root);
        folders.create().unwrap();
        let now = Millis(1_700_000_000_000);
        let mut db = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();

        let mut child = Process::new("/bin/sleep").arg("30").spawn().unwrap();
        let info = platform::process_info(child.id()).expect("child process info");

        let ev = store::Event {
            root_key: format!("path:{}", root.display()),
            repository_name: "demo".into(),
            agent: api::Word(Agent::Codex),
            external_id: "old-codex".into(),
            parent_id: None,
            event: api::Word(HookEvent::TurnFailed),
            reason: Some(api::Word(PauseReason::RateLimit)),
            attended: Some(true),
            at: now.0,
            seq: 1,
            paths: vec![],
            tool_digests: vec![],
            title: Some("Old work".into()),
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: Some(root.to_string_lossy().into_owned()),
            limit_resets_at: None,
            tool: None,
        };
        let old = db.apply_event(&ev, now).unwrap();
        let old_sid = old.session.unwrap().id;
        let item_id = old.item.unwrap();
        db.note_tool_process(
            &old_sid,
            store::ToolProcess {
                pid: info.pid,
                started: info.started,
            },
            now,
        )
        .unwrap();

        let new_ev = store::Event {
            agent: api::Word(Agent::ClaudeCode),
            external_id: "new-claude".into(),
            event: api::Word(HookEvent::Start),
            reason: None,
            seq: 2,
            ..ev
        };
        let new_sid = db.apply_event(&new_ev, now).unwrap().session.unwrap().id;
        let offer = db
            .offer_takeover(&item_id, &old_sid, TakeoverReason::Limit, now)
            .unwrap();
        db.accept_takeover(&offer.id, &new_sid, None, now).unwrap();

        assert_eq!(db.pending_old_stops(now).unwrap().len(), 1);
        let local = StoreLocal::new(db, || Millis(1_700_000_020_000));
        sweep_old_processes(&local);
        let _ = child.wait();
        sweep_old_processes(&local);
        assert!(
            local
                .with(|s, t| s.pending_old_stops(t))
                .unwrap()
                .is_empty()
        );

        let _ = fs::remove_dir_all(&root);
    }
}
