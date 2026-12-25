//! The project files at a hook (plan 07, 4.5 and 6.4). Owner: the files-hook area.
//!
//! - The line an agent is told about the files (`rules::project::briefing_line`): at a session's
//!   start and after a compaction, for a tool whose start event carries nothing, once, at the
//!   first event that carries text, and again once the session takes another work item or its
//!   repository gets another project.
//! - An agent that writes in a folder that isn't its project's any more is told so
//!   (`rules::project::moved_line`), at each such edit, whichever agent of the session it is.
//! - In a cloud sandbox, the files step of `local_core::files::cloud`, after the tool has its
//!   answer, within the step's own deadline.
//!
//! Nothing here may stop the tool: every failure ends the step quietly, and the hook exits 0.

use super::limits::Deadline;
use super::repo::Repo;
use adapters::{Event, Reply, ToolPath};
use local_core::files::cloud::{self, CloudStep, RealSandbox};
use local_core::files::mirror::WorkspaceMirror;
use local_core::files::{hidden, mirror};
use platform::Folders;
use rules::Millis;
use rules::project::Found;
use rules::session::HookEvent;
use std::path::Path;
use std::time::{Duration, Instant};
use store::Store;

/// How long past its own time a files step may run before the watchdog ends the hook: enough
/// to finish one request already sent.
pub const MARGIN: Duration = Duration::from_millis(1500);

/// The store's ids of the event's session and repository, when the store recorded it.
#[derive(Clone, Debug, Default)]
pub struct Ids {
    pub session: Option<String>,
    pub repository: Option<String>,
    /// The item the session holds after the event.
    pub item: Option<String>,
}

/// Whether this hook runs in a cloud sandbox: the same test `hook.sh` makes, or the mark
/// `connect --cloud` leaves.
pub fn in_sandbox(folders: &Folders, var: impl Fn(&str) -> Option<String>) -> bool {
    cloud::in_sandbox(folders, var)
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn now() -> Millis {
    local_core::daemon::system_now()
}

fn open(folders: &Folders) -> Option<Store> {
    Store::open(&folders.data().join(store::FILE_NAME)).ok()
}

/// Whether this event tells the agent where the files are: at a start (and so after a
/// compaction) when the event carries text; for a tool whose start carries nothing, at the
/// first event of the session that does; and at the first such event after the session takes
/// another work item, so it hears of that item's plan (`Store::take_files_line`).
///
/// That is for the session's own agent. A subagent that starts again after a compaction hears it
/// too, and its session's agent is still to be told.
fn line_due(store: &mut Store, ev: &Event, ids: &Ids) -> bool {
    let (session, item) = (ids.session.as_deref(), ids.item.as_deref());
    let took = ev.gives_lines()
        && session.is_some_and(|s| store.take_files_line(s, item, now()).unwrap_or(false));
    took || (ev.event == HookEvent::Start && ev.is_heard())
}

/// Whether the repository's project is still looked up, so its folder can't be named: nothing is
/// made here then. A store that can't say it keeps nothing back.
fn is_looked_up(store: &mut Store, folders: &Folders, repository: &str) -> bool {
    let named = local_core::files::named_project(store, folders, repository, now());
    matches!(named, Ok(None))
}

/// A folder as the line shows it: the full path, ending in a separator.
fn shown(folder: &Path) -> String {
    let mut s = folder.to_string_lossy().into_owned();
    if !s.ends_with(std::path::MAIN_SEPARATOR) {
        s.push(std::path::MAIN_SEPARATOR);
    }
    s
}

/// How long before the watchdog's deadline the search for what the line names gives up.
const FIND_MARGIN: Duration = Duration::from_millis(400);

/// The time left before the answer: until the hook's deadline, less a margin.
fn time_left(deadline: &Deadline) -> Duration {
    deadline
        .get()
        .saturating_duration_since(Instant::now())
        .saturating_sub(FIND_MARGIN)
}

/// How long the line may wait for what is found: at most `FIND_WAIT`.
fn find_wait(deadline: &Deadline) -> Duration {
    time_left(deadline).min(local_core::files::find::FIND_WAIT)
}

/// How long a hook waits for a project another program holds. That one, or the core's next pass,
/// brings the files along; the tool doesn't wait for it.
const LOCK_WAIT: Duration = Duration::from_millis(100);

/// How long the tool waits, after its answer, for the files to be brought along. What isn't done
/// by then comes with the next hook, or the core's next pass.
const COPY_WAIT: Duration = Duration::from_millis(500);

/// The last part of a copy's time, in which it only ends the file it is at.
const LAST_FILE: Duration = Duration::from_millis(150);

/// What `work` gives, when it takes at most `wait`. It runs on a thread of its own, because git may
/// be asked and a file may not open, and ends with the hook. It is told until when it may begin to
/// write a file, so the hook's end cuts none off.
fn in_time<T: Send + 'static>(
    wait: Duration,
    work: impl FnOnce(Instant) -> Option<T> + Send + 'static,
) -> Option<T> {
    let until = Instant::now() + wait.saturating_sub(LAST_FILE);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("files-beside".into())
        .spawn(move || {
            let _ = tx.send(work(until));
        })
        .ok()?;
    rx.recv_timeout(wait).ok().flatten()
}

