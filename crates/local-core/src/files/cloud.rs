//! Project files in a cloud sandbox (plan 07, section 6). Owner: the files-hook area; the rest of
//! `files/` is the files-core area's.
//!
//! A sandbox has no core: everything happens inside a hook, before it exits. The files go beside
//! the repository, in `<checkout>/.rondun/files/<project>/`, which git is told to ignore
//! ([`hide_from_git`]). When git can't be made to ignore them, they go outside the checkout.
//!
//! [`at_event`] is the event table of 6.4 in order: what is asked of the server, when the
//! agent's answer goes, which passes run, with what deadline. What it does to the world goes
//! through [`Sandbox`], so the order and the deadlines are tested on their own; the hook gives
//! the real one.

use crate::net::Reply;
use api::project::{CloudKeyScope, ProjectRef, RepositoryProject, RepositoryProjectSet};
use api::requests::One;
use rules::Millis;
use rules::project::ShortcutStatus;
use rules::session::HookEvent;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Whether this runs in a cloud sandbox: the test `hook.sh` makes (`RONDUN_CLOUD`, or Claude
/// Code's remote mark), or the mark `connect --cloud` leaves. `var` reads the environment.
pub fn in_sandbox(folders: &platform::Folders, var: impl Fn(&str) -> Option<String>) -> bool {
    var("RONDUN_CLOUD").is_some_and(|v| !v.is_empty())
        || var("CLAUDE_CODE_REMOTE").as_deref() == Some("true")
        || folders.dot().join("cloud").join("installed").is_file()
}

/// The folder inside a checkout that holds a sandbox's project files.
pub const FILES_DIR: &str = ".rondun/files";
/// [`FILES_DIR`] inside `top`, joined name by name so a Windows path has one kind of separator.
pub fn files_dir(top: &Path) -> PathBuf {
    FILES_DIR
        .split('/')
        .fold(top.to_path_buf(), |p, name| p.join(name))
}

/// The line `info/exclude` gets. The handover writes the same line
/// (`checkpoint::handover::write`), so either finds the other's.
pub const EXCLUDE_LINE: &str = "/.rondun/";
/// How long [`hide_from_git`] waits for the lock on `info/exclude`.
const EXCLUDE_WAIT: Duration = Duration::from_secs(2);

/// Where a sandbox keeps its project files: one folder per project below [`FilesPlace::root`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesPlace {
    /// `<checkout>/.rondun/files`, which git ignores.
    Beside { top: PathBuf },
    /// A folder outside the checkout (`$HOME/rondun/projects`), because git wouldn't ignore
    /// the one beside it.
    Outside { root: PathBuf },
}

impl FilesPlace {
    /// The folder that holds one folder per project.
    pub fn root(&self) -> PathBuf {
        match self {
            FilesPlace::Beside { top } => files_dir(top),
            FilesPlace::Outside { root } => root.clone(),
        }
    }

    /// A project's folder (or a shortcut's source project's).
    pub fn folder(&self, project: &str) -> PathBuf {
        self.root().join(project)
    }

    /// A project's folder as the agent is told it, ending with `/`: relative to the checkout
    /// when the files are beside it (the agent works there), else the full path.
    pub fn shown(&self, project: &str) -> String {
        match self {
            FilesPlace::Beside { .. } => format!("{FILES_DIR}/{project}/"),
            FilesPlace::Outside { root } => {
                let mut s = root.join(project).to_string_lossy().into_owned();
                if !s.ends_with(std::path::MAIN_SEPARATOR) {
                    s.push(std::path::MAIN_SEPARATOR);
                }
                s
            }
        }
    }
}

/// What a sandbox does with the project files at one hook event (plan 07, 6.4). Each step that
/// moves files is one call of the files pass, with deletes never recorded and
/// `personal/plans/` first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudStep {
    /// The session's start: the key's scope (and the repository's first project), hiding from
    /// git, the line for the agent, then fetching, then `README.md`. Also the first prompt in a
    /// sandbox that has no scope yet: Grok Build and Cursor send no start event in the cloud.
    Start,
    /// Each prompt: send what an earlier event didn't finish, fetch what changed, and ask for
    /// the scope again when it is older than [`SCOPE_EVERY`].
    Prompt,
    /// After tools: send, only when the last send is older than [`SEND_EVERY`].
    AfterTools,
    /// A turn's end: save the session's plan, scan, send.
    TurnEnd,
    /// The session's end: send what is left.
    End,
}

/// After tools, a send waits until the last one is this old.
pub const SEND_EVERY: Millis = Millis::minutes(10);
/// The key's scope is asked for again at a prompt once it is this old.
pub const SCOPE_EVERY: Millis = Millis::minutes(10);

impl CloudStep {
    /// The step for `event`. `has_scope`: this sandbox already asked for the key's scope, so a
    /// prompt isn't the start of the work here. `None`: nothing to do (before an edit).
    pub fn of(event: HookEvent, has_scope: bool) -> Option<CloudStep> {
        Some(match event {
            HookEvent::Start => CloudStep::Start,
            HookEvent::Prompt if !has_scope => CloudStep::Start,
            HookEvent::Prompt => CloudStep::Prompt,
            HookEvent::AfterTools => CloudStep::AfterTools,
            HookEvent::TurnDone | HookEvent::TurnFailed => CloudStep::TurnEnd,
            HookEvent::End => CloudStep::End,
            HookEvent::BeforeEdit => return None,
        })
    }

    /// How long the step may take, from the hook's start. Each fits inside the time the tool
    /// gives the hook (`settings_writer::cloud`): Claude Code 30 s at the start and at a prompt,
    /// 5 s after tools and at the end, 20 s at a turn's end.
    pub fn deadline(self) -> Duration {
        Duration::from_secs(match self {
            CloudStep::Start => 12,
            CloudStep::Prompt => 6,
            CloudStep::AfterTools | CloudStep::End => 3,
            CloudStep::TurnEnd => 14,
        })
    }

    /// Whether the step sends this sandbox's changes.
    pub fn push(self) -> bool {
        !matches!(self, CloudStep::Start)
    }

    /// Whether the step fetches the team's changes.
    pub fn pull(self) -> bool {
        matches!(self, CloudStep::Start | CloudStep::Prompt)
    }

    /// Whether no step may come after this one: the agent stopped, so its last writes, however
    /// new, are read and sent now (`PassOptions.last`).
    pub fn last(self) -> bool {
        matches!(self, CloudStep::TurnEnd | CloudStep::End)
    }

    /// Whether the step saves the session's plan before sending.
    pub fn saves_plan(self) -> bool {
        matches!(self, CloudStep::TurnEnd)
    }

    /// Whether the step sends at all now, given when the last send was.
    pub fn sends_now(self, last_send: Option<Millis>, now: Millis) -> bool {
        match self {
            CloudStep::AfterTools => last_send.is_none_or(|at| now.0 - at.0 >= SEND_EVERY.0),
            other => other.push(),
        }
    }

