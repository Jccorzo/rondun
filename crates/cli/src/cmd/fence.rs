//! Check a launch from inside the same kernel profile the tool will use.
use super::Exit;
use FenceRefusal::{ProbeFailed, ToolMissing};
use checkpoint::launch;
use local_core::{daemon::system_now, stored::StoreLocal};
use platform::{
    CoreAddress, Folders, Os,
    fence::{FenceSpec, wrap},
    socket::CoreListener,
};
use rules::{
    ClosedList, Millis,
    fence::{self, FenceRefusal},
    launch::LaunchMove,
    session::Agent,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use store::{Store, probes::Probe};

#[derive(clap::Subcommand)]
pub enum Command {
    /// Check which tools can run in a fence.
    #[command(subcommand)]
    Fence(Action),
}
#[derive(clap::Subcommand)]
pub enum Action {
    /// Run an isolated access check.
    Probe {
        #[arg(long)]
        tool: Option<String>,
    },
    #[command(hide = true)]
    TryRead {
        socket: PathBuf,
        core: PathBuf,
        work: PathBuf,
        denied: Vec<PathBuf>,
    },
}

fn try_read(socket: PathBuf, core: PathBuf, work: PathBuf, denied: Vec<PathBuf>) -> bool {
    let connect = |p| platform::socket::connect_blocking(&CoreAddress::Socket(p)).is_ok();
    if denied.is_empty()
        || denied.iter().any(|p| fs::File::open(p).is_ok())
        || connect(core)
        || !connect(socket)
    {
        return false;
    }
    let test = work.join(format!(".rondun-check-{}", store::new_id()));
    fs::File::create_new(&test).is_ok() && fs::remove_file(test).is_ok()
}

pub fn run(Command::Fence(action): Command) -> Exit {
    match action {
        Action::TryRead {
            socket,
            core,
            work,
            denied,
        } => {
            if try_read(socket, core, work, denied) {
                Exit::Done
            } else {
                Exit::Unexpected
            }
        }
        Action::Probe { tool } => {
            let selected = match tool {
                None => None,
                Some(t) => match settings_writer::agent_named(&t) {
                    Some(a) => Some(a),
                    None => {
                        eprintln!("Unknown tool {t}.");
                        return Exit::WrongUse;
                    }
                },
            };
            let Ok(folders) = Folders::from_env() else {
                return Exit::Unexpected;
            };
            if folders.create().is_err() {
                return Exit::Unexpected;
            }
            let Ok(mut db) = Store::open(&folders.data().join(store::FILE_NAME)) else {
                return Exit::Unexpected;
            };
            let mut exit = Exit::Done;
            let mut any = false;
            for &agent in Agent::ALL {
                if selected.is_some_and(|a| a != agent)
                    || (selected.is_none() && executable(agent).is_none())
                {
                    continue;
                }
                any = true;
                match check(&mut db, &folders, agent, None, true) {
                    Ok(c) => print_result(agent, Ok(c.checked_at)),
                    Err(r) => {
                        print_result(agent, Err(r));
                        exit = Exit::WrongUse;
                    }
                }
            }
            if !any {
                println!("No installed tools found.");
            }
            exit
        }
    }
}

fn print_result(agent: Agent, result: Result<Millis, FenceRefusal>) {
    match result {
        Ok(t) => {
            let minute = (t.0.div_euclid(60000)
                + i64::from(platform::utc_offset_minutes(t.0).unwrap_or(0)))
            .rem_euclid(1440);
            println!(
                "{}: fenced (checked {:02}:{:02})",
                agent.label(),
                minute / 60,
                minute % 60
            );
        }
        Err(r) => println!("{}: not fenced: {}", agent.label(), r.message(agent, None)),
    }
}

pub fn doctor(folders: &Folders) {
    let Ok(mut db) = Store::open(&folders.data().join(store::FILE_NAME)) else {
        return;
    };
    for &agent in Agent::ALL {
        if executable(agent).is_some() {
            let now = system_now();
            let result = db
                .probe(agent, now)
                .ok()
                .flatten()
                .ok_or(FenceRefusal::ProbeRequired)
                .and_then(|p| {
                    if p.system != platform::fence::system_build() {
                        return Err(FenceRefusal::ProbeRequired);
                    }
                    fence::support(
                        agent,
                        p.as_result().os,
                        Some(&p.version),
                        true,
                        Some(p.as_result()),
                        now,
                    )
                    .map(|_| p.checked_at)
                });
            print_result(agent, result);
        }
    }
}

fn executable(agent: Agent) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(launch::program(agent)))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && platform::is_executable(&m) == Some(true))
        })
}

/// Only remove files created by this invocation.
struct Scratch {
    dir: PathBuf,
    socket: PathBuf,
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_dir_all(&self.dir);
    }
}
struct Checked {
    id: String,
    spec: FenceSpec,
    listener: CoreListener,
    checked_at: Millis,
    _scratch: Scratch,
    _runtime: tokio::runtime::Runtime,
}

fn completed(mut command: Process) -> Result<String, FenceRefusal> {
    use std::io::Read;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ProbeFailed)?;
    let start = Instant::now();
    loop {
        match child.try_wait().map_err(|_| ProbeFailed)? {
            Some(status) if status.success() => break,
            Some(_) => return Err(ProbeFailed),
            None if start.elapsed() < Duration::from_secs(6) => {
                std::thread::sleep(Duration::from_millis(15))
            }
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ProbeFailed);
            }
        }
    }
    let mut out = String::new();
    child
        .stdout
        .take()
        .ok_or(ProbeFailed)?
        .take(1024)
        .read_to_string(&mut out)
        .map_err(|_| ProbeFailed)?;
    Ok(out)
}

