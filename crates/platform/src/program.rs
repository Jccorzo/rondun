//! Putting a new version of a program in place while copies of it run (plan 05, 9.1 "Updating
//! the command"; docs/open-questions.md, R7).
//!
//! A running `.exe` can't be overwritten or deleted on Windows, but it can be renamed. So an
//! update is the same steps `scripts/install.ps1` takes, with a stamp file keyed by the version
//! as its state, in the program's own folder:
//!
//! | Step | Files |
//! |---|---|
//! | copying | `<name>.part-<n><ext>`: a half-written copy; never trusted |
//! | placed | `<name>.new<ext>`, checked, and `update-<version>.stamp` says so |
//! | swapped | Windows: `<name><ext>` renamed to `<name>.old-<n><ext>`, then the new one moved in. macOS and Linux: one rename over the old file, which running copies keep using |
//! | done | no stamp; old copies are deleted once nothing runs them |
//!
//! [`finish_update`] moves on from whichever step a crash stopped at: a new file with its stamp
//! is moved in, one without a stamp was never checked and is deleted. Call it when the program
//! starts and before each update. One folder holds one program (the stamps aren't named after
//! it), as `~/.agent-sync/bin` does.
//!
//! Every step runs under one lock, `.update.lock` in that folder: an update holds it from the
//! first copy to the last rename, and [`finish_update`] does nothing while another process holds
//! it. So a copy that starts in the middle of an update never deletes its half-copied or
//! not-yet-stamped file, and two copies never move the same file twice. Nothing ever writes into
//! the program's own file: it is only renamed, so whoever starts it gets a whole old or a whole
//! new program (or, on Windows, none in the instant between the two renames).

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How the new file takes the old one's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Swap {
    /// One rename over the old file (macOS, Linux).
    Over,
    /// The old file renamed aside first, then the new one moved in (Windows).
    Aside,
}

fn this_system() -> Swap {
    if cfg!(windows) {
        Swap::Aside
    } else {
        Swap::Over
    }
}

/// The names of one program's update files.
struct Names {
    dir: PathBuf,
    stem: OsString,
    ext: OsString,
}

impl Names {
    fn of(target: &Path) -> io::Result<Names> {
        let stem = target.file_stem().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} has no file name", target.display()),
            )
        })?;
        let ext = match target.extension() {
            Some(e) => {
                let mut dot = OsString::from(".");
                dot.push(e);
                dot
            }
            None => OsString::new(),
        };
        Ok(Names {
            dir: target
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .to_owned(),
            stem: stem.to_owned(),
            ext,
        })
    }

    fn named(&self, middle: &str) -> PathBuf {
        let mut name = self.stem.clone();
        name.push(middle);
        name.push(&self.ext);
        self.dir.join(name)
    }

    fn target(&self) -> PathBuf {
        self.named("")
    }

    fn placed(&self) -> PathBuf {
        self.named(".new")
    }

    fn unique(&self, kind: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        self.named(&format!(".{kind}-{nanos}-{}-{n}", std::process::id()))
    }

    /// Whether `name` is one of `kind`'s leftovers (`part` or `old`).
    fn is_leftover(&self, name: &str, kind: &str) -> bool {
        let prefix = format!("{}.{kind}-", self.stem.to_string_lossy());
        name.starts_with(&prefix) && name.ends_with(&*self.ext.to_string_lossy())
    }
}

fn stamp_name(version: &str) -> io::Result<String> {
    if version.is_empty()
        || !version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{version:?} is not a version"),
        ));
    }
    Ok(format!("update-{version}.stamp"))
}

fn stamps(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("update-") && name.ends_with(".stamp") {
            out.push(entry.path());
        }
    }
    Ok(out)
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// A rename, retried for a second while another program (an antivirus) holds the file.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match fs::rename(from, to) {
            Err(e)
                if crate::sys::rename_may_succeed_later(&e)
                    && start.elapsed() < Duration::from_secs(1) =>
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            other => return other,
        }
    }
}

/// Puts the checked file `new` in place of the program at `target` as `version`. Copies of the
/// program that run now go on with the old one; the next start runs the new one. On Windows a
/// hook that starts in the instant between the two renames finds no program, and its one event
/// is lost (plan 05, 9.1).
pub fn replace_program(new: &Path, target: &Path, version: &str) -> io::Result<()> {
    replace_with(new, target, version, this_system())
}

/// How long an update waits for another one to finish.
const UPDATE_WAIT: Duration = Duration::from_secs(30);

fn lock_path(names: &Names) -> PathBuf {
    names.dir.join(".update.lock")
}

