//! The repository's `prepare-commit-msg` hook that names the agent session a commit comes from
//! (open question G1; plan 01, "Guards that don't depend on the agent": ask first, keep any
//! hook already there).
//!
//! Its state is in the hooks folder git uses (`git rev-parse --git-path hooks`, so
//! `core.hooksPath` is respected), and nowhere else:
//!
//! - `absent`: no hook of ours. A hook of the person's may be there; it is theirs.
//! - `installed`: our hook (its second line is [`MARKER`]). A hook that was there before is
//!   kept, byte for byte and with its mode, as `prepare-commit-msg.agent-sync-chained`, and our
//!   hook runs it first and stops with its exit code when it fails.
//! - `half`: a chained hook without ours, which only a crash in [`install`] leaves; [`install`]
//!   and [`uninstall`] both finish from there.
//!
//! Every move is a rename or a whole-file write, under a lock file in the hooks folder.
//! [`uninstall`] puts back exactly what was there: the chained hook renamed back, or no file.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The hook's name.
pub const HOOK: &str = "prepare-commit-msg";
/// Where a person's own hook is kept while ours is installed.
pub const CHAINED: &str = "prepare-commit-msg.agent-sync-chained";
/// The line that says a hook is ours.
pub const MARKER: &str = "# agent-sync: names the agent session of a commit (Agent-Sync-Session)";

/// Where the hook stands in one repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookState {
    Absent,
    Installed,
    Half,
}

/// The hooks folder git uses for the repository at `top`.
pub fn hooks_dir(top: &Path) -> io::Result<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--git-path", "hooks"])
        .current_dir(top)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other("not a git repository"));
    }
    let dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    Ok(if dir.is_absolute() {
        dir
    } else {
        top.join(dir)
    })
}

fn is_ours(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|t| t.lines().nth(1) == Some(MARKER))
}

/// The state of the hook in `dir`.
pub fn state(dir: &Path) -> HookState {
    match (is_ours(&dir.join(HOOK)), dir.join(CHAINED).exists()) {
        (true, _) => HookState::Installed,
        (false, true) => HookState::Half,
        (false, false) => HookState::Absent,
    }
}

/// The hook's text: runs a chained hook first, then `agent-sync`, and never fails a commit
/// itself.
pub fn script(agent_sync: &Path) -> String {
    let bin = agent_sync.to_string_lossy().replace('\'', r"'\''");
    format!(
        "#!/bin/sh\n{MARKER}\n# Installed by `agent-sync connect`; `agent-sync disconnect` puts back what was here.\nchained=\"$(dirname \"$0\")/{CHAINED}\"\nif [ -f \"$chained\" ]; then\n  \"$chained\" \"$@\" || exit $?\nfi\n'{bin}' hook {HOOK} --agent git \"$@\" >/dev/null 2>&1 || true\nexit 0\n"
    )
}

/// What [`install`] would do, in a sentence, or `None` when it is installed already.
pub fn preview(dir: &Path) -> Option<String> {
    let hook = dir.join(HOOK);
    match state(dir) {
        HookState::Installed => None,
        HookState::Half => Some(format!("finish installing {}", hook.display())),
        HookState::Absent if hook.exists() => Some(format!(
            "add {} (your hook there is kept as {CHAINED} and still runs first)",
            hook.display()
        )),
        HookState::Absent => Some(format!("add {}", hook.display())),
    }
}

fn lock(dir: &Path) -> io::Result<std::fs::File> {
    let f = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".agent-sync-hook.lock"))?;
    f.lock()?;
    Ok(f)
}

#[cfg(unix)]
fn make_runnable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_runnable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Installs the hook in `dir`. Repeated, it does nothing.
pub fn install(dir: &Path, agent_sync: &Path) -> io::Result<HookState> {
    std::fs::create_dir_all(dir)?;
    let _lock = lock(dir)?;
    let hook = dir.join(HOOK);
    if is_ours(&hook) {
        return Ok(HookState::Installed);
    }
    let chained = dir.join(CHAINED);
    // A person's hook moves aside whole (bytes and mode), unless a crash already moved it.
    if hook.exists() && !chained.exists() {
        std::fs::rename(&hook, &chained)?;
    }
    platform::replace_file(&hook, script(agent_sync).as_bytes())?;
    make_runnable(&hook)?;
    Ok(HookState::Installed)
}