    /// Whether the step asks for the key's scope, given when it was last asked for.
    pub fn asks_scope(self, scope_at: Option<Millis>, now: Millis) -> bool {
        match self {
            CloudStep::Start => true,
            CloudStep::Prompt => scope_at.is_none_or(|at| now.0 - at.0 >= SCOPE_EVERY.0),
            _ => false,
        }
    }
}

/// The one line printed on standard error when no key reaches the sandbox (plan 07, 6.2).
pub const NO_KEY: &str =
    "rondun: no cloud key reaches this sandbox, so project files aren't synced here";
/// The same, when no team server's address is set.
pub const NO_SERVER: &str =
    "rondun: no team server is set for this sandbox, so project files aren't synced here";
/// How long the start may wait for the server before the agent gets its answer.
pub const SCOPE_WAIT: Duration = Duration::from_secs(5);
/// How long, from the hook's start, a start may wait for its fetch before the agent gets its
/// answer: the line then names only what the sandbox has by then.
pub const LINE_BY: Duration = Duration::from_secs(9);
/// The prefix sent first at every send: the saved plans.
pub const PLANS_FIRST: &str = "personal/plans/";

/// What this sandbox last learned of its key, and when it last sent. Kept in one file in the
/// data folder ([`STATE_FILE`]), written whole. Its presence is what "this sandbox has started
/// its files" means: [`CloudStep::of`] reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudState {
    /// The server's answer, with `project` always set (the repository's project, made at the
    /// first start if it had none).
    pub scope: CloudKeyScope,
    pub place: FilesPlace,
    /// When the scope was asked for, by this sandbox's clock.
    pub scope_at: api::Time,
    /// When this sandbox last sent, by its clock.
    pub sent_at: Option<api::Time>,
}

/// The state file's name, in `<data>/files/`.
pub const STATE_FILE: &str = "cloud.json";

impl CloudState {
    /// The repository's project.
    pub fn project(&self) -> Option<&ProjectRef> {
        self.scope.project.as_ref()
    }

    /// The source project and the prefix of each shortcut that works now.
    pub fn shortcuts(&self) -> Vec<(&ProjectRef, &str)> {
        self.scope
            .shortcuts
            .iter()
            .filter(|s| s.status.known() == Some(ShortcutStatus::Active))
            .map(|s| (&s.source, s.prefix.as_str()))
            .collect()
    }

    /// The line the agent is told (plan 07, 4.5), from this state and what was found in the
    /// project ([`Sandbox::found`]).
    pub fn line(&self, found: &rules::project::Found) -> Option<String> {
        let project = self.project()?;
        let read_only: Vec<String> = self
            .shortcuts()
            .into_iter()
            .map(|(source, prefix)| format!("{}{prefix}", self.place.shown(&source.name)))
            .collect();
        Some(rules::project::briefing(
            &self.place.shown(&project.name),
            &project.name,
            &read_only,
            false,
            true,
            found,
        ))
    }
}

/// The line for `state`, with what the sandbox finds in its project now.
fn line_for<S: Sandbox>(s: &mut S, state: &CloudState) -> Option<String> {
    let project = state.project()?.clone();
    let found = s.found(&project);
    state.line(&found)
}

/// Why the files step stopped before its end. Said on standard error at most once per event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// 401: no key reaches this sandbox.
    NoKey,
    /// The server didn't answer, or refused; the next event tries again.
    Later(String),
    /// The deadline came before the pass was through; the next pass goes on from there.
    Late,
}

/// What [`at_event`] needs from the world. The hook gives the real one; tests count calls.
#[allow(async_fn_in_trait)]
pub trait Sandbox {
    /// The sandbox's clock.
    fn now(&self) -> Millis;
    /// `GET /v0/cloud-key`.
    async fn scope(&mut self) -> Reply<One<CloudKeyScope>>;
    /// `PUT …/repositories/{repository}/project`: the repository's first project.
    async fn attach(
        &mut self,
        scope: &CloudKeyScope,
        set: &RepositoryProjectSet,
    ) -> Reply<One<RepositoryProject>>;
    /// [`hide_from_git`] for this checkout.
    fn hide(&mut self) -> FilesPlace;
    /// The state file, if this sandbox has one.
    fn load(&mut self) -> Option<CloudState>;
    /// Writes the state file whole.
    fn save(&mut self, state: &CloudState);
    /// Makes the store's rows match `state`: the repository's project and each shortcut's
    /// source, each with its folder. Done before any pass.
    fn keep(&mut self, state: &CloudState) -> Result<(), String>;
    /// One files pass of one project: `push` and `pull` as the step says, plans first, no
    /// delete ever recorded. `read_only`: a shortcut's source (never sent; the team's version
    /// wins). `last`: the step is the last chance ([`CloudStep::last`]). Stops starting new work
    /// at `deadline`.
    async fn pass(
        &mut self,
        project: &ProjectRef,
        push: bool,
        pull: bool,
        read_only: bool,
        last: bool,
        deadline: Instant,
    ) -> Result<(), Stopped>;
    /// Saves the session's plan into the repository's project, as `personal/plans/…`.
    fn save_plan(&mut self, project: &ProjectRef);
    /// Writes `README.md` beside the project folders and marks the shortcuts' files read-only.
    fn tidy(&mut self, state: &CloudState);
    /// Says why the step stopped, on standard error.
    fn tell(&mut self, why: &str);
    /// What the line names besides the folders: the plan of the session's work item and the
    /// files to look at first, from what this sandbox already has. Never waits long.
    fn found(&mut self, _project: &ProjectRef) -> rules::project::Found {
        rules::project::Found::default()
    }
}

/// The files step of one hook event in a sandbox (plan 07, 6.4). `started`: when the hook
/// started; every deadline counts from it. `line_due`: this event gives the agent the line
/// about the files. `say` is called exactly once: at a start that gives the line, after the
/// scope is known and the repository's project is fetched (by [`LINE_BY`]; later, the line goes
/// without what it would name), so the line names only files this sandbox has; at any other
/// event before any network call.
pub async fn at_event<S: Sandbox>(
    s: &mut S,
    event: HookEvent,
    started: Instant,
    line_due: bool,
    say: impl FnOnce(Option<String>),
) {
    within(s, event, started, None, line_due, say).await
}

