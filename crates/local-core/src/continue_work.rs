//! Shared continue & fence-probe engine used by `local_continue_start` (desktop app) and
//! `rondun continue` / `rondun fence probe` (CLI).
//!
//! One path prepares a takeover from a stop or session (creating a local work item if the session
//! never triggered an edit-path hook), restores the checkpoint into a fresh git worktree, writes
//! `.rondun/handoff/` (including any linked project plan), verifies the kernel fence, binds the
//! per-launch private socket, writes `.rondun/handoff/start.sh`, and starts serving the socket.

use crate::stored::StoreLocal;
use api::error::Current;
use api::local::{ContinueStart, ContinueStarted};
use api::views::FenceView;
use api::{LaunchId, Time};
use checkpoint::facts::ItemRef;
use checkpoint::git::Repo;
use checkpoint::handover::{self, Handover};
use checkpoint::launch;
use checkpoint::redact::Redactor;
use checkpoint::{CheckpointMode, Saved, Shelf, Take, restore, transcript};
use platform::fence::{FenceSpec, wrap};
use platform::socket::CoreListener;
use platform::{CoreAddress, Folders, Os};
use rules::fence::{self, FenceRefusal, FenceSupport};
use rules::launch::LaunchMove;
use rules::session::{Agent, PauseReason, SessionWord};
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

/// Finds `agent`'s CLI binary on `PATH` or in standard user install directories.
pub fn find_executable(agent: Agent) -> Option<PathBuf> {
    let home = platform::Vars::from_process().ok().and_then(|v| v.home);
    let program = launch::program(agent);
    search_dirs(home.as_deref())
        .into_iter()
        .map(|d| d.join(program))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && platform::is_executable(&m) == Some(true))
        })
}

/// Finds the `rondun` CLI binary for running the `fence try-read` probe.
fn rondun_executable(folders: &Folders) -> Option<PathBuf> {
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

fn unique_worktree(repo: &Repo, saved: &Saved) -> (PathBuf, String) {
    let name = repo
        .top
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "work".into());
    let short: String = saved.facts.session.chars().take(8).collect();
    let seq = saved.seq();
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
    store: &mut Store,
    shelf: &Shelf,
    session: &store::SessionRow,
    now: Millis,
) -> Result<Saved, Refusal> {
    let checkouts = store
        .checkouts(&session.repository_id, now)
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
    let prompts = store.prompts(&session.id, now).unwrap_or_default();
    let item = store
        .held_claim(&session.id, now)
        .ok()
        .flatten()
        .and_then(|c| {
            store.item(&c.item_id, now).ok().map(|i| ItemRef {
                id: i.id,
                number: i.number,
                title: Some(i.title),
            })
        });
    let redactor = Redactor::for_checkout(&repo.top);
    shelf
        .take(Take {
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
        })
        .map_err(|e| {
            Refusal::with_message(
                Code::Unavailable,
                format!("Could not snapshot this session before continuing: {e}."),
            )
        })
}