/// Removes our hook from `dir` and puts back what was there. Repeated, it does nothing; a hook
/// that isn't ours is never touched.
pub fn uninstall(dir: &Path) -> io::Result<HookState> {
    if !dir.exists() {
        return Ok(HookState::Absent);
    }
    let _lock = lock(dir)?;
    let hook = dir.join(HOOK);
    let chained = dir.join(CHAINED);
    let ours = is_ours(&hook);
    if chained.exists() {
        if ours || !hook.exists() {
            std::fs::rename(&chained, &hook)?;
        }
    } else if ours {
        std::fs::remove_file(&hook)?;
    }
    let _ = std::fs::remove_file(dir.join(".agent-sync-hook.lock"));
    Ok(state(dir))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Repo(PathBuf);

    impl Repo {
        fn new(name: &str) -> Repo {
            let dir =
                std::env::temp_dir().join(format!("sw-git-hook-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            git(&dir, &["init", "-q"]);
            Repo(dir)
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str]) -> std::process::Output {
        Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap()
    }

    /// A stand-in for `agent-sync` that marks the message, so the test sees it ran.
    fn fake_agent_sync(dir: &Path) -> PathBuf {
        let bin = dir.join("fake-agent-sync");
        std::fs::write(&bin, "#!/bin/sh\necho \"ours ran\" >> \"$5\"\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn commit(dir: &Path, msg: &str) -> (bool, String) {
        let out = git(dir, &["commit", "-q", "--allow-empty", "-m", msg]);
        let log = git(dir, &["log", "-1", "--format=%B"]);
        (
            out.status.success(),
            String::from_utf8_lossy(&log.stdout).into_owned(),
        )
    }

    #[test]
    fn a_persons_hook_is_chained_with_its_exit_code_and_put_back_exactly() {
        let r = Repo::new("chain");
        let dir = hooks_dir(&r.0).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let theirs = "#!/bin/sh\necho \"theirs ran\" >> \"$1\"\n";
        std::fs::write(dir.join(HOOK), theirs).unwrap();
        std::fs::set_permissions(dir.join(HOOK), std::fs::Permissions::from_mode(0o750)).unwrap();
        let bin = fake_agent_sync(&r.0);
        assert!(preview(&dir).unwrap().contains("kept"));
        assert_eq!(install(&dir, &bin).unwrap(), HookState::Installed);
        assert_eq!(install(&dir, &bin).unwrap(), HookState::Installed);
        assert_eq!(preview(&dir), None);
        let (ok, msg) = commit(&r.0, "one");
        assert!(ok);
        assert!(
            msg.contains("theirs ran") && msg.contains("ours ran"),
            "{msg}"
        );
        // Their hook failing stops the commit, as it did before.
        std::fs::write(dir.join(CHAINED), "#!/bin/sh\nexit 3\n").unwrap();
        assert!(!commit(&r.0, "two").0);
        std::fs::write(dir.join(CHAINED), theirs).unwrap();
        std::fs::set_permissions(dir.join(CHAINED), std::fs::Permissions::from_mode(0o750))
            .unwrap();
        // Disconnect: their hook back, same bytes and mode, nothing of ours left.
        assert_eq!(uninstall(&dir).unwrap(), HookState::Absent);
        assert_eq!(std::fs::read_to_string(dir.join(HOOK)).unwrap(), theirs);
        let mode = std::fs::metadata(dir.join(HOOK))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o750);
        assert!(!dir.join(CHAINED).exists());
        assert_eq!(uninstall(&dir).unwrap(), HookState::Absent);
        assert_eq!(std::fs::read_to_string(dir.join(HOOK)).unwrap(), theirs);
    }

    #[test]
    fn core_hooks_path_is_respected_and_a_crash_half_way_is_finished() {
        let r = Repo::new("path");
        git(&r.0, &["config", "core.hooksPath", ".husky"]);
        let dir = hooks_dir(&r.0).unwrap();
        assert!(dir.ends_with(".husky"), "{}", dir.display());
        let bin = fake_agent_sync(&r.0);
        // No hook before: none after.
        install(&dir, &bin).unwrap();
        let (_, msg) = commit(&r.0, "one");
        assert!(msg.contains("ours ran"), "{msg}");
        uninstall(&dir).unwrap();
        assert!(!dir.join(HOOK).exists());
        // A crash after moving the person's hook aside, before writing ours.
        std::fs::write(dir.join(CHAINED), "#!/bin/sh\n").unwrap();
        assert_eq!(state(&dir), HookState::Half);
        assert_eq!(install(&dir, &bin).unwrap(), HookState::Installed);
        assert_eq!(uninstall(&dir).unwrap(), HookState::Absent);
        assert_eq!(
            std::fs::read_to_string(dir.join(HOOK)).unwrap(),
            "#!/bin/sh\n"
        );
        // A hook that isn't ours is never touched by uninstall.
        assert_eq!(uninstall(&dir).unwrap(), HookState::Absent);
        assert_eq!(
            std::fs::read_to_string(dir.join(HOOK)).unwrap(),
            "#!/bin/sh\n"
        );
    }
}