/// [`at_event`] with another time than the step's own: `rondun files pull|push`, run by an
/// agent whose tool has no hooks, which may wait longer.
pub async fn within<S: Sandbox>(
    s: &mut S,
    event: HookEvent,
    started: Instant,
    time: Option<Duration>,
    line_due: bool,
    say: impl FnOnce(Option<String>),
) {
    let mut say = Some(say);
    let mut say_now = |line: Option<String>| {
        if let Some(f) = say.take() {
            f(line);
        }
    };
    let state = s.load();
    let Some(step) = CloudStep::of(event, state.is_some()) else {
        let line = state
            .as_ref()
            .filter(|_| line_due)
            .and_then(|st| line_for(s, st));
        say_now(line);
        return;
    };
    let deadline = started + time.unwrap_or(step.deadline());
    let now = s.now();
    let state = if step.asks_scope(state.as_ref().map(|st| Millis::from(st.scope_at)), now) {
        if step == CloudStep::Prompt {
            // A prompt's answer never waits for the server.
            let line = state
                .as_ref()
                .filter(|_| line_due)
                .and_then(|st| line_for(s, st));
            say_now(line);
        }
        match refresh(s, state.as_ref(), (started + SCOPE_WAIT).min(deadline)).await {
            Ok(fresh) => Some(fresh),
            Err(Stopped::NoKey) => {
                say_now(None);
                s.tell(NO_KEY);
                return;
            }
            // The server is out of reach: go on with what this sandbox knew.
            Err(Stopped::Later(_) | Stopped::Late) => state,
        }
    } else {
        state
    };
    let Some(mut state) = state else {
        say_now(None);
        return;
    };
    // At a start, the line names only files this sandbox has: it is made after the fetch, or,
    // when the fetch isn't through by `LINE_BY`, without them. Elsewhere it comes first.
    let fetch_first = line_due && step == CloudStep::Start;
    let bare = |state: &CloudState| {
        line_due
            .then(|| state.line(&rules::project::Found::default()))
            .flatten()
    };
    if !fetch_first {
        let line = line_due.then(|| line_for(s, &state)).flatten();
        say_now(line);
    }
    let Some(project) = state.project().cloned() else {
        say_now(None);
        return;
    };
    if s.keep(&state).is_err() {
        say_now(bare(&state));
        return;
    }
    if step.saves_plan() {
        s.save_plan(&project);
    }
    let push = step.sends_now(state.sent_at.map(Millis::from), now);
    let pull = step.pull();
    let mut passed = None;
    if fetch_first && pull {
        let by = (started + LINE_BY).min(deadline);
        let first = s.pass(&project, push, pull, false, step.last(), by).await;
        let line = match first {
            Ok(()) => line_for(s, &state),
            Err(_) => bare(&state),
        };
        say_now(line);
        // A fetch cut by `LINE_BY` goes on, from where it stopped, up to the step's deadline.
        if first != Err(Stopped::Late) || Instant::now() >= deadline {
            passed = Some(first);
        }
    } else if fetch_first {
        let line = line_for(s, &state);
        say_now(line);
    }
    if (push || pull) && passed.is_none() {
        passed = Some(
            s.pass(&project, push, pull, false, step.last(), deadline)
                .await,
        );
    }
    match passed {
        Some(Err(Stopped::NoKey)) => {
            s.tell(NO_KEY);
            return;
        }
        Some(Ok(())) if push => {
            state.sent_at = Some(now.into());
            s.save(&state);
        }
        _ => {}
    }
    if pull {
        let sources: Vec<ProjectRef> = state
            .shortcuts()
            .into_iter()
            .map(|(p, _)| p.clone())
            .collect();
        for source in sources {
            if Instant::now() >= deadline {
                break;
            }
            if s.pass(&source, false, true, true, false, deadline).await == Err(Stopped::NoKey) {
                s.tell(NO_KEY);
                return;
            }
        }
        s.tidy(&state);
    }
}

/// Asks for the key's scope, makes the repository's first project if it has none, hides the
/// files from git, and keeps it all in the state file.
async fn refresh<S: Sandbox>(
    s: &mut S,
    old: Option<&CloudState>,
    deadline: Instant,
) -> Result<CloudState, Stopped> {
    let wait = deadline.saturating_duration_since(Instant::now());
    let scope = match tokio::time::timeout(wait, s.scope()).await {
        Err(_) => return Err(Stopped::Later("no answer in time".into())),
        Ok(Reply::Done { answer, .. }) => answer.view,
        Ok(Reply::SignedOut) => return Err(Stopped::NoKey),
        Ok(other) => return Err(Stopped::Later(format!("{other:?}"))),
    };
    let mut scope = scope;
    if scope.project.is_none() {
        // The id is made here; a retry after a lost answer sends a new one, and the server
        // answers with the project the first one made (`attached_now: false`).
        let set = RepositoryProjectSet {
            project: api::ProjectId::new(uuid::Uuid::new_v4().to_string()),
            name: Some(rules::project::name_from(&scope.repository_name)),
            seen: None,
        };
        let wait = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(wait, s.attach(&scope, &set)).await {
            Ok(Reply::Done { answer, .. }) => {
                let p = answer.view.project;
                scope.project = Some(ProjectRef {
                    id: p.id,
                    name: p.name,
                });
                scope.shortcuts = answer.view.shortcuts;
            }
            Ok(Reply::SignedOut) => return Err(Stopped::NoKey),
            Err(_) => return Err(Stopped::Later("no answer in time".into())),
            Ok(other) => return Err(Stopped::Later(format!("{other:?}"))),
        }
    }
    let place = s.hide();
    let state = CloudState {
        scope,
        place,
        scope_at: s.now().into(),
        sent_at: old.and_then(|o| o.sent_at),
    };
    s.save(&state);
    Ok(state)
}

/// The list beside the project folders (plan 07, 6.3): the agent's search tools may skip what
/// git ignores, so this names every file. It sits outside every project folder, so it is never
/// synced.
pub const README: &str = "README.md";

/// The files of one project folder, as `(path, size, modified)`, sorted by path. Links are
/// never followed; ignored names and the marker are left out.
pub fn files_below(folder: &Path) -> Vec<(String, u64, Option<Millis>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, u64, Option<Millis>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let Ok(rel) = path.strip_prefix(base) else {
                continue;
            };
            let rel: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            let rel = rel.join("/");
            if rules::project_file::ignored(&rel) {
                continue;
            }
            if meta.is_dir() {
                walk(base, &path, out);
            } else if meta.is_file() {
                let at = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| Millis(d.as_millis() as i64));
                out.push((rel, meta.len(), at));
            }
        }
    }
    let mut out = Vec::new();
    walk(folder, folder, &mut out);
    out.sort();
    out
}

/// The text of [`README`] for `state`.
pub fn readme_text(state: &CloudState) -> String {
    fn size(n: u64) -> String {
        if n < 1024 {
            format!("{n} B")
        } else {
            format!("{:.1} KiB", n as f64 / 1024.0)
        }
    }
    let mut out = String::from(
        "# Project files\n\n\
         Not in git. Plans, documents and scripts of this repository's project, and files other \
         projects show it read only. Sent to the team when each turn ends. This list is written \
         again after each fetch: edit the files, not the list.\n",
    );
    let mut places: Vec<(&str, &str, bool)> = Vec::new();
    if let Some(p) = state.project() {
        places.push((&p.name, "", false));
    }
    for (source, prefix) in state.shortcuts() {
        places.push((&source.name, prefix, true));
    }
    for (name, prefix, read_only) in places {
        let folder = state.place.folder(name);
        out.push_str(&format!(
            "\n## {name}{}\n\n",
            if read_only {
                format!(" (read only: {prefix})")
            } else {
                String::new()
            }
        ));
        let files: Vec<_> = files_below(&folder)
            .into_iter()
            .filter(|(path, ..)| !read_only || path.starts_with(prefix))
            .collect();
        if files.is_empty() {
            out.push_str("No files yet.\n");
            continue;
        }
        out.push_str("| File | Size | Changed (UTC) |\n|---|---|---|\n");
        for (path, n, at) in files {
            out.push_str(&format!(
                "| {name}/{path} | {} | {} |\n",
                size(n),
                at.map(rules::project_file::utc_minute).unwrap_or_default()
            ));
        }
    }
    out
}

