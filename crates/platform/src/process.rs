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
}

/// A process by id; `None` when it is gone or can't be read.
pub fn process_info(pid: u32) -> Option<ProcessInfo> {
    crate::sys::process_info(pid)
}

/// The processes above `pid`, nearest first, up to (not including) the system's first process.
/// At most 64, so a loop in what the system reports can't hang the caller.
pub fn ancestors(pid: u32) -> Vec<ProcessInfo> {
    let mut out = Vec::new();
    let Some(mut child) = process_info(pid) else {
        return out;
    };
    while child.parent > 1 && out.len() < 64 {
        let Some(p) = process_info(child.parent) else {
            break;
        };
        // A parent can't start after its child: that id was reused by a later process, after
        // the real parent ended (Windows doesn't give an orphan a new parent).
        if p.started > child.started {
            break;
        }
        out.push(p.clone());
        child = p;
    }
    out
}

/// Whether whoever started `pid` has ended, so that nobody can tell who that was: a tool's shell
/// sends a command to the background and ends, and the command belongs to the system's first
/// process from then on. A shell that is left between the two says nothing either.
///
/// Only where the first process is seen to have it: a parent that can't be read, as the `login` of
/// a Terminal window on macOS, may be anybody. So on Windows, where nobody takes an orphan over,
/// this is always `false`.
pub fn is_orphan(pid: u32) -> bool {
    let above = ancestors(pid);
    // On Linux a person's `systemd` can take over what is orphaned in their session.
    let says_nothing = |p: &ProcessInfo| is_shell(&p.name) || p.name == "systemd";
    let last = above.last().cloned().or_else(|| process_info(pid));
    last.is_some_and(|p| p.parent == 1)
        && above.iter().all(says_nothing)
        // The first process of a container can be the shell of the person in it.
        && !process_info(1).is_some_and(|first| is_shell(&first.name))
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

    /// The shell of a command that was sent to the background has ended. A process that somebody
    /// still waits for has whoever that is above it.
    #[test]
    fn a_command_sent_to_the_background_has_nobody_above_it() {
        assert!(!is_orphan(std::process::id()));
        let dir = TestDir::new("orphan");
        for (name, command) in [
            ("alone", "sleep 10 & echo $! > PID"),
            ("in-a-shell", "(sleep 10; true) & echo $! > PID"),
        ] {
            let file = dir.path().join(name);
            let command = command.replace("PID", &format!("'{}'", file.display()));
            let mut shell = Command::new("/bin/sh");
            shell.arg("-c").arg(command);
            shell.stdout(Stdio::null()).stderr(Stdio::null());
            assert!(shell.status().unwrap().success());
            let pid = std::fs::read_to_string(&file).unwrap();
            let pid: u32 = pid.trim().parse().unwrap();
            let started = process_info(pid).expect("it runs").started;
            let orphan = is_orphan(pid);
            stop_process(pid, started, ProcessSignal::Terminate).unwrap();
            assert!(orphan, "{name}");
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
