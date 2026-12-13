//! Starting a short process that outlives the hook that started it (plan 05, 9.1): the sender of
//! the outbox, for example. On macOS and Linux it gets a process group of its own; on Windows no
//! console (so no window flashes on every hook), its own group, and it leaves the hook's job
//! object when the job allows it.
//!
//! Adapted from hushrun's `crates/hushrun/src/detach.rs` (MIT, commit 827d2ba), which doesn't
//! detach on Windows at all.

use std::io;
use std::process::{Command, Stdio};

/// Starts `cmd` detached, with no input or output, and returns its process id at once. Nothing
/// waits for it.
pub fn spawn_detached(cmd: &mut Command) -> io::Result<u32> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = crate::sys::detach(cmd)?;
    Ok(child.id())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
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