/// The project's folder in the checkout, as the line names it.
struct Beside {
    /// The folders. `None`: the files stay outside the checkout, or nothing said so in time.
    found: Option<WorkspaceMirror>,
    /// The files are still to be brought along, after the answer.
    to_sync: bool,
}

/// Where the project files are in the checkout, known in `wait` at most. When a pass has put them
/// there before, it is enough to look; the copy comes after the answer. The first time the files
/// are copied now, because the line would name a folder that isn't there.
fn beside(folders: &Folders, repository: &str, checkout: &Path, wait: Duration) -> Beside {
    let folders = folders.clone();
    let repository = repository.to_owned();
    let checkout = checkout.to_path_buf();
    let found = in_time(wait, move |until| {
        let mut store = open(&folders)?;
        if let Some(found) =
            mirror::found_in_checkout(&mut store, &folders, &repository, &checkout, now())
        {
            return Some((found, true));
        }
        let made = sync_checkout(&mut store, &folders, &repository, &checkout, until)?;
        Some((made, false))
    });
    Beside {
        to_sync: found.as_ref().is_some_and(|(_, to_sync)| *to_sync),
        found: found.map(|(found, _)| found),
    }
}

/// Brings the project's files along between the checkout and the project's folder, unless another
/// program holds the project. `None` too when that isn't done by `until`.
fn sync_checkout(
    store: &mut Store,
    folders: &Folders,
    repository: &str,
    checkout: &Path,
    until: Instant,
) -> Option<WorkspaceMirror> {
    let until = Some(until);
    mirror::sync_checkout_within(
        store,
        folders,
        repository,
        checkout,
        now(),
        LOCK_WAIT,
        until,
    )
}

/// The line on a laptop (plan 07, 4.5): names `<repo>/.rondun/files/<project>/` (hidden via
/// `.git/info/exclude`, never touching `.gitignore`) when `beside` finds it, so desktop IDEs can
/// open and edit plans inside the session's workspace, and `~/rondun/projects/<project>/`
/// otherwise. Then appends what `find` gives for the project, and that the project waits for its
/// person when it does. No network request of any kind.
fn laptop_line(
    store: &mut Store,
    folders: &Folders,
    repository: &str,
    beside: impl FnOnce() -> Option<WorkspaceMirror>,
    session: Option<&str>,
    find: impl FnOnce(&str) -> Found,
) -> Option<String> {
    let project = local_core::files::named_project(store, folders, repository, now()).ok()??;
    let found = find(&project.id);
    if let Some(sid) = session {
        let named = found.plan.iter().chain(&found.mentions);
        let named: Vec<(&str, &str)> = named.map(|path| (&*project.id, &**path)).collect();
        let _ = store.record_session_accesses(sid, &named, "read", store::BRIEFING, now());
    }
    let (folder, read_only) = if let Some(wm) = beside() {
        let ro: Vec<String> = wm.read_only.iter().map(|p| shown(p)).collect();
        (wm.project_dir, ro)
    } else {
        let folder = local_core::files::folder_of(folders, &project);
        let scope = store.scope_of(repository).ok()?;
        let ro: Vec<String> = scope
            .shortcuts
            .iter()
            .filter_map(|(source, prefix)| {
                let p = store.project(source).ok()?;
                Some(format!(
                    "{}{prefix}",
                    shown(&local_core::files::folder_of(folders, &p))
                ))
            })
            .collect();
        (folder, ro)
    };
    let line = rules::project::briefing(
        &shown(&folder),
        &project.name,
        &read_only,
        true,
        false,
        project.sending,
        &found,
    );
    let waits = rules::project::folder_waits_line(project.folder_state);
    Some(match waits {
        Some(waits) => format!("{line}\n{waits}"),
        None => line,
    })
}