/// Runs `POST /v0/local/continue/start` inside the core's Tokio runtime:
/// resolves the stop/session, reuses an active running launch if present, ensures an item &
/// takeover offer exist, restores the checkpoint into a fresh git worktree, writes
/// `.rondun/handoff/` (including any linked project plan), verifies the fence, writes
/// `start.sh`, binds the private fence socket, and returns `{ launch, script, folder }`.
pub fn start_local(
    local: Arc<StoreLocal>,
    folders: &Folders,
    req: &ContinueStart,
    now: Millis,
) -> Result<ContinueStarted, (Refusal, Option<Box<Current>>)> {
    let (session_id, agent, reason) = match req {
        ContinueStart::Stop { stop, with } => {
            let st = local
                .with(|s, t| s.stop(stop.as_str(), t))
                .map_err(|e| (store_refusal(e), None))?;
            let reason = match st.kind.known() {
                Some(StopKind::Limit | StopKind::Billing) => TakeoverReason::Limit,
                Some(StopKind::LeaseRanOut) => TakeoverReason::Expired,
                _ => TakeoverReason::Person,
            };
            (st.session.0, with.0, reason)
        }
        ContinueStart::Session { session, with } => {
            let s = local
                .with(|st, t| st.session(session.as_str(), t))
                .map_err(|e| (store_refusal(e), None))?;
            let reason = match (s.word, s.pause_reason) {
                (SessionWord::Stopped, Some(PauseReason::RateLimit | PauseReason::Billing)) => {
                    TakeoverReason::Limit
                }
                (SessionWord::Quiet, _) => TakeoverReason::Expired,
                _ => TakeoverReason::Person,
            };
            (s.id, with.0, reason)
        }
    };

    // Reuse an already-running fenced launch for the same session & target provider so double
    // clicks never spawn duplicate worktrees.
    if let Ok(Some(existing)) = local.with(|s, t| s.active_launch_for_session(&session_id, t)) {
        let script = PathBuf::from(&existing.folder)
            .join(handover::DIR)
            .join("start.sh");
        if existing.agent == agent && script.is_file() {
            return Ok(ContinueStarted {
                launch: LaunchId::new(existing.id),
                script: script.to_string_lossy().into_owned(),
                folder: existing.folder,
            });
        }
        if existing.session.is_none() {
            let _ = local.with(|s, t| s.move_launch(&existing.id, LaunchMove::End, t));
        }
    }

    let session = local
        .with(|s, t| s.session(&session_id, t))
        .map_err(|e| (store_refusal(e), None))?;
    if !session.state.is_open() {
        return Err((
            Refusal::with_message(
                Code::WrongState,
                "This session has already ended or been continued.",
            ),
            None,
        ));
    }

    let shelf = Shelf::new(folders.checkpoints());
    let saved = match shelf.newest(&session_id, now) {
        Some(s) => s,
        None => local
            .with(|s, t| fallback_checkpoint(s, &shelf, &session, t))
            .map_err(|r| (r, None))?,
    };

    // Ensure the session holds a local item so we can offer a takeover even if the agent never
    // emitted edit-path hooks (for example Codex shell/sub-worktree edits).
    let item_id = local
        .with(|s, t| s.ensure_session_item(&session_id, t))
        .map_err(|e| (store_refusal(e), None))?;

    let takeover = local
        .with(|s, t| s.offer_takeover(&item_id, &session_id, reason, t))
        .map_err(|e| (store_refusal(e), None))?;

    // Discover the source git repository and restore the checkpoint into a fresh worktree.
    let source_folder = PathBuf::from(&saved.facts.folder);
    let source_repo = Repo::discover(&source_folder)
        .ok()
        .or_else(|| {
            let checkouts = local
                .with(|s, t| s.checkouts(&session.repository_id, t))
                .unwrap_or_default();
            checkouts
                .into_iter()
                .map(PathBuf::from)
                .find_map(|p| Repo::discover(&p).ok())
        })
        .ok_or_else(|| {
            (
                Refusal::with_message(
                    Code::Unavailable,
                    "The repository folder for this session could not be found on disk.",
                ),
                None,
            )
        })?;

    let (worktree_dir, branch) = unique_worktree(&source_repo, &saved);
    let base = saved.facts.code.base.as_deref().ok_or_else(|| {
        (
            Refusal::with_message(
                Code::WrongState,
                "The saved checkpoint has no base commit to restore.",
            ),
            None,
        )
    })?;
    restore::into_worktree(
        &source_repo.top,
        &saved.bundle(),
        base,
        &worktree_dir,
        &branch,
    )
    .map_err(|e| {
        (
            Refusal::with_message(
                Code::Unavailable,
                format!("Could not restore the checkpoint into a new worktree: {e}."),
            ),
            None,
        )
    })?;

    let folder = worktree_dir.canonicalize().map_err(|e| {
        (
            Refusal::with_message(Code::Unavailable, format!("Worktree path error: {e}.")),
            None,
        )
    })?;
    let worktree_repo = Repo::discover(&folder).map_err(|e| {
        (
            Refusal::with_message(Code::Unavailable, format!("Worktree git error: {e}.")),
            None,
        )
    })?;

    // Build and write the handover files (including any linked project plan file).
    let old_agent = Agent::parse(&saved.facts.agent);
    let conversation = match (&saved.facts.transcript, old_agent) {
        (Some(path), Some(a)) => transcript::read(a, Path::new(path)),
        _ => Err(saved
            .facts
            .conversation_note
            .clone()
            .unwrap_or_else(|| "no conversation file was recorded".into())),
    };
    let linked_plan = saved.plan().or_else(|| {
        local.with(|s, t| {
            crate::files::views::session_plan(s, folders, &session_id, t)
                .ok()
                .and_then(|p| p.markdown)
        })
    });
    let redactor = Redactor::for_checkout(&folder);
    let h: Handover = handover::build(
        &handover::Context {
            facts: &saved.facts,
            conversation,
            drift: None,
            folder: &folder,
            plan: linked_plan.as_deref(),
        },
        &redactor,
    );
    handover::write(&folder, &h).map_err(|e| {
        (
            Refusal::with_message(
                Code::Unavailable,
                format!("Could not write the handover files: {e}."),
            ),
            None,
        )
    })?;

    // Verify the kernel fence (using cached verdict or running a fresh probe). Even if refused,
    // the handover files remain in the worktree for manual use.
    let verified = local
        .with(|s, t| verify_fence_for_launch(s, folders, agent, &worktree_repo, t))
        .map_err(|(refusal, view)| {
            (
                Refusal::with_message(
                    Code::NotAllowed,
                    format!(
                        "{} is not fenced. {}",
                        agent.label(),
                        refusal.message(agent, None)
                    ),
                ),
                Some(Box::new(Current::Fence(view))),
            )
        })?;

    let command = launch::fenced(
        agent,
        &folder,
        &h.prompt,
        &takeover.id,
        &saved.facts.allowed_commands,
        &verified.spec,
    )
    .map_err(|r| {
        let _ = fs::remove_file(&verified.spec.socket);
        let _ = fs::remove_dir_all(&verified.spec.tmpdir);
        (
            Refusal::with_message(
                Code::NotAllowed,
                format!(
                    "{} could not be prepared in a fence: {}",
                    agent.label(),
                    r.message(agent, None)
                ),
            ),
            None,
        )
    })?;

    let folder_str = folder.to_string_lossy().into_owned();
    let socket_str = verified.spec.socket.to_string_lossy().into_owned();
    let launch_row = local
        .with(|s, t| {
            s.prepare_launch(
                &verified.id,
                &takeover.id,
                agent,
                &folder_str,
                &socket_str,
                t,
            )?;
            s.move_launch(&verified.id, LaunchMove::Start, t)
        })
        .map_err(|e| {
            let _ = fs::remove_file(&verified.spec.socket);
            let _ = fs::remove_dir_all(&verified.spec.tmpdir);
            (store_refusal(e), None)
        })?;

    crate::fence::serve_bound(local, folders, &launch_row, verified.listener);

    Ok(ContinueStarted {
        launch: LaunchId::new(launch_row.id),
        script: command.script.to_string_lossy().into_owned(),
        folder: folder_str,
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
                let elapsed = local.with(|_, t| t - p.offered_at);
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

    #[test]
    fn paused_session_without_edits_gets_item_and_stops_and_settings_routes_work() {
        let root = std::env::temp_dir().join(format!("rc-c3-{}", &store::new_id()[..8]));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("home")).unwrap();
        let folders = test_folders(&root);
        folders.create().unwrap();
        let now = Millis(1_700_000_000_000);
        let mut db = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let ev = store::Event {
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
            title: Some("Implement C3 continue".into()),
            repeat_key: None,
            ran_shell: true,
            carries_context: true,
            transcript_path: None,
            prompt: None,
            folder: Some(root.to_string_lossy().into_owned()),
        };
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
            title: Some("Old work".into()),
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            transcript_path: None,
            prompt: None,
            folder: Some(root.to_string_lossy().into_owned()),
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
