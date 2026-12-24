//! Starting a short process that outlives the hook that started it (plan 05, 9.1): the sender of
//! the outbox, for example. On macOS and Linux it gets a process group of its own; on Windows a
//! console without a window (so none flashes on every hook, nor for a program it starts itself),
//! its own group, and it leaves the hook's job object when the job allows it. It never holds the
//! hook's own output open.
//!
//! Adapted from hushrun's `crates/hushrun/src/detach.rs` (MIT, commit 827d2ba), which doesn't
//! detach on Windows at all.

use std::io;
use std::process::{Command, Stdio};

/// One running process, as the system reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent: u32,
    /// When it started, in the system's own unit: with `pid`, it names one process even after
    /// the id is reused.
    pub started: u64,
    /// The program's short name (`zsh`, `node`, `claude`).
    pub name: String,
    /// `None` on Windows, which has nothing like it.
    pub session: Option<SystemSession>,
}

/// Which session and group of the system a process is in. Each is named by the id of its first
/// process; 0 is one that can't be seen from here (outside of a container).
///
/// What a process starts is in its session and its group, unless it begins its own: each window
/// of a terminal is a session, and each command typed there a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemSession {
    pub id: u32,
    pub group: u32,
    /// Whether the session has a terminal.
    pub terminal: bool,
}

/// A process by id; `None` when it is gone or can't be read.
pub fn process_info(pid: u32) -> Option<ProcessInfo> {
    crate::sys::process_info(pid)
}

/// `pid` and the processes above it, nearest first, up to (not including) the system's first
/// process. At most 64 above it, so a loop in what the system reports can't hang the caller.
fn chain(pid: u32) -> Vec<ProcessInfo> {
    let mut out: Vec<ProcessInfo> = Vec::new();
    let mut next = process_info(pid);
    let mut looks = 0;
    while let Some(p) = next.take() {
        let (parent, started) = (p.parent, p.started);
        looks += 1;
        if parent > 1 && looks <= 64 {
            // A parent can't start after its child: that id was reused by a later process, after
            // the real parent ended (Windows doesn't give an orphan a new parent).
            next = process_info(parent).filter(|up| up.started <= started);
            if next.is_none() {
                // Did it end just now? Then the child has another parent.
                next = process_info(p.pid).filter(|p| p.started == started && p.parent != parent);
                if next.is_some() {
                    continue;
                }
            }
        }
        out.push(p);
    }
    out
}

/// The processes above `pid`, nearest first, up to (not including) the system's first process.
pub fn ancestors(pid: u32) -> Vec<ProcessInfo> {
    above(pid).processes
}

/// What is above a process, from one look at it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Above {
    /// The processes above it, nearest first, up to (not including) the system's first process.
    pub processes: Vec<ProcessInfo>,
    /// Whether nothing above it says who started it ([`says_nothing_of_its_starter`]).
    pub starter_unknown: bool,
}

/// Looks at what is above `pid`.
pub fn above(pid: u32) -> Above {
    let mut processes = chain(pid);
    let starter_unknown = says_nothing_of_its_starter(
        &processes,
        crate::sys::system_session_of,
        // The first process of a container can be the shell of the person in it.
        process_info(1).is_some_and(|first| is_shell(&first.name)),
    );
    if !processes.is_empty() {
        processes.remove(0);
    }
    Above {
        processes,
        starter_unknown,
    }
}

/// Whether nobody can tell who started a process, from itself and what is above it (`chain`), nearest
/// first. Two ways lead there:
///
/// - Whoever did has ended, and the system gave the process to another one: an agent's shell sends
///   a command to the background and ends. The process, or one between, is in the session of a
///   process that isn't above it. Whatever program the command is run through (`timeout`, `perl`),
///   it is in that session too.
/// - It has no terminal, and there are only shells between it and the system's first process: a
///   job of the system, or a command that began a session of its own in the background.
///
/// A person's command in a terminal is neither, whatever the terminal runs in: the session's first
/// process is above it. `false` where it can't be seen: a parent that can't be read, as the `login`
/// of a Terminal window on macOS, may be anybody. So on Windows it is always `false`.
fn says_nothing_of_its_starter(
    chain: &[ProcessInfo],
    session_of: impl Fn(u32) -> Option<u32>,
    first_is_a_shell: bool,
) -> bool {
    let (Some(command), Some(last)) = (chain.first(), chain.last()) else {
        return false;
    };
    let Some(session) = command.session else {
        return false;
    };
    for p in chain {
        let Some(own) = p.session.filter(|s| s.id == session.id && s.id != p.pid) else {
            // The session's first process is above the command, or is the command.
            break;
        };
        if p.parent == 0 {
            break;
        }
        if session_of(p.parent).is_some_and(|parents| parents != session.id) {
            return true;
        }
        // The system's first process has it. Its session is that of a macOS app too, and of all in
        // a container that is a terminal. What it started itself has a group of its own, or its.
        let own_group = own.group == p.pid || own.group <= 1;
        if p.parent == 1 && !own_group && !first_is_a_shell {
            return true;
        }
    }
    // On Linux a person's `systemd` starts their jobs.
    let says_nothing = |p: &ProcessInfo| is_shell(&p.name) || p.name == "systemd";
    !session.terminal
        && last.parent == 1
        && !first_is_a_shell
        && chain.iter().skip(1).all(says_nothing)
}