/// The folders below `<repo>/.rondun/files/` that an agent's edit wrote in.
fn written_beside(ev: &Event, repo: &Repo) -> Vec<String> {
    let paths = ev.repo_paths(&beside_top(repo));
    let below = paths.iter().filter_map(|p| p.split_once('/'));
    below
        .filter(|(folder, rel)| !folder.starts_with('.') && !rel.is_empty())
        .map(|(folder, _)| folder.to_owned())
        .collect()
}

/// `<repo>/.rondun/files/`.
fn beside_top(repo: &Repo) -> ToolPath {
    let root = ToolPath::new(&repo.root.to_string_lossy());
    root.join(&ToolPath::with_style(cloud::FILES_DIR, root.style))
}

/// Records the project files an agent's edit wrote, in one write of the store: in the checkout's
/// copy (`<repo>/.rondun/files/<project>/`) or in the project's own folder
/// (`~/rondun/projects/<project>/`), which prompts and the app name to an agent. An agent that was
/// told the folder of a project that became part of another writes for that one.
fn record_workspace_file_touches(
    store: &mut Store,
    folders: &Folders,
    ev: &Event,
    repo: &Repo,
    session: &str,
) {
    if ev.paths.is_empty() {
        return;
    }
    let Ok(projects) = store.projects() else {
        return;
    };
    let beside = beside_top(repo);
    let all = ToolPath::new(&folders.projects().to_string_lossy());
    // Most edits are in the repository: the old names are asked for only when they can matter.
    let is_in_one = [&beside, &all]
        .iter()
        .any(|top| !ev.repo_paths(top).is_empty());
    let mut wrote: Vec<(&str, String)> = Vec::new();
    for project in projects
        .iter()
        .filter(|p| !p.read_only && !p.folder.is_empty())
    {
        let own = local_core::files::folder_of(folders, project);
        let mut places = vec![(own, project.folder.clone())];
        let old = is_in_one.then(|| store.joined_folders(&project.id).unwrap_or_default());
        let old = old.unwrap_or_default();
        places.extend(old.into_iter().map(|f| (folders.projects().join(&f), f)));
        for (own, folder) in places {
            let own = ToolPath::new(&own.to_string_lossy());
            let copy = beside.join(&ToolPath::with_style(&folder, beside.style));
            let paths = [copy, own].into_iter().flat_map(|top| ev.repo_paths(&top));
            let seen = paths.filter(|path| !path.starts_with('.'));
            wrote.extend(seen.map(|path| (&*project.id, path)));
        }
    }
    let wrote: Vec<(&str, &str)> = wrote.iter().map(|(p, path)| (*p, &**path)).collect();
    let _ = store.record_session_accesses(session, &wrote, "write", "Workspace file write", now());
}