/// Writes [`README`] beside the project folders, whole.
pub fn write_readme(state: &CloudState) -> std::io::Result<()> {
    let root = state.place.root();
    std::fs::create_dir_all(&root)?;
    platform::replace_file(&root.join(README), readme_text(state).as_bytes())
}

/// Marks every file below `folder` read-only (a shortcut's files, plan 07, 6.3). The marker is
/// left as it is.
pub fn read_only_below(folder: &Path) {
    for (path, ..) in files_below(folder) {
        let path = folder.join(path);
        if let Ok(meta) = std::fs::metadata(&path) {
            let mut perm = meta.permissions();
            if !perm.readonly() {
                perm.set_readonly(true);
                let _ = std::fs::set_permissions(&path, perm);
            }
        }
    }
}

/// Makes sure git never sees the project files beside the checkout `top`, and says where they
/// go (plan 07, 6.3):
///
/// 1. `info/exclude` gets [`EXCLUDE_LINE`], unless a line already says so. It is written whole,
///    under `lock`. `info/exclude` is never committed or pushed, and `.gitignore` isn't touched,
///    so the repository's history doesn't change. Tracked files under `.rondun/cloud/` stay
///    tracked: `info/exclude` only hides what git doesn't track.
/// 2. Git is asked: `git check-ignore -q .rondun/files/x` must succeed, and git must track
///    nothing under `.rondun/files/`.
/// 3. If either fails (no git, an unusual setup, a file someone committed there), the files go
///    to `outside` instead.
///
/// Safe to repeat. It never fails: the answer is always a place, and the safe one when in doubt.
pub fn hide_from_git(top: &Path, lock: &Path, outside: &Path) -> FilesPlace {
    let out = || FilesPlace::Outside {
        root: outside.to_path_buf(),
    };
    store::marks::mark("hide: start");
    let Ok(repo) = checkpoint::git::Repo::discover(top) else {
        store::marks::mark("git: discover failed");
        return out();
    };
    store::marks::mark("git: discover");
    let exclude = repo.common_dir.join("info").join("exclude");
    if add_exclude_line(&exclude, lock).is_err() {
        return out();
    }
    store::marks::mark("exclude file");
    let env = checkpoint::git::Env::default();
    let probe = format!("{FILES_DIR}/x");
    let ignored = repo
        .git(&env, &["check-ignore", "-q", "--", &probe])
        .is_ok();
    store::marks::mark("git: check-ignore");
    let tracked = repo
        .git(&env, &["ls-files", "-z", "--", FILES_DIR])
        .map(|o| !o.is_empty());
    store::marks::mark("git: ls-files");
    if ignored && matches!(tracked, Ok(false)) {
        // The caller's own spelling of the folder, which the agent sees (not git's, which
        // resolves links).
        FilesPlace::Beside {
            top: top.to_path_buf(),
        }
    } else {
        out()
    }
}

/// Adds [`EXCLUDE_LINE`] to the exclude file once, written whole under `lock`.
fn add_exclude_line(exclude: &Path, lock: &Path) -> std::io::Result<()> {
    if let Some(dir) = exclude.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if let Some(dir) = lock.parent() {
        std::fs::create_dir_all(dir)?;
    }
    platform::edit_file(exclude, lock, EXCLUDE_WAIT, |old| {
        let text = String::from_utf8_lossy(old.unwrap_or_default()).into_owned();
        if text.lines().any(|l| l.trim() == EXCLUDE_LINE) {
            return Ok::<_, std::io::Error>((None, ()));
        }
        let mut new = text;
        if !new.is_empty() && !new.ends_with('\n') {
            new.push('\n');
        }
        new.push_str("# rondun's project files and handover, never committed\n");
        new.push_str(EXCLUDE_LINE);
        new.push('\n');
        Ok((Some(new.into_bytes()), ()))
    })
}

// ---- The real sandbox ----

/// Where a checkout's [`CloudState`] is kept: one file per checkout, in `<data>/files/`.
pub fn state_path(folders: &platform::Folders, top: &Path) -> PathBuf {
    let key = super::blobs::sha256_hex(top.to_string_lossy().as_bytes());
    folders
        .data()
        .join("files")
        .join(format!("cloud-{}.json", &key[..16]))
}

/// The plan a turn's end saves: the session's store id and the plan's text, made when asked.
pub type PlanText<'a> = Box<dyn FnOnce(Millis) -> Option<(String, String)> + 'a>;

/// The sandbox as the hook and `rondun files pull|push` see it: the store, the team server
/// reached with the cloud key, and one checkout.
pub struct RealSandbox<'a> {
    pub store: &'a mut store::Store,
    pub folders: &'a platform::Folders,
    pub server: crate::net::Server,
    /// The checkout's top folder.
    pub top: PathBuf,
    /// The store's id of the checkout's repository.
    pub repository: String,
    /// The plan a turn's end saves, when the event names a conversation.
    pub plan: Option<PlanText<'a>>,
    /// The store's id of the work item the event's session holds.
    pub item: Option<String>,
    told: bool,
}

impl<'a> RealSandbox<'a> {
    pub fn new(
        store: &'a mut store::Store,
        folders: &'a platform::Folders,
        server: crate::net::Server,
        top: PathBuf,
        repository: String,
    ) -> RealSandbox<'a> {
        RealSandbox {
            store,
            folders,
            server,
            top,
            repository,
            plan: None,
            item: None,
            told: false,
        }
    }
}

