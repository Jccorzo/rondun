//! Starting a short process that outlives the hook that started it (plan 05, 9.1): the sender of
//! the outbox, for example. On macOS and Linux it gets a process group of its own; on Windows no
//! console (so no window flashes on every hook), its own group, and it leaves the hook's job
//! object when the job allows it.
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