/// The files' part of one event. Calls `say` exactly once, as early as it can, with the line
/// for the agent when this event gets one; `say` tells whether it was printed. In a sandbox, then
/// runs the event's files step.
pub fn at_event(
    ev: &Event,
    repo: &Repo,
    ids: &Ids,
    started: Instant,
    deadline: &Deadline,
    say: impl FnOnce(Option<String>) -> bool,
) {
    let Some(folders) = Folders::from_env().ok() else {
        say(None);
        return;
    };
    // Files git began to see are told once, with the first answer that gives such lines and is
    // printed. `rondun files status` goes on saying it.
    let say = |line: Option<String>| {
        let untold = ev
            .gives_lines()
            .then(|| hidden::untold(&folders, &repo.root))
            .flatten();
        let text = untold.as_ref().map(|u| u.text.clone());
        let lines: Vec<String> = line.into_iter().chain(text).collect();
        if say((!lines.is_empty()).then(|| lines.join("\n")))
            && let Some(untold) = &untold
        {
            hidden::told(&folders, &repo.root, untold);
        }
    };
    let Some(mut store) = open(&folders) else {
        return say(None);
    };
    // The event may have found no session (a second Stop with no prompt between, an event that
    // waits in the spool): the repository is still the checkout's, and in a sandbox any turn's
    // end may be the last chance to send. Only the plan needs the session.
    let repository = ids.repository.clone().or_else(|| {
        let spec = store::RepositorySpec {
            root_key: repo.root_key.clone(),
            name: repo.name.clone(),
        };
        let r = store.ensure_repository(&spec, now()).ok()?;
        let _ = store.record_checkout(&r.id, &repo.root.to_string_lossy(), now());
        Some(r.id)
    });
    let Some(repository) = repository else {
        return say(None);
    };
    let sandbox = in_sandbox(&folders, env);
    // A new repository's folder may not be the one that stays: the session's start says so, and
    // the first event after it is known names it. The hook itself asks nobody.
    if !sandbox && ev.is_heard() && is_looked_up(&mut store, &folders, &repository) {
        return say((ev.event == HookEvent::Start).then(rules::project::looked_up_line));
    }
    if sandbox && ev.event == HookEvent::BeforeEdit {
        // No step, so no line: it waits for the next event that has one.
        return say(None);
    }
    let due = line_due(&mut store, ev, ids);
    if !sandbox {
        // After what is searched for the line, so a slow checkout doesn't cost the plan its place.
        let mut to_sync = false;
        let look = || {
            let beside = beside(&folders, &repository, &repo.root, time_left(deadline));
            to_sync = beside.to_sync;
            beside.found
        };
        let line = due
            .then(|| {
                let wait = find_wait(deadline);
                laptop_line(
                    &mut store,
                    &folders,
                    &repository,
                    look,
                    ids.session.as_deref(),
                    |project| {
                        local_core::files::find::found_in_time(
                            &folders,
                            project,
                            ids.item.as_deref(),
                            now(),
                            wait,
                        )
                    },
                )
            })
            .flatten();
        // A session that was told the folder of another project than its repository's now.
        let written = ev.tells_of_paths().then(|| written_beside(ev, repo));
        let moved = written.iter().flatten().find_map(|folder| {
            mirror::moved_from(&mut store, &folders, &repository, &repo.root, folder)
        });
        let lines: Vec<String> = line.into_iter().chain(moved).collect();
        say((!lines.is_empty()).then(|| lines.join("\n")));
        // After the tool has its answer: record workspace doc writes and mirror changes back to
        // ~/rondun/projects/<project>/ so Desktop and team sync see them right away.
        if ev.event == HookEvent::AfterTools
            && let Some(sid) = ids.session.as_deref()
        {
            record_workspace_file_touches(&mut store, &folders, ev, repo, sid);
        }
        if to_sync
            || matches!(
                ev.event,
                HookEvent::AfterTools
                    | HookEvent::TurnDone
                    | HookEvent::TurnFailed
                    | HookEvent::End
            )
        {
            let checkout = repo.root.clone();
            in_time(COPY_WAIT, move |until| {
                sync_checkout(&mut store, &folders, &repository, &checkout, until)
            });
        }
        return;
    }
    let has_state = cloud::state_path(&folders, &repo.root).is_file();
    let Some(step) = CloudStep::of(ev.event, has_state) else {
        return say(None);
    };
    let server = local_core::config::server_url(&folders)
        .ok()
        .flatten()
        .and_then(|url| {
            local_core::net::Server::for_cloud(&url, env(local_core::net::CLOUD_KEY_VARIABLE)).ok()
        });
    let Some(server) = server else {
        eprintln!("{}", cloud::NO_SERVER);
        return say(None);
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return say(None);
    };
    deadline.extend_to(started + step.deadline() + MARGIN);
    let plan = if step.saves_plan() {
        plan_text(&mut store, ev, ids, &repo.root)
    } else {
        None
    };
    let mut sandbox = RealSandbox::new(&mut store, &folders, server, repo.root.clone(), repository);
    sandbox.plan = plan;
    sandbox.item = ids.item.clone();
    runtime.block_on(cloud::at_event(&mut sandbox, ev.event, started, due, say));
}