impl Sandbox for RealSandbox<'_> {
    fn now(&self) -> Millis {
        crate::daemon::system_now()
    }

    async fn scope(&mut self) -> Reply<One<CloudKeyScope>> {
        self.server
            .route::<(), _>("cloud_key_scope", &[], None, None)
            .await
    }

    async fn attach(
        &mut self,
        scope: &CloudKeyScope,
        set: &RepositoryProjectSet,
    ) -> Reply<One<RepositoryProject>> {
        self.server
            .route(
                "repository_project_set",
                &[scope.team.as_str(), scope.repository.as_str()],
                None,
                Some(set),
            )
            .await
    }

    fn hide(&mut self) -> FilesPlace {
        hide_from_git(
            &self.top,
            &self.folders.locks().join("files-exclude.lock"),
            self.folders.projects(),
        )
    }

    fn load(&mut self) -> Option<CloudState> {
        let bytes = std::fs::read(state_path(self.folders, &self.top)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn save(&mut self, state: &CloudState) {
        let path = state_path(self.folders, &self.top);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(state) {
            let _ = platform::replace_file(&path, &bytes);
        }
    }

    fn keep(&mut self, state: &CloudState) -> Result<(), String> {
        let Some(project) = state.project() else {
            return Err("no project".into());
        };
        let folder = |name: &str| state.place.folder(name).to_string_lossy().into_owned();
        let now = self.now();
        self.store
            .keep_cloud_projects(
                &store::CloudProjects {
                    repository: &self.repository,
                    team: state.scope.team.as_str(),
                    project,
                    shortcuts: &state.scope.shortcuts,
                    folder: &folder,
                },
                now,
            )
            .map_err(|e| e.to_string())
    }

    async fn pass(
        &mut self,
        project: &ProjectRef,
        push: bool,
        pull: bool,
        read_only: bool,
        last: bool,
        deadline: Instant,
    ) -> Result<(), Stopped> {
        let options = super::PassOptions {
            deadline,
            record_deletes: false,
            push,
            pull,
            first: Some(PLANS_FIRST.to_owned()),
            read_only,
            last,
            sandbox: true,
            asked: None,
            progress: None,
            transfer_time: super::sync::TRANSFER_TIME,
        };
        let report = super::pass(
            self.store,
            self.folders,
            project.id.as_str(),
            Some(&self.server),
            &options,
        )
        .await;
        match report.stopped {
            Some(r) if r.code == rules::Code::SignedOut => Err(Stopped::NoKey),
            Some(r) => Err(Stopped::Later(r.message)),
            None if report.late => Err(Stopped::Late),
            None => Ok(()),
        }
    }

    fn save_plan(&mut self, _project: &ProjectRef) {
        let now = self.now();
        let Some((session, text)) = self.plan.take().and_then(|plan| plan(now)) else {
            return;
        };
        let _ = super::save_session_plan(self.store, self.folders, &session, &text, now);
    }

    fn found(&mut self, project: &ProjectRef) -> rules::project::Found {
        super::find::found_in_time(
            self.folders,
            project.id.as_str(),
            self.item.as_deref(),
            self.now(),
            super::find::FIND_WAIT,
        )
    }

    fn tidy(&mut self, state: &CloudState) {
        for (source, _) in state.shortcuts() {
            read_only_below(&state.place.folder(&source.name));
        }
        let _ = write_readme(state);
    }

    fn tell(&mut self, why: &str) {
        if !self.told {
            self.told = true;
            eprintln!("{why}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh git checkout with one commit, in a folder of its own.
    struct Checkout {
        dir: PathBuf,
    }

    impl Checkout {
        fn new(name: &str) -> Checkout {
            let dir = std::env::temp_dir().join(format!(
                "as-cloud-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(dir.join("top")).unwrap();
            let c = Checkout { dir };
            c.git(&["init", "-q"]);
            std::fs::create_dir_all(c.top().join(".rondun/cloud")).unwrap();
            std::fs::write(c.top().join(".rondun/cloud/hook.sh"), "#!/bin/sh\n").unwrap();
            std::fs::write(c.top().join("README.md"), "hi\n").unwrap();
            c.git(&["add", "-A"]);
            c.git(&["commit", "-q", "-m", "first"]);
            c
        }
        fn top(&self) -> PathBuf {
            self.dir.join("top")
        }
        fn lock(&self) -> PathBuf {
            self.dir.join("locks/exclude.lock")
        }
        fn outside(&self) -> PathBuf {
            self.dir.join("home/rondun/projects")
        }
        fn git(&self, args: &[&str]) -> String {
            let out = checkpoint::git::bare_command()
                .arg("-C")
                .arg(self.top())
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        }
        fn exclude(&self) -> String {
            std::fs::read_to_string(self.top().join(".git/info/exclude")).unwrap_or_default()
        }
    }

    impl Drop for Checkout {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A sandbox that records what it is asked to do.
    struct Fake {
        log: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
        now: Millis,
        state: Option<CloudState>,
        scope: Reply<One<CloudKeyScope>>,
        deadlines: Vec<Instant>,
        /// How many of the next passes stop at their deadline with work left.
        late: usize,
        found: rules::project::Found,
    }

    fn person() -> api::PersonRef {
        api::PersonRef {
            id: api::UserId::new("u1"),
            name: "ana".into(),
        }
    }

    fn project(id: &str, name: &str) -> ProjectRef {
        ProjectRef {
            id: api::ProjectId::new(id),
            name: name.into(),
        }
    }

    fn shortcut(status: ShortcutStatus) -> api::project::ShortcutView {
        api::project::ShortcutView {
            id: api::ShortcutId::new("sc1"),
            repository: api::RepositoryId::new("r1"),
            source: project("p2", "brand"),
            prefix: "design/".into(),
            status: api::OpenWord::Known(status),
            created_by: Some(person()),
            created_at: api::Time(0),
            actions: vec![],
        }
    }

    fn scope_of(project_: Option<ProjectRef>) -> CloudKeyScope {
        CloudKeyScope {
            team: api::TeamId::new("t1"),
            repository: api::RepositoryId::new("r1"),
            repository_name: "Shop".into(),
            person: person(),
            project: project_,
            shortcuts: vec![
                shortcut(ShortcutStatus::Active),
                shortcut(ShortcutStatus::Lapsed),
            ],
        }
    }

    fn done<T>(view: T) -> Reply<One<T>> {
        Reply::Done {
            status: 200,
            answer: One {
                server_time: api::Time(0),
                view,
            },
        }
    }

    fn top() -> PathBuf {
        PathBuf::from("/w/shop")
    }

    impl Fake {
        fn new(state: Option<CloudState>, scope: Reply<One<CloudKeyScope>>) -> Fake {
            Fake {
                log: Default::default(),
                now: Millis(100 * 60_000),
                state,
                scope,
                deadlines: vec![],
                late: 0,
                found: rules::project::Found::default(),
            }
        }
        fn note(&self, s: impl Into<String>) {
            self.log.borrow_mut().push(s.into());
        }
        fn log(&self) -> Vec<String> {
            self.log.borrow().clone()
        }
        fn started(scope_at: Millis, sent_at: Option<Millis>) -> CloudState {
            CloudState {
                scope: scope_of(Some(project("p1", "shop"))),
                place: FilesPlace::Beside { top: top() },
                scope_at: scope_at.into(),
                sent_at: sent_at.map(Into::into),
            }
        }
    }

    impl Sandbox for Fake {
        fn now(&self) -> Millis {
            self.now
        }
        async fn scope(&mut self) -> Reply<One<CloudKeyScope>> {
            self.note("scope");
            self.scope.clone()
        }
        async fn attach(
            &mut self,
            scope: &CloudKeyScope,
            set: &RepositoryProjectSet,
        ) -> Reply<One<RepositoryProject>> {
            self.note(format!("attach {}", set.name.clone().unwrap_or_default()));
            assert_eq!(set.seen, None, "a sandbox never moves a repository");
            done(RepositoryProject {
                project: api::project::ProjectView {
                    id: api::ProjectId::new("p1"),
                    team: scope.team.clone(),
                    name: set.name.clone().unwrap(),
                    state: api::OpenWord::Known(rules::project::ProjectState::Active),
                    repositories: vec![],
                    seq: 0,
                    live_files: 0,
                    stored_bytes: 0,
                    max_files: 0,
                    max_bytes: 0,
                    open_conflicts: 0,
                    created_at: api::Time(0),
                    actions: vec![],
                    bucket: None,
                },
                shortcuts: scope.shortcuts.clone(),
                attached_now: true,
            })
        }
        fn hide(&mut self) -> FilesPlace {
            self.note("hide");
            FilesPlace::Beside { top: top() }
        }
        fn load(&mut self) -> Option<CloudState> {
            self.state.clone()
        }
        fn save(&mut self, state: &CloudState) {
            self.note(format!("save sent_at={:?}", state.sent_at.map(|m| m.0)));
            self.state = Some(state.clone());
        }
        fn keep(&mut self, _: &CloudState) -> Result<(), String> {
            self.note("keep");
            Ok(())
        }
        async fn pass(
            &mut self,
            project: &ProjectRef,
            push: bool,
            pull: bool,
            read_only: bool,
            _last: bool,
            deadline: Instant,
        ) -> Result<(), Stopped> {
            self.note(format!(
                "pass {} push={push} pull={pull} read_only={read_only}",
                project.name
            ));
            self.deadlines.push(deadline);
            if self.late > 0 {
                self.late -= 1;
                return Err(Stopped::Late);
            }
            Ok(())
        }
        fn save_plan(&mut self, project: &ProjectRef) {
            self.note(format!("plan {}", project.name));
        }
        fn tidy(&mut self, _: &CloudState) {
            self.note("tidy");
        }
        fn tell(&mut self, why: &str) {
            self.note(format!("tell {why}"));
        }
        fn found(&mut self, project: &ProjectRef) -> rules::project::Found {
            self.note(format!("found {}", project.name));
            self.found.clone()
        }
    }

    /// Runs one event; the answer's line is logged where it was given.
    async fn run(f: &mut Fake, event: HookEvent, line_due: bool) -> Option<String> {
        let log = f.log.clone();
        let said = std::rc::Rc::new(std::cell::RefCell::new(None));
        let s2 = said.clone();
        at_event(f, event, Instant::now(), line_due, move |line| {
            log.borrow_mut().push("say".into());
            *s2.borrow_mut() = Some(line);
        })
        .await;
        said.borrow_mut().take().expect("the answer was given")
    }

    #[tokio::test]
    async fn a_start_asks_the_scope_makes_the_project_fetches_then_answers() {
        let mut f = Fake::new(None, done(scope_of(None)));
        let started = Instant::now();
        let line = run(&mut f, HookEvent::Start, true).await.unwrap();
        // The line names only files this sandbox has: it is made after the fetch.
        assert_eq!(
            f.log(),
            [
                "scope",
                "attach shop",
                "hide",
                "save sent_at=None",
                "keep",
                "pass shop push=false pull=true read_only=false",
                "found shop",
                "say",
                "pass brand push=false pull=true read_only=true",
                "tidy",
            ]
        );
        // The fetch before the answer ends by `LINE_BY`; the shortcut's, by the step's deadline.
        assert!(f.deadlines[0] <= started + LINE_BY + Duration::from_secs(1));
        assert!(f.deadlines[0] >= started + LINE_BY);
        assert!(f.deadlines[1] >= started + CloudStep::Start.deadline());
        assert!(
            line.starts_with("Project files (not in git): .rondun/files/shop/"),
            "{line}"
        );
        assert!(line.contains("(list: .rondun/files/README.md)"), "{line}");
        // Only the active shortcut is a place to read.
        assert!(
            line.ends_with("Read only, from other projects: .rondun/files/brand/design/"),
            "{line}"
        );
        assert_eq!(f.state.as_ref().unwrap().project().unwrap().name, "shop");
    }

    #[tokio::test]
    async fn no_key_means_no_files_and_one_line_on_standard_error() {
        let mut f = Fake::new(None, Reply::SignedOut);
        assert_eq!(run(&mut f, HookEvent::Start, true).await, None);
        assert_eq!(f.log(), ["scope", "say", &format!("tell {NO_KEY}")]);
        assert!(f.state.is_none());
        // A server that doesn't answer: no files, no line, nothing said on standard error.
        let mut f = Fake::new(None, Reply::NoAnswer("down".into()));
        assert_eq!(run(&mut f, HookEvent::Start, true).await, None);
        assert_eq!(f.log(), ["scope", "say"]);
    }

    #[tokio::test]
    async fn the_first_prompt_of_a_sandbox_with_no_scope_is_its_start() {
        let mut f = Fake::new(None, done(scope_of(Some(project("p1", "shop")))));
        // Grok Build's first prompt carries no text: no line, but the files are fetched.
        assert_eq!(run(&mut f, HookEvent::Prompt, false).await, None);
        assert!(
            f.log()
                .contains(&"pass shop push=false pull=true read_only=false".to_string())
        );
        // The next prompt is a prompt: it sends and fetches, and its answer never waits for the
        // server.
        f.log.borrow_mut().clear();
        run(&mut f, HookEvent::Prompt, false).await;
        assert_eq!(
            f.log(),
            [
                "say",
                "keep",
                "pass shop push=true pull=true read_only=false",
                "save sent_at=Some(6000000)",
                "pass brand push=false pull=true read_only=true",
                "tidy",
            ]
        );
    }

    #[tokio::test]
    async fn a_prompt_answers_before_it_asks_for_an_old_scope() {
        let mut f = Fake::new(
            Some(Fake::started(Millis(0), None)),
            done(scope_of(Some(project("p1", "shop")))),
        );
        let line = run(&mut f, HookEvent::Prompt, true).await;
        assert!(line.is_some());
        assert_eq!(f.log()[..4], ["found shop", "say", "scope", "hide"]);
    }

    #[tokio::test]
    async fn a_turn_end_saves_the_plan_then_sends_and_fetches_nothing() {
        let now = Millis(100 * 60_000);
        let mut f = Fake::new(Some(Fake::started(now, Some(now))), Reply::SignedOut);
        assert_eq!(run(&mut f, HookEvent::TurnDone, false).await, None);
        assert_eq!(
            f.log(),
            [
                "say",
                "keep",
                "plan shop",
                "pass shop push=true pull=false read_only=false",
                &format!("save sent_at=Some({})", now.0),
            ]
        );
    }

    #[tokio::test]
    async fn after_tools_sends_only_when_the_last_send_is_old() {
        let now = Millis(100 * 60_000);
        let mut f = Fake::new(
            Some(Fake::started(now, Some(Millis(now.0 - 60_000)))),
            Reply::SignedOut,
        );
        run(&mut f, HookEvent::AfterTools, false).await;
        assert_eq!(f.log(), ["say", "keep"]);
        let mut f = Fake::new(
            Some(Fake::started(now, Some(Millis(now.0 - SEND_EVERY.0)))),
            Reply::SignedOut,
        );
        run(&mut f, HookEvent::AfterTools, false).await;
        assert!(
            f.log()
                .contains(&"pass shop push=true pull=false read_only=false".to_string())
        );
        // Before an edit: nothing at all.
        let mut f = Fake::new(Some(Fake::started(now, None)), Reply::SignedOut);
        run(&mut f, HookEvent::BeforeEdit, false).await;
        assert_eq!(f.log(), ["say"]);
    }

    #[tokio::test]
    async fn each_pass_gets_the_steps_deadline_and_nothing_starts_after_it() {
        let now = Millis(100 * 60_000);
        let mut f = Fake::new(Some(Fake::started(now, None)), Reply::SignedOut);
        // The hook started long enough ago that the prompt's time is up once the first pass
        // returns.
        let started = Instant::now() - CloudStep::Prompt.deadline();
        at_event(&mut f, HookEvent::Prompt, started, false, |_| {}).await;
        assert_eq!(f.deadlines, [started + CloudStep::Prompt.deadline()]);
        // The shortcut's pass didn't start; README and read-only marks are still written.
        assert!(
            !f.log().iter().any(|l| l.starts_with("pass brand")),
            "{:?}",
            f.log()
        );
    }

    #[test]
    fn every_hook_event_has_its_step_and_each_step_fits_the_tools_time() {
        use rules::ClosedList as _;
        for &e in HookEvent::ALL {
            let step = CloudStep::of(e, true);
            assert_eq!(step.is_none(), e == HookEvent::BeforeEdit, "{e:?}");
        }
        // Grok Build and Cursor send no start in the cloud: their first prompt is the start.
        assert_eq!(
            CloudStep::of(HookEvent::Prompt, false),
            Some(CloudStep::Start)
        );
        assert_eq!(
            CloudStep::of(HookEvent::Prompt, true),
            Some(CloudStep::Prompt)
        );
        assert_eq!(
            CloudStep::of(HookEvent::TurnFailed, true),
            Some(CloudStep::TurnEnd)
        );
        // The shortest time a tool gives these hooks, in seconds (settings_writer::cloud).
        for (step, tool_gives) in [
            (CloudStep::Start, 30),
            (CloudStep::Prompt, 30),
            (CloudStep::AfterTools, 5),
            (CloudStep::TurnEnd, 20),
            (CloudStep::End, 5),
        ] {
            assert!(step.deadline() + Duration::from_secs(2) <= Duration::from_secs(tool_gives));
        }
        assert!(!CloudStep::Start.push() && CloudStep::Start.pull());
        assert!(CloudStep::TurnEnd.push() && !CloudStep::TurnEnd.pull());
        assert!(CloudStep::TurnEnd.saves_plan() && !CloudStep::End.saves_plan());
    }

    #[test]
    fn after_tools_sends_only_when_the_last_send_is_ten_minutes_old() {
        let now = Millis(10_000_000);
        let s = CloudStep::AfterTools;
        assert!(s.sends_now(None, now));
        assert!(!s.sends_now(Some(Millis(now.0 - SEND_EVERY.0 + 1)), now));
        assert!(s.sends_now(Some(Millis(now.0 - SEND_EVERY.0)), now));
        assert!(CloudStep::TurnEnd.sends_now(Some(now), now));
        assert!(!CloudStep::Start.sends_now(None, now));
        // The scope: always at the start, at a prompt once it is old, never otherwise.
        assert!(CloudStep::Start.asks_scope(Some(now), now));
        assert!(!CloudStep::Prompt.asks_scope(Some(Millis(now.0 - 1)), now));
        assert!(CloudStep::Prompt.asks_scope(Some(Millis(now.0 - SCOPE_EVERY.0)), now));
        assert!(!CloudStep::TurnEnd.asks_scope(None, now));
    }

    #[test]
    fn the_list_names_every_file_and_the_shortcuts_files_are_read_only() {
        let c = Checkout::new("readme");
        let mut state = Fake::started(Millis(0), None);
        state.place = hide_from_git(&c.top(), &c.lock(), &c.outside());
        assert_eq!(state.place, FilesPlace::Beside { top: c.top() });
        let shop = state.place.folder("shop");
        let brand = state.place.folder("brand");
        std::fs::create_dir_all(shop.join("personal/plans")).unwrap();
        std::fs::write(shop.join("personal/plans/p.md"), "plan").unwrap();
        std::fs::write(shop.join(rules::project_file::MARKER), "{}").unwrap();
        std::fs::write(shop.join(".DS_Store"), "x").unwrap();
        std::fs::create_dir_all(brand.join("design")).unwrap();
        std::fs::write(brand.join("design/logo.md"), "logo").unwrap();
        write_readme(&state).unwrap();
        let text = std::fs::read_to_string(state.place.root().join(README)).unwrap();
        assert!(
            text.contains("| shop/personal/plans/p.md | 4 B |"),
            "{text}"
        );
        assert!(text.contains("## brand (read only: design/)"), "{text}");
        assert!(text.contains("| brand/design/logo.md | 4 B |"), "{text}");
        assert!(!text.contains(rules::project_file::MARKER), "{text}");
        assert!(!text.contains("DS_Store"), "{text}");
        read_only_below(&brand);
        let perm = std::fs::metadata(brand.join("design/logo.md"))
            .unwrap()
            .permissions();
        assert!(perm.readonly());
        // Still nothing for git to see.
        assert_eq!(
            c.git(&["status", "--porcelain", "--untracked-files=all"]),
            ""
        );
        // The test folder must be removable.
        let mut perm = perm;
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(brand.join("design/logo.md"), perm).unwrap();
    }

    #[test]
    fn files_beside_the_checkout_never_show_in_git_status() {
        let c = Checkout::new("beside");
        let place = hide_from_git(&c.top(), &c.lock(), &c.outside());
        assert_eq!(place, FilesPlace::Beside { top: c.top() });
        let folder = place.folder("shop");
        std::fs::create_dir_all(folder.join("personal/plans")).unwrap();
        std::fs::write(folder.join("personal/plans/p.md"), "plan").unwrap();
        std::fs::write(folder.join("notes.md"), "n").unwrap();
        std::fs::write(place.root().join("README.md"), "list").unwrap();
        assert_eq!(
            c.git(&["status", "--porcelain", "--untracked-files=all"]),
            ""
        );
        // The committed cloud files stay tracked.
        assert!(c.git(&["ls-files"]).contains(".rondun/cloud/hook.sh"));
        assert_eq!(place.shown("shop"), ".rondun/files/shop/");
        // Again: the line is there once.
        let before = c.exclude();
        assert_eq!(
            hide_from_git(&c.top(), &c.lock(), &c.outside()),
            FilesPlace::Beside { top: c.top() }
        );
        assert_eq!(c.exclude(), before);
        assert_eq!(
            before.lines().filter(|l| l.trim() == EXCLUDE_LINE).count(),
            1
        );
    }

    #[test]
    fn a_line_the_handover_wrote_is_not_written_again() {
        let c = Checkout::new("handover");
        let file = c.top().join(".git/info/exclude");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "*.log\n# rondun's handover\n/.rondun/\n").unwrap();
        hide_from_git(&c.top(), &c.lock(), &c.outside());
        assert_eq!(c.exclude(), "*.log\n# rondun's handover\n/.rondun/\n");
    }

    #[test]
    fn when_git_would_not_ignore_them_the_files_go_outside_the_checkout() {
        // A `.gitignore` that brings the folder back: git would show the files.
        let c = Checkout::new("unignored");
        std::fs::write(c.top().join(".gitignore"), "!/.rondun/\n!/.rondun/**\n").unwrap();
        c.git(&["add", ".gitignore"]);
        c.git(&["commit", "-q", "-m", "unignore"]);
        let place = hide_from_git(&c.top(), &c.lock(), &c.outside());
        assert_eq!(place, FilesPlace::Outside { root: c.outside() });
        assert!(
            place
                .shown("shop")
                .starts_with(&*c.outside().to_string_lossy())
        );
        assert!(
            place
                .shown("shop")
                .ends_with(&format!("shop{}", std::path::MAIN_SEPARATOR))
        );

        // A file someone committed under the folder: writing beside it would change it.
        let c = Checkout::new("tracked");
        std::fs::create_dir_all(c.top().join(".rondun/files/shop")).unwrap();
        std::fs::write(c.top().join(".rondun/files/shop/a.md"), "a").unwrap();
        c.git(&["add", "-A"]);
        c.git(&["commit", "-q", "-m", "oops"]);
        assert_eq!(
            hide_from_git(&c.top(), &c.lock(), &c.outside()),
            FilesPlace::Outside { root: c.outside() }
        );

        // No repository at all.
        let dir = std::env::temp_dir().join(format!("as-cloud-nogit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let place = hide_from_git(&dir, &dir.join("l.lock"), &dir.join("out"));
        assert_eq!(
            place,
            FilesPlace::Outside {
                root: dir.join("out")
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_sandboxs_line_names_the_plan_of_the_sessions_item() {
        let mut f = Fake::new(None, done(scope_of(None)));
        f.found = rules::project::Found {
            item: Some("#42".into()),
            plan: Some("personal/plans/2026-12-13-42-add-csv-export.md".into()),
            mentions: vec![],
            recent: vec!["notes/rollout.md".into()],
        };
        let line = run(&mut f, HookEvent::Start, true).await.unwrap();
        assert!(line.contains(
            "\nA plan for #42 exists: personal/plans/2026-12-13-42-add-csv-export.md. Read it before you plan.\n"
        ), "{line}");
        assert!(
            line.ends_with("\nChanged lately: notes/rollout.md"),
            "{line}"
        );
        // No line due: nothing is looked for.
        let mut g = Fake::new(f.state.clone(), done(scope_of(None)));
        assert_eq!(run(&mut g, HookEvent::AfterTools, false).await, None);
        assert!(
            !g.log().iter().any(|l| l.starts_with("found")),
            "{:?}",
            g.log()
        );
    }

    #[tokio::test]
    async fn a_start_whose_fetch_runs_late_answers_without_what_it_found_and_fetches_on() {
        let mut f = Fake::new(None, done(scope_of(None)));
        f.late = 1;
        f.found = rules::project::Found {
            item: Some("#42".into()),
            plan: Some("personal/plans/2026-12-13-42-add-csv-export.md".into()),
            mentions: vec![],
            recent: vec!["notes/rollout.md".into()],
        };
        let started = Instant::now();
        let line = run(&mut f, HookEvent::Start, true).await.unwrap();
        assert_eq!(
            f.log(),
            [
                "scope",
                "attach shop",
                "hide",
                "save sent_at=None",
                "keep",
                "pass shop push=false pull=true read_only=false",
                "say",
                "pass shop push=false pull=true read_only=false",
                "pass brand push=false pull=true read_only=true",
                "tidy",
            ]
        );
        assert!(line.starts_with("Project files (not in git): "), "{line}");
        assert!(!line.contains("A plan for"), "{line}");
        assert!(!line.contains("Changed lately"), "{line}");
        // The fetch goes on after the answer, up to the step's own deadline.
        assert!(f.deadlines[1] >= started + CloudStep::Start.deadline());
        // No key at the fetch: the line without what it found, then the one line on stderr.
        let mut g = Fake::new(f.state.clone(), done(scope_of(Some(project("p1", "shop")))));
        g.late = 0;
        g.found = f.found.clone();
        let mut h = NoKeyAtPass(g);
        let line = {
            let said = std::rc::Rc::new(std::cell::RefCell::new(None));
            let s2 = said.clone();
            at_event(&mut h, HookEvent::Start, Instant::now(), true, move |l| {
                *s2.borrow_mut() = Some(l);
            })
            .await;
            said.borrow_mut().take().expect("the answer was given")
        };
        let line = line.unwrap();
        assert!(!line.contains("A plan for"), "{line}");
        assert_eq!(h.0.log().last().unwrap(), &format!("tell {NO_KEY}"));
    }

    /// A sandbox whose key stops working between the scope and the fetch.
    struct NoKeyAtPass(Fake);

    impl Sandbox for NoKeyAtPass {
        fn now(&self) -> Millis {
            self.0.now()
        }
        async fn scope(&mut self) -> Reply<One<CloudKeyScope>> {
            self.0.scope().await
        }
        async fn attach(
            &mut self,
            scope: &CloudKeyScope,
            set: &RepositoryProjectSet,
        ) -> Reply<One<RepositoryProject>> {
            self.0.attach(scope, set).await
        }
        fn hide(&mut self) -> FilesPlace {
            self.0.hide()
        }
        fn load(&mut self) -> Option<CloudState> {
            self.0.load()
        }
        fn save(&mut self, state: &CloudState) {
            self.0.save(state)
        }
        fn keep(&mut self, state: &CloudState) -> Result<(), String> {
            self.0.keep(state)
        }
        async fn pass(
            &mut self,
            _: &ProjectRef,
            _: bool,
            _: bool,
            _: bool,
            _: bool,
            _: Instant,
        ) -> Result<(), Stopped> {
            Err(Stopped::NoKey)
        }
        fn save_plan(&mut self, project: &ProjectRef) {
            self.0.save_plan(project)
        }
        fn tidy(&mut self, state: &CloudState) {
            self.0.tidy(state)
        }
        fn tell(&mut self, why: &str) {
            self.0.tell(why)
        }
        fn found(&mut self, project: &ProjectRef) -> rules::project::Found {
            self.0.found(project)
        }
    }
}