/// Whether a program name is a shell, which only runs what a tool asked for.
pub fn is_shell(name: &str) -> bool {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let name = name.trim_start_matches('-').trim_end_matches(".exe");
    matches!(
        name.to_ascii_lowercase().as_str(),
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "fish"
            | "ksh"
            | "tcsh"
            | "csh"
            | "nu"
            | "cmd"
            | "pwsh"
            | "powershell"
    )
}

/// The file names a program called `name` can have in one folder of `PATH`, in the order to
/// try them. macOS and Linux: `name`. Windows: `name.exe` first, then `name.cmd` and `name.bat`
/// in the order `PATHEXT` lists them (npm installs a tool as a `.cmd` file). Other kinds
/// `PATHEXT` may list (`.com`, `.js`, `.ps1`) are not started this way.
pub fn program_file_names(name: &str) -> Vec<String> {
    let pathext = std::env::var("PATHEXT").ok();
    program_file_names_for(crate::Os::current(), name, pathext.as_deref())
}

fn program_file_names_for(os: crate::Os, name: &str, pathext: Option<&str>) -> Vec<String> {
    if os != crate::Os::Windows {
        return vec![name.to_owned()];
    }
    let mut out = vec![format!("{name}.exe")];
    let listed = pathext.unwrap_or(".COM;.EXE;.BAT;.CMD");
    let mut batch: Vec<String> = listed
        .split(';')
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| e == ".cmd" || e == ".bat")
        .collect();
    // Without either in PATHEXT, cmd.exe would not run them by name; Windows' default lists
    // both, so keep its order then.
    if batch.is_empty() {
        batch = vec![".bat".into(), ".cmd".into()];
    }
    for ext in batch {
        let file = format!("{name}{ext}");
        if !out.contains(&file) {
            out.push(file);
        }
    }
    out
}

/// Whether `path` is a Windows batch file (`.cmd` or `.bat`). `std::process::Command` starts one
/// through `cmd.exe` and escapes its arguments for it; an argument it can't escape (a line break)
/// makes `spawn` fail with [`io::ErrorKind::InvalidInput`].
pub fn is_batch_file(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

/// The process a hook was run for: the nearest ancestor of this process that isn't a shell
/// (tools start hooks through `sh -c`). `None` when it can't be read.
pub fn tool_process() -> Option<ProcessInfo> {
    ancestors(std::process::id())
        .into_iter()
        .find(|p| !is_shell(&p.name))
}

/// Signal to deliver to a running process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessSignal {
    Interrupt,
    Terminate,
}

/// Outcome of [`stop_process`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    /// A running process matched `(pid, started)` and received the signal.
    Signalled,
    /// No running process matched `(pid, started)` (already exited or pid reused).
    Gone,
}

/// Sends `signal` to `pid` only if it is still running with the exact start time `started`.
pub fn stop_process(pid: u32, started: u64, signal: ProcessSignal) -> io::Result<StopOutcome> {
    match process_info(pid) {
        Some(p) if p.started == started => {}
        _ => return Ok(StopOutcome::Gone),
    }
    match signal {
        ProcessSignal::Interrupt => crate::sys::interrupt(pid)?,
        ProcessSignal::Terminate => crate::sys::terminate(pid)?,
    }
    Ok(StopOutcome::Signalled)
}

/// Starts `cmd` detached, with no input or output, and returns its process id at once. Nothing
/// waits for it.
pub fn spawn_detached(cmd: &mut Command) -> io::Result<u32> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = crate::sys::detach(cmd)?;
    Ok(child.id())
}