/// The session's plan as `checkpoint save` writes it (`checkpoint::session_plan::plan_md`), made
/// only when the step asks: the same text, so the project keeps one version of it.
fn plan_text(
    store: &mut Store,
    ev: &Event,
    ids: &Ids,
    top: &Path,
) -> Option<cloud::PlanText<'static>> {
    let session = ids.session.clone()?;
    let transcript = std::path::PathBuf::from(&ev.transcript.as_ref()?.text);
    let item = ids.item.as_ref().and_then(|id| {
        let i = store.item(id, now()).ok()?;
        Some(checkpoint::facts::ItemRef {
            id: i.id,
            number: i.number,
            title: Some(i.title),
        })
    });
    let agent = ev.agent;
    let top = top.to_path_buf();
    Some(Box::new(move |now: Millis| {
        let home = platform::Vars::from_process().ok()?.home?;
        let text = checkpoint::session_plan::plan_md(
            agent,
            &transcript,
            &home,
            &session,
            item.as_ref(),
            now,
            &checkpoint::redact::Redactor::for_checkout(&top),
        )?;
        Some((session, text))
    }))
}

/// How long `rondun files pull|push` may take (plan 07, 6.5).
pub const BY_HAND: Duration = Duration::from_secs(60);

/// `rondun files pull` (`push: false`) and `files push`, for a cloud tool without hooks
/// (plan 07, 6.5): the start's step, and the turn end's step without a plan. The pull prints
/// the line the agent would have been told. On a laptop it does nothing: the core syncs.
pub fn by_hand(push: bool) -> super::super::Exit {
    use super::super::Exit;
    let Ok(folders) = Folders::from_env() else {
        return Exit::Unexpected;
    };
    if !in_sandbox(&folders, env) {
        println!("Not in a cloud sandbox: rondun's core syncs the project files here.");
        return Exit::Done;
    }
    let Some(repo) = std::env::current_dir()
        .ok()
        .and_then(|d| super::repo::find(&d))
    else {
        eprintln!("Run it in the repository's folder.");
        return Exit::WrongUse;
    };
    let Some(server) = local_core::config::server_url(&folders)
        .ok()
        .flatten()
        .and_then(|url| {
            local_core::net::Server::for_cloud(&url, env(local_core::net::CLOUD_KEY_VARIABLE)).ok()
        })
    else {
        eprintln!("{}", cloud::NO_SERVER);
        return Exit::Done;
    };
    if folders.create().is_err() {
        return Exit::Unexpected;
    }
    let Some(mut store) = open(&folders) else {
        return Exit::Unexpected;
    };
    let spec = store::RepositorySpec {
        root_key: repo.root_key.clone(),
        name: repo.name.clone(),
    };
    let Ok(repository) = store.ensure_repository(&spec, now()) else {
        return Exit::Unexpected;
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return Exit::Unexpected;
    };
    let sent_before = load_sent_at(&folders, &repo.root);
    let event = if push {
        HookEvent::TurnDone
    } else {
        HookEvent::Start
    };
    let mut said = None;
    {
        let mut sandbox = RealSandbox::new(
            &mut store,
            &folders,
            server,
            repo.root.clone(),
            repository.id,
        );
        runtime.block_on(cloud::within(
            &mut sandbox,
            event,
            Instant::now(),
            Some(BY_HAND),
            !push,
            |line| said = line,
        ));
    }
    if push {
        let sent_after = load_sent_at(&folders, &repo.root);
        if sent_after.is_some() && sent_after != sent_before {
            println!("Project files sent.");
        } else {
            println!("Not every project file was sent. Run it again before you finish.");
        }
    } else if let Some(line) = said {
        println!("{line}");
    }
    Exit::Done
}

/// When this checkout's files were last sent, by the state file.
fn load_sent_at(folders: &Folders, top: &Path) -> Option<api::Time> {
    let bytes = std::fs::read(cloud::state_path(folders, top)).ok()?;
    serde_json::from_slice::<cloud::CloudState>(&bytes)
        .ok()?
        .sent_at
}

/// `reply` with the files' line added to the text the agent gets: after the text already there,
/// after an empty line.
pub fn with_line(mut reply: Reply, line: Option<String>) -> Reply {
    let Some(line) = line.filter(|l| !l.is_empty()) else {
        return reply;
    };
    reply.context = Some(match reply.context.take().filter(|t| !t.is_empty()) {
        Some(text) => format!("{}\n\n{line}", text.trim_end_matches('\n')),
        None => line,
    });
    reply
}