fn check(
    db: &mut Store,
    folders: &Folders,
    agent: Agent,
    repo: Option<&checkpoint::git::Repo>,
    force: bool,
) -> Result<Checked, FenceRefusal> {
    let mut p = Probe {
        agent,
        version: String::new(),
        system: platform::fence::system_build(),
        checked_at: system_now(),
        result: Ok(()),
    };
    let prev = db.probe(agent, p.checked_at).map_err(|_| ProbeFailed)?;
    let tested = prepare(folders, repo, &mut p, prev.as_ref(), force);
    if let Err(reason) = &tested {
        p.result = Err(*reason);
    }
    if force || tested.is_err() || tested.as_ref().is_ok_and(|c| c.checked_at == p.checked_at) {
        db.record_probe(&p).map_err(|_| ProbeFailed)?;
    }
    tested
}

fn prepare(
    folders: &Folders,
    repo: Option<&checkpoint::git::Repo>,
    p: &mut Probe,
    prev: Option<&Probe>,
    force: bool,
) -> Result<Checked, FenceRefusal> {
    if folders.os() == Os::Windows {
        return Err(FenceRefusal::Windows);
    }
    let agent = p.agent;
    let binary = executable(agent).ok_or(ToolMissing)?;
    let home = platform::Vars::from_process()
        .map_err(|_| ProbeFailed)?
        .home
        .ok_or(ProbeFailed)?;
    let id = store::new_id();
    let dir = std::env::temp_dir().join(format!("rondun-{id}"));
    fs::create_dir(&dir).map_err(|_| ProbeFailed)?;
    let socket = local_core::fence::address(folders, &id);
    let mut scratch = Scratch {
        dir: dir.clone(),
        socket: PathBuf::new(),
    };
    platform::make_private_dir(&dir).map_err(|_| ProbeFailed)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|_| ProbeFailed)?;
    let listener = {
        let _entered = runtime.enter();
        CoreListener::bind_new(&socket).map_err(|_| ProbeFailed)?
    };
    scratch.socket = socket.clone();
    let worktree = repo.map(|r| r.top.clone()).unwrap_or_else(|| dir.clone());
    let git_common_dir = repo
        .map(|r| r.common_dir.clone())
        .unwrap_or_else(|| dir.clone());
    let me = std::env::current_exe().map_err(|_| ProbeFailed)?;
    let mut spec = FenceSpec {
        home,
        worktree,
        git_common_dir,
        tmpdir: dir,
        allow_rw: vec![],
        allow_ro: vec![],
        deny: vec![],
        socket,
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
                .any(|p| file.starts_with(p))
        {
            spec.allow_ro.push(file);
        }
    }
    let mut version = Process::new(binary);
    version.arg("--version");
    p.version = completed(wrap(&spec, version)?)?
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    if p.version.is_empty() || p.version.len() > 256 || p.version.chars().any(char::is_control) {
        p.version.clear();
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
    let mut checked_at = p.checked_at;
    if repo.is_none()
        && !force
        && cached.is_ok()
        && let Some(old) = prev
    {
        checked_at = old.checked_at;
    } else {
        let CoreAddress::Socket(core) = folders.core_address() else {
            return Err(FenceRefusal::Windows);
        };
        let mut command = Process::new(me);
        command
            .args(["fence", "try-read"])
            .arg(&spec.socket)
            .arg(core)
            .arg(&spec.worktree)
            .args(&spec.deny);
        completed(wrap(&spec, command)?)?;
        fence::support(
            agent,
            os,
            Some(&p.version),
            true,
            Some(p.as_result()),
            p.checked_at,
        )?;
    }
    Ok(Checked {
        id,
        spec,
        listener,
        checked_at,
        _scratch: scratch,
        _runtime: runtime,
    })
}

pub fn start(
    agent: Agent,
    folder: &Path,
    prompt: &str,
    takeover: &str,
    allowed: &[String],
) -> Result<(), FenceRefusal> {
    let folders = Folders::from_env().map_err(|_| ProbeFailed)?;
    folders.create().map_err(|_| ProbeFailed)?;
    let repo = checkpoint::git::Repo::discover(folder).map_err(|_| ProbeFailed)?;
    let mut db = Store::open(&folders.data().join(store::FILE_NAME)).map_err(|_| ProbeFailed)?;
    let c = check(&mut db, &folders, agent, Some(&repo), false)?;
    let command = launch::fenced(agent, &repo.top, prompt, takeover, allowed, &c.spec)?;
    db.prepare_launch(
        &c.id,
        takeover,
        agent,
        repo.top.to_str().ok_or(ProbeFailed)?,
        c.spec.socket.to_str().ok_or(ProbeFailed)?,
        system_now(),
    )
    .map_err(|_| ProbeFailed)?;
    let launch = db
        .move_launch(&c.id, LaunchMove::Start, system_now())
        .map_err(|_| ProbeFailed)?;
    let local = Arc::new(StoreLocal::new(db, system_now));
    let _entered = c._runtime.enter();
    local_core::fence::serve_bound(local.clone(), &folders, &launch, c.listener);
    if let Some(note) = command.note {
        println!("{note}");
    }
    // Execute the exact arguments in memory. A workspace edit cannot replace the script between the check and exec.
    let result = Process::new(command.program)
        .args(command.args)
        .env_clear()
        .envs(command.env)
        .current_dir(&repo.top)
        .status();
    local.with(|s, t| {
        let _ = s.move_launch(&c.id, LaunchMove::End, t);
    });
    result.map(|_| ()).map_err(|_| ProbeFailed)
}