#[cfg(test)]
mod every_system {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn program_names_follow_pathext_with_exe_first() {
        use crate::Os;
        assert_eq!(program_file_names_for(Os::MacOs, "codex", None), ["codex"]);
        assert_eq!(
            program_file_names_for(Os::Linux, "codex", Some(".CMD")),
            ["codex"]
        );
        assert_eq!(
            program_file_names_for(Os::Windows, "codex", None),
            ["codex.exe", "codex.bat", "codex.cmd"]
        );
        assert_eq!(
            program_file_names_for(Os::Windows, "codex", Some(".CMD;.EXE;.PS1;.BAT")),
            ["codex.exe", "codex.cmd", "codex.bat"]
        );
        assert_eq!(
            program_file_names_for(Os::Windows, "codex", Some(".COM;.EXE")),
            ["codex.exe", "codex.bat", "codex.cmd"]
        );
        assert!(is_batch_file(std::path::Path::new(r"C:\npm\codex.CMD")));
        assert!(is_batch_file(std::path::Path::new("x/codex.bat")));
        assert!(!is_batch_file(std::path::Path::new("x/codex.exe")));
        assert!(!is_batch_file(std::path::Path::new("x/codex")));
    }

    #[test]
    fn this_process_is_read_and_a_child_finds_it_above() {
        let me = process_info(std::process::id()).expect("this process");
        assert_eq!(me.pid, std::process::id());
        assert!(!me.name.is_empty());
        assert!(!me.name.ends_with(".exe"), "{}", me.name);
        assert_eq!(process_info(me.pid).map(|p| p.started), Some(me.started));
        // A child of this process (this test program again, running the helper below) finds
        // this process first among its ancestors.
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process::every_system::read_my_ancestors",
                "--ignored",
                "--nocapture",
            ])
            .env("AS_PARENT", format!("{} {}", me.pid, me.started))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{said}");
        assert!(said.contains("ancestors read"), "{said}");
    }

    /// Run only as a child of the test above: checks that the parent named in `AS_PARENT`
    /// (`<pid> <started>`) is this process's first ancestor, and that each ancestor started
    /// before the one below it.
    #[test]
    #[ignore = "a helper process, started by another test"]
    fn read_my_ancestors() {
        let Some(parent) = std::env::var_os("AS_PARENT") else {
            return;
        };
        let parent = parent.to_string_lossy().into_owned();
        let (pid, started) = parent.split_once(' ').unwrap();
        let me = process_info(std::process::id()).expect("this process");
        let up = ancestors(me.pid);
        let first = up.first().expect("the parent");
        assert_eq!(first.pid.to_string(), pid);
        assert_eq!(first.started.to_string(), started);
        assert!(first.started <= me.started);
        for pair in up.windows(2) {
            assert_eq!(pair[0].parent, pair[1].pid);
            assert!(pair[1].started <= pair[0].started);
        }
        println!("ancestors read");
    }

    /// Processes from a command up, each as `pid name session/group`, and whether their session has
    /// a terminal. `sessions`: of what is above them, or beside.
    fn starter_unknown(
        processes: &[(u32, &str, u32, u32)],
        terminal: bool,
        above: (u32, Option<u32>),
        first: &str,
    ) -> bool {
        let parents = processes.iter().skip(1).map(|p| p.0).chain([above.0]);
        let chain: Vec<ProcessInfo> = processes
            .iter()
            .zip(parents)
            .map(|(&(pid, name, id, group), parent)| ProcessInfo {
                pid,
                parent,
                started: 1,
                name: name.into(),
                session: Some(SystemSession {
                    id,
                    group,
                    terminal,
                }),
            })
            .collect();
        let session_of = |pid: u32| match chain.iter().find(|p| p.pid == pid) {
            Some(p) => p.session.map(|s| s.id),
            None => above.1.filter(|_| pid == above.0),
        };
        says_nothing_of_its_starter(&chain, session_of, is_shell(first))
    }

    #[test]
    fn who_started_a_command_is_known_while_its_session_is_whole() {
        type Case<'a> = (
            &'a str,
            &'a [(u32, &'a str, u32, u32)],
            bool,
            (u32, Option<u32>),
            &'a str,
        );
        let known: &[Case] = &[
            // The `login` of a Terminal window can't be read, only its session.
            (
                "a window",
                &[(90, "rondun", 70, 90), (71, "zsh", 70, 71)],
                true,
                (70, Some(70)),
                "",
            ),
            (
                "tmux",
                &[(90, "rondun", 71, 90), (71, "zsh", 71, 71)],
                true,
                (60, Some(60)),
                "launchd",
            ),
            (
                "a pipe",
                &[(90, "rondun", 71, 89), (71, "zsh", 71, 71)],
                true,
                (60, None),
                "",
            ),
            (
                "an app",
                &[(90, "rondun", 1, 60), (60, "Launcher", 1, 60)],
                false,
                (1, Some(1)),
                "",
            ),
            (
                "a service that isn't a shell",
                &[(90, "rondun", 60, 60), (60, "runner", 60, 60)],
                false,
                (1, Some(1)),
                "systemd",
            ),
            (
                "docker run -it",
                &[(90, "rondun", 1, 90)],
                true,
                (1, Some(1)),
                "bash",
            ),
            (
                "docker run -it, in a pipe",
                &[(90, "rondun", 1, 89)],
                true,
                (1, Some(1)),
                "bash",
            ),
            (
                "docker run --init -it",
                &[(90, "rondun", 1, 90), (7, "bash", 1, 7)],
                true,
                (1, Some(1)),
                "docker-init",
            ),
            (
                "docker run --init -it, with an init that begins a session",
                &[(90, "rondun", 7, 90), (7, "bash", 7, 7)],
                true,
                (1, Some(1)),
                "dumb-init",
            ),
            (
                "docker exec -it",
                &[(90, "rondun", 30, 90), (30, "sh", 30, 30)],
                true,
                (0, None),
                "docker-init",
            ),
            (
                "a sandbox that shows no session",
                &[(5, "rondun", 0, 0), (2, "bash", 0, 0)],
                true,
                (1, Some(0)),
                "bwrap",
            ),
        ];
        let unknown: &[Case] = &[
            (
                "a shell that ended, of a terminal that goes on",
                &[(90, "rondun", 70, 88), (89, "sh", 70, 88)],
                true,
                (1, Some(1)),
                "",
            ),
            (
                "through a program",
                &[
                    (91, "rondun", 88, 88),
                    (90, "timeout", 88, 88),
                    (89, "sh", 88, 88),
                ],
                false,
                (1, Some(1)),
                "",
            ),
            (
                "given to a person's systemd",
                &[
                    (91, "rondun", 88, 88),
                    (90, "perl", 88, 88),
                    (40, "systemd", 40, 40),
                ],
                false,
                (1, Some(1)),
                "systemd",
            ),
            (
                "below an app",
                &[(91, "rondun", 1, 60), (90, "perl", 1, 60)],
                false,
                (1, Some(1)),
                "",
            ),
            (
                "in a container with an init",
                &[(91, "rondun", 1, 60), (90, "timeout", 1, 60)],
                true,
                (1, Some(1)),
                "tini",
            ),
            (
                "a session of its own",
                &[(90, "rondun", 89, 89), (89, "sh", 89, 89)],
                false,
                (1, Some(1)),
                "",
            ),
            (
                "a job of launchd",
                &[(90, "rondun", 1, 89), (89, "sh", 1, 89)],
                false,
                (1, Some(1)),
                "",
            ),
        ];
        for (cases, want) in [(known, false), (unknown, true)] {
            for &(name, processes, terminal, above, first) in cases {
                let is = starter_unknown(processes, terminal, above, first);
                assert_eq!(is, want, "{name}");
            }
        }
    }

    /// A hook starts a process that goes on without it, and the tool waits until nobody has the
    /// hook's output open any more. The process here ends only after that.
    #[test]
    fn a_detached_process_does_not_keep_the_callers_output_open() {
        let dir = crate::test_dir::TestDir::new("detach-output");
        let (go, done) = (dir.path().join("go"), dir.path().join("done"));
        let hook = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "process::every_system::be_a_hook"])
            .args(["--ignored", "--nocapture"])
            .env("RONDUN_TEST_GO", &go)
            .env("RONDUN_TEST_DONE", &done)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tell.send(hook.wait_with_output());
        });
        let out = told.recv_timeout(HELPERS_WAIT / 2);
        std::fs::write(&go, "").unwrap();
        let out = out.expect("the output is open for as long as the process runs");
        assert!(out.unwrap().status.success());
        let start = Instant::now();
        while !done.exists() {
            assert!(start.elapsed() < HELPERS_WAIT, "the process went on");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// How long the helpers of the test above wait for each other at most.
    const HELPERS_WAIT: Duration = Duration::from_secs(60);

    /// Run only as a child of the test above: starts [`go_on_without_the_hook`] and ends.
    #[test]
    #[ignore = "a helper process, started by another test"]
    fn be_a_hook() {
        if std::env::var_os("RONDUN_TEST_GO").is_none() {
            return;
        }
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "process::every_system::go_on_without_the_hook"])
            .arg("--ignored");
        spawn_detached(&mut cmd).unwrap();
    }

    /// Run only by [`be_a_hook`]: goes on until the test says so, then says that it did.
    #[test]
    #[ignore = "a helper process, started by another test"]
    fn go_on_without_the_hook() {
        let var = |name| std::env::var_os(name).map(std::path::PathBuf::from);
        let (Some(go), Some(done)) = (var("RONDUN_TEST_GO"), var("RONDUN_TEST_DONE")) else {
            return;
        };
        let start = Instant::now();
        while !go.exists() && start.elapsed() < HELPERS_WAIT {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(done, "").unwrap();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_child_finds_its_parent_among_its_ancestors() {
        let me = process_info(std::process::id()).expect("this process");
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg("echo $$")
            .output()
            .unwrap();
        let _ = String::from_utf8_lossy(&out.stdout);
        let up = ancestors(std::process::id());
        assert_eq!(up.first().map(|p| p.pid), Some(me.parent));
        assert!(up.iter().all(|p| p.pid > 1));
        assert!(is_shell("/bin/zsh") && is_shell("-bash") && !is_shell("node"));
        // The same process reads the same each time: id and start time name it.
        assert_eq!(process_info(me.pid).map(|p| p.started), Some(me.started));
    }
    use crate::test_dir::TestDir;
    use std::time::{Duration, Instant};

    /// The shell of a command that was sent to the background has ended, whatever program the
    /// command is run through. A process that somebody still waits for has whoever that is above it.
    #[test]
    fn a_command_sent_to_the_background_has_nobody_above_it() {
        let dir = TestDir::new("background");
        let through_perl = r#"perl -e 'system(@ARGV)' "#;
        let own_session = "perl -MPOSIX=setsid -e 'fork && exit; setsid(); exec(@ARGV)' ";
        for (name, command, unknown) in [
            ("alone", "sh -c 'echo $$ > PID; exec sleep 10' &", true),
            (
                "in a shell",
                "(sh -c 'echo $$ > PID; exec sleep 10'; true) &",
                true,
            ),
            (
                "through a program",
                &format!("({through_perl} sh -c 'echo $$ > PID; exec sleep 10') &"),
                true,
            ),
            (
                "in a session of its own",
                &format!("{own_session} sh -c 'echo $$ > PID; exec sleep 10'"),
                true,
            ),
            (
                "waited for",
                "sh -c 'echo $$ > PID; exec sleep 10' & wait",
                false,
            ),
        ] {
            let file = dir.path().join(name.replace(' ', "-"));
            let command = command.replace("PID", &format!("\"{}\"", file.display()));
            // A session of its own: whoever started the tests may have ended too.
            let mut shell = Command::new("perl");
            shell.args(["-MPOSIX=setsid", "-e", "setsid(); exec(@ARGV)"]);
            shell.args(["/bin/sh", "-c", &command]);
            shell.stdout(Stdio::null()).stderr(Stdio::null());
            let mut shell = shell.spawn().unwrap();
            if unknown {
                assert!(shell.wait().unwrap().success(), "{command}");
            }
            let start = Instant::now();
            let pid: u32 = loop {
                let said = std::fs::read_to_string(&file).unwrap_or_default();
                if let Some(pid) = said.strip_suffix('\n') {
                    break pid.parse().unwrap();
                }
                assert!(start.elapsed() < Duration::from_secs(30), "{command}");
                std::thread::sleep(Duration::from_millis(10));
            };
            let started = process_info(pid).expect("it runs").started;
            let above = above(pid);
            stop_process(pid, started, ProcessSignal::Terminate).unwrap();
            shell.wait().unwrap();
            assert_eq!(above.starter_unknown, unknown, "{name}: {above:?}");
        }
    }

    #[test]
    fn the_process_runs_on_after_the_call_returns() {
        let dir = TestDir::new("detach");
        let done = dir.path().join("done");
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg(format!("sleep 0.2; echo x > '{}'", done.display()));
        let start = Instant::now();
        spawn_detached(&mut cmd).unwrap();
        assert!(start.elapsed() < Duration::from_millis(200));
        assert!(!done.exists());
        while !done.exists() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "it never finished"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