#[cfg(test)]
mod tests {
    use super::super::limits::Limits;
    use super::*;

    /// A store in a temporary home, with the repository `shop`.
    fn home(name: &str) -> (std::path::PathBuf, Folders, Store, String) {
        let root = std::env::temp_dir().join(format!("as-hook-line-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let vars = platform::Vars {
            rondun_home: Some(root.clone()),
            user_id: Some("test".into()),
            ..platform::Vars::default()
        };
        let folders = Folders::resolve(platform::Os::current(), &vars).unwrap();
        folders.create().unwrap();
        let mut store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let repo = store
            .ensure_repository(
                &store::RepositorySpec {
                    root_key: "path:/work/shop".into(),
                    name: "shop".into(),
                },
                now(),
            )
            .unwrap();
        (root, folders, store, repo.id)
    }

    #[test]
    fn a_slow_store_gives_the_line_in_time_without_what_it_would_find() {
        let (root, folders, mut store, repo) = home("slow");
        let started = Instant::now();
        let line = laptop_line(
            &mut store,
            &folders,
            &repo,
            || None,
            None,
            |_| {
                local_core::files::find::found_within(
                    || {
                        std::thread::sleep(Duration::from_secs(5));
                        Some(Found {
                            item: Some("#42".into()),
                            plan: Some("personal/plans/p.md".into()),
                            ..Found::default()
                        })
                    },
                    local_core::files::find::FIND_WAIT,
                )
            },
        )
        .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert!(line.starts_with("Project files (not in git): "), "{line}");
        assert!(!line.contains("A plan for"), "{line}");
        // In time, the same call names the plan.
        let line = laptop_line(
            &mut store,
            &folders,
            &repo,
            || None,
            None,
            |_| Found {
                item: Some("#42".into()),
                plan: Some("personal/plans/p.md".into()),
                ..Found::default()
            },
        )
        .unwrap();
        assert!(
            line.contains("A plan for #42 exists: personal/plans/p.md."),
            "{line}"
        );
        // Never more than the hook has left.
        let limits = |ms| Limits {
            answer: Duration::from_millis(ms),
            latest: None,
        };
        let deadline = Deadline::new(Instant::now(), limits(500));
        assert!(find_wait(&deadline) <= Duration::from_millis(100));
        let gone = Deadline::new(Instant::now(), limits(0));
        assert_eq!(find_wait(&gone), Duration::ZERO);
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_line_goes_after_the_text_already_there() {
        let r = with_line(Reply::default(), Some("files".into()));
        assert_eq!(r.context.as_deref(), Some("files"));
        let r = Reply {
            context: Some("held\n".into()),
            ..Reply::default()
        };
        let r = with_line(r, Some("files".into()));
        assert_eq!(r.context.as_deref(), Some("held\n\nfiles"));
        let r = with_line(Reply::default(), None);
        assert_eq!(r.context, None);
    }

    #[test]
    fn a_git_checkout_briefs_the_repo_local_mirror_path() {
        let (root, folders, mut store, repo) = home("git-mirror");
        let checkout = root.join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        let out = std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&checkout)
            .output()
            .unwrap();
        assert!(out.status.success());
        let wait = Duration::from_secs(20);
        let first = beside(&folders, &repo, &checkout, wait);
        assert!(
            !first.to_sync,
            "the files are copied before their folder is named"
        );
        assert!(beside(&folders, &repo, &checkout, wait).to_sync);
        let late = beside(&folders, &repo, &checkout, Duration::ZERO);
        assert!(late.found.is_none() && !late.to_sync);
        let line = laptop_line(
            &mut store,
            &folders,
            &repo,
            || first.found,
            None,
            |_| Found::default(),
        )
        .unwrap();
        let expected = format!(
            "Project files (not in git): {}",
            shown(&checkout.join(".rondun").join("files").join("shop"))
        );
        assert!(line.starts_with(&expected), "got: {line}");
        assert!(checkout.join(".rondun/files/shop").is_dir());
        let status = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&checkout)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&status.stdout).trim(), "");
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }
}