fn replace_with(new: &Path, target: &Path, version: &str, swap: Swap) -> io::Result<()> {
    let names = Names::of(target)?;
    let stamp = names.dir.join(stamp_name(version)?);
    fs::create_dir_all(&names.dir)?;
    let _held = crate::FileLock::acquire(&lock_path(&names), UPDATE_WAIT)?;
    finish_with(target, swap)?;
    // copying: a crash leaves only a part file, which the next run deletes.
    let part = names.unique("part");
    let copied = (|| {
        fs::copy(new, &part)?;
        crate::sys::make_runnable(&part)?;
        fs::File::open(&part)?.sync_all()?;
        // placed: the checked file under its fixed name, then the stamp that says so.
        rename(&part, &names.placed())?;
        crate::replace_file(&stamp, version.as_bytes())
    })();
    if let Err(e) = copied {
        let _ = remove_if_there(&part);
        return Err(e);
    }
    // swapped, then done.
    finish_with(target, swap)
}

/// Finishes an update that a crash stopped half way, and deletes copies nothing runs any more.
/// Safe to call at any time; does nothing when no update was under way.
pub fn finish_update(target: &Path) -> io::Result<()> {
    finish_unless_busy(target, this_system())
}

/// Whether the folder holds anything an update left: a new file, a stamp or a leftover copy.
fn anything_left(names: &Names) -> io::Result<bool> {
    for entry in fs::read_dir(&names.dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if (name.starts_with("update-") && name.ends_with(".stamp"))
            || names.placed().file_name().is_some_and(|n| *n == *name)
            || names.is_leftover(&name, "part")
            || names.is_leftover(&name, "old")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// [`finish_with`] under the update lock, unless another process holds it: that one is
/// updating or finishing, and leaves the folder done. Cheap when nothing is left: one listing
/// of the folder, no lock (each hook calls this).
fn finish_unless_busy(target: &Path, swap: Swap) -> io::Result<()> {
    let names = Names::of(target)?;
    if !names.dir.exists() || !anything_left(&names)? {
        return Ok(());
    }
    match crate::FileLock::try_acquire(&lock_path(&names))? {
        Some(_held) => finish_with(target, swap),
        None => Ok(()),
    }
}

fn finish_with(target: &Path, swap: Swap) -> io::Result<()> {
    let names = Names::of(target)?;
    if !names.dir.exists() {
        return Ok(());
    }
    let new = names.placed();
    let stamps = stamps(&names.dir)?;
    if new.exists() {
        if stamps.is_empty() {
            // Never checked: a crash before the stamp was written.
            remove_if_there(&new)?;
        } else {
            let target = names.target();
            if swap == Swap::Aside && target.exists() {
                rename(&target, &names.unique("old"))?;
            }
            rename(&new, &target)?;
            crate::sys::sync_dir(&names.dir)?;
        }
    }
    // The new file is in place, or there was none: the stamps are done.
    for stamp in stamps {
        remove_if_there(&stamp)?;
    }
    // Half-copied files and old copies. One that still runs can't be deleted on Windows; it
    // stays for the next time.
    for entry in fs::read_dir(&names.dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if names.is_leftover(&name, "part") || names.is_leftover(&name, "old") {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        v.sort();
        v
    }

    fn setup(name: &str) -> (TestDir, PathBuf, PathBuf) {
        let dir = TestDir::new(name);
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let target = bin.join("agent-sync.exe");
        fs::write(&target, b"v1").unwrap();
        let download = dir.path().join("download");
        fs::write(&download, b"v2").unwrap();
        (dir, target, download)
    }

    #[test]
    fn an_update_leaves_only_the_new_program() {
        for swap in [Swap::Over, Swap::Aside] {
            let (_dir, target, download) = setup("upd");
            replace_with(&download, &target, "1.2.0", swap).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"v2", "{swap:?}");
            assert_eq!(
                files(target.parent().unwrap()),
                ["agent-sync.exe"],
                "{swap:?}"
            );
        }
    }

    /// A program that is open keeps working: on Unix its file is replaced under it; on Windows
    /// it is renamed aside, which a running `.exe` allows.
    #[test]
    fn an_open_program_is_replaced() {
        let (_dir, target, download) = setup("open");
        let held = fs::File::open(&target).unwrap();
        replace_program(&download, &target, "1.2.0").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"v2");
        drop(held);
        finish_update(&target).unwrap();
        assert_eq!(files(target.parent().unwrap()), ["agent-sync.exe"]);
    }

    /// A copy that starts while another one updates leaves the update alone: its not yet
    /// stamped new file and its half copy stay, and the update finishes as planned.
    #[test]
    fn a_start_during_an_update_leaves_it_alone() {
        let (_dir, target, download) = setup("busy");
        let bin = target.parent().unwrap().to_owned();
        let names = Names::of(&target).unwrap();
        let held = crate::FileLock::try_acquire(&lock_path(&names))
            .unwrap()
            .unwrap();
        fs::write(bin.join("agent-sync.part-1-2-3.exe"), b"half").unwrap();
        fs::write(bin.join("agent-sync.new.exe"), b"v2").unwrap();
        finish_update(&target).unwrap();
        assert_eq!(
            files(&bin),
            [
                "agent-sync.exe",
                "agent-sync.new.exe",
                "agent-sync.part-1-2-3.exe"
            ]
        );
        drop(held);
        fs::remove_file(bin.join("agent-sync.new.exe")).unwrap();
        replace_program(&download, &target, "1.2.0").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"v2");
        assert_eq!(files(&bin), ["agent-sync.exe"]);
    }

    /// Copies started at once, each finishing the same half-done update: one moves the file
    /// in, the others leave it, and none fails.
    #[test]
    fn copies_that_start_at_once_finish_an_update_once() {
        let (_dir, target, _) = setup("many");
        let bin = target.parent().unwrap().to_owned();
        fs::write(bin.join("agent-sync.new.exe"), b"v2").unwrap();
        fs::write(bin.join("update-1.2.0.stamp"), b"1.2.0").unwrap();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let target = target.clone();
                std::thread::spawn(move || finish_update(&target))
            })
            .collect();
        for t in threads {
            t.join().unwrap().unwrap();
        }
        // A copy that found the lock taken left the rest to the one that held it.
        finish_update(&target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"v2");
        assert_eq!(files(&bin), ["agent-sync.exe"]);
    }

    #[test]
    fn a_crash_at_each_step_is_finished_at_the_next_start() {
        for swap in [Swap::Over, Swap::Aside] {
            // copying: only a part file. Deleted; the old program stays.
            let (_d, target, _) = setup("c1");
            let bin = target.parent().unwrap().to_owned();
            fs::write(bin.join("agent-sync.part-1-2-3.exe"), b"half").unwrap();
            finish_with(&target, swap).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"v1");
            assert_eq!(files(&bin), ["agent-sync.exe"]);

            // A new file without its stamp was never checked: deleted.
            let (_d, target, _) = setup("c2");
            let bin = target.parent().unwrap().to_owned();
            fs::write(bin.join("agent-sync.new.exe"), b"unchecked").unwrap();
            finish_with(&target, swap).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"v1");
            assert_eq!(files(&bin), ["agent-sync.exe"]);

            // placed: the new file and its stamp. Moved in.
            let (_d, target, _) = setup("c3");
            let bin = target.parent().unwrap().to_owned();
            fs::write(bin.join("agent-sync.new.exe"), b"v2").unwrap();
            fs::write(bin.join("update-1.2.0.stamp"), b"1.2.0").unwrap();
            finish_with(&target, swap).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"v2");
            assert_eq!(files(&bin), ["agent-sync.exe"]);

            // Between the two renames on Windows: the old one aside, no program, the new one
            // and its stamp. Moved in, and the old one deleted.
            let (_d, target, _) = setup("c4");
            let bin = target.parent().unwrap().to_owned();
            fs::rename(&target, bin.join("agent-sync.old-9.exe")).unwrap();
            fs::write(bin.join("agent-sync.new.exe"), b"v2").unwrap();
            fs::write(bin.join("update-1.2.0.stamp"), b"1.2.0").unwrap();
            finish_with(&target, swap).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"v2");
            assert_eq!(files(&bin), ["agent-sync.exe"]);

            // swapped, but the stamp not yet deleted: nothing to move; the stamp goes.
            let (_d, target, _) = setup("c5");
            let bin = target.parent().unwrap().to_owned();
            fs::write(bin.join("update-1.2.0.stamp"), b"1.2.0").unwrap();
            finish_with(&target, swap).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"v1");
            assert_eq!(files(&bin), ["agent-sync.exe"]);
        }
    }

    #[test]
    fn other_files_in_the_folder_are_left_alone() {
        let (_d, target, download) = setup("other");
        let bin = target.parent().unwrap().to_owned();
        fs::write(bin.join("agent-sync-desktop.old-1.exe"), b"x").unwrap();
        fs::write(bin.join("notes.txt"), b"x").unwrap();
        replace_program(&download, &target, "2.0.0").unwrap();
        assert_eq!(
            files(&bin),
            [
                "agent-sync-desktop.old-1.exe",
                "agent-sync.exe",
                "notes.txt"
            ]
        );
    }

    #[test]
    fn a_version_must_be_a_version() {
        let (_d, target, download) = setup("ver");
        for bad in ["", "../x", "1 2", "a/b"] {
            let e = replace_program(&download, &target, bad).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
        assert_eq!(fs::read(&target).unwrap(), b"v1");
    }

    #[cfg(unix)]
    #[test]
    fn the_new_program_can_run() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, target, download) = setup("mode");
        fs::set_permissions(&download, fs::Permissions::from_mode(0o600)).unwrap();
        replace_program(&download, &target, "1.0.0").unwrap();
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }
}
