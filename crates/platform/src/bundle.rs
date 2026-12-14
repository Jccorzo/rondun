//! Putting a new copy of the macOS app (`~/Applications/rondun.app`, a folder) in place while
//! the old one runs, so that a crash at any step leaves the old app or the new one at its path,
//! never neither.
//!
//! Every step runs under the command folder's update lock: each method takes the held
//! [`ProgramUpdate`] as proof. The steps, and what a crash leaves, all beside the app:
//!
//! | Step | On disk | After a crash ([`AppBundle::finish`]) |
//! |---|---|---|
//! | unpacking | `.rondun.app.part-<n>/`: the archive unpacked; never trusted | deleted |
//! | placed | `.rondun.app.new`, its Info.plist checked, and `.rondun.app.update-<version>.stamp` | moved in |
//! | swapped | `rondun.app` is the new one; `.rondun.app.new` (or `.rondun.app.old-<n>`) holds the old | deleted |
//! | done | `rondun.app` only | nothing to do |
//!
//! The swap is one call: macOS swaps the two folders' names at once (`renamex_np` with
//! `RENAME_SWAP`), so `rondun.app` is always there. On a disk that can't swap, the old app is
//! renamed aside first; a crash in between leaves `rondun.app` missing for a moment, and
//! [`AppBundle::finish`] moves the new one in or puts the old one back.
//!
//! Which copy is which is read from the versions, not from the names: a stamp names the version
//! that was checked; the new app is in place when `rondun.app`'s Info.plist says that version.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::ProgramUpdate;

/// How the new app takes the old one's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Swap {
    /// One call swaps the two names (macOS on APFS).
    Exchange,
    /// The old one renamed aside, then the new one moved in.
    Aside,
}

/// The installed app at its path, and the update files beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppBundle {
    path: PathBuf,
}

/// What [`AppBundle::finish`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finished {
    /// Nothing was half done, or what was is cleaned up; the app is as it was.
    Nothing,
    /// A checked new app was waiting, and is now in place: this version.
    MovedIn(String),
}

impl AppBundle {
    /// The app at `path`, such as `~/Applications/rondun.app`.
    pub fn at(path: impl Into<PathBuf>) -> AppBundle {
        AppBundle { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn dir(&self) -> PathBuf {
        self.path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned()
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .map_or_else(|| "rondun.app".into(), |n| n.to_string_lossy().into_owned())
    }

    fn named(&self, suffix: &str) -> PathBuf {
        self.dir().join(format!(".{}{suffix}", self.name()))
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

    fn is_leftover(&self, name: &str, kind: &str) -> bool {
        name.starts_with(&format!(".{}.{kind}-", self.name()))
    }

    fn stamp(&self, version: &str) -> io::Result<PathBuf> {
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
        Ok(self.named(&format!(".update-{version}.stamp")))
    }

    /// The versions the stamps beside the app name, and their files.
    fn stamps(&self) -> io::Result<Vec<(String, PathBuf)>> {
        let prefix = format!(".{}.update-", self.name());
        let mut out = Vec::new();
        let dir = self.dir();
        if !dir.exists() {
            return Ok(out);
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(v) = name
                .strip_prefix(&prefix)
                .and_then(|r| r.strip_suffix(".stamp"))
            {
                out.push((v.to_owned(), entry.path()));
            }
        }
        Ok(out)
    }

    /// Unpacks the `.tar.gz` at `archive` into a new folder beside the app and returns the app
    /// inside it. Nothing in it is trusted until [`AppBundle::place`]; a crash leaves the folder
    /// for [`AppBundle::finish`] to delete.
    pub fn unpack(&self, _held: &ProgramUpdate, archive: &Path) -> io::Result<PathBuf> {
        let part = self.unique("part");
        fs::create_dir_all(&part)?;
        let out = std::process::Command::new(tar())
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(&part)
            .stdin(std::process::Stdio::null())
            .output();
        let failed = match out {
            Ok(o) if o.status.success() => None,
            Ok(o) => Some(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
            Err(e) => Some(e.to_string()),
        };
        let app = part.join(self.name());
        let failed = failed.or_else(|| {
            (!app.join("Contents").join("Info.plist").is_file())
                .then(|| format!("the archive holds no {}", self.name()))
        });
        if let Some(why) = failed {
            let _ = fs::remove_dir_all(&part);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the app's archive doesn't open: {why}"),
            ));
        }
        Ok(app)
    }

    /// Puts the unpacked and checked app in place as `version`: moved to its fixed name beside
    /// the app, then the stamp that says it was checked. From here a crash ends with it in
    /// place. Refuses an app whose Info.plist says another version.
    pub fn place(&self, _held: &ProgramUpdate, unpacked: &Path, version: &str) -> io::Result<()> {
        let stamp = self.stamp(version)?;
        let found = bundle_version(unpacked)?;
        if found != version {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the app says it is {found}, not {version}"),
            ));
        }
        let placed = self.placed();
        if placed.exists() {
            fs::remove_dir_all(&placed)?;
        }
        fs::rename(unpacked, &placed)?;
        crate::sys::sync_dir(&self.dir())?;
        if let Some(part) = unpacked.parent() {
            let _ = fs::remove_dir_all(part);
        }
        crate::replace_file(&stamp, version.as_bytes())
    }

    /// Deletes an unpacked app that won't be placed, with its folder.
    pub fn discard(&self, unpacked: &Path) -> io::Result<()> {
        match unpacked.parent() {
            Some(part) if part.exists() => fs::remove_dir_all(part),
            _ => Ok(()),
        }
    }

    /// Moves the placed app in, and deletes the old one and the stamp: the update is done.
    pub fn swap(&self, _held: &ProgramUpdate) -> io::Result<Finished> {
        self.finish_with(this_system())
    }

    /// Finishes what a crash or a running copy left beside the app: a checked new app is moved
    /// in, anything else deleted. The app's path holds an app before and after, if it held one.
    pub fn finish(&self, _held: &ProgramUpdate) -> io::Result<Finished> {
        self.finish_with(this_system())
    }

    fn finish_with(&self, swap: Swap) -> io::Result<Finished> {
        let dir = self.dir();
        if !dir.exists() {
            return Ok(Finished::Nothing);
        }
        let placed = self.placed();
        let stamps = self.stamps()?;
        let mut done = Finished::Nothing;
        // The newest stamp is the one the last run wrote; there is one unless a run was
        // stopped between writing a stamp and deleting an older one.
        let wanted = stamps
            .iter()
            .map(|(v, _)| v.clone())
            .max_by(|a, b| compare_versions(a, b));
        if let Some(version) = wanted {
            let in_place = bundle_version(&self.path).ok();
            let waiting = bundle_version(&placed).ok();
            if in_place.as_deref() != Some(version.as_str())
                && waiting.as_deref() == Some(version.as_str())
            {
                self.move_in(&placed, swap)?;
                done = Finished::MovedIn(version);
            }
        }
        // No app at its path: a crash between the two renames of `Aside`, with no checked new
        // one to move in. The old one goes back.
        if !self.path.exists()
            && let Some(old) = self.newest_old()?
        {
            fs::rename(&old, &self.path)?;
            crate::sys::sync_dir(&dir)?;
        }
        // Whatever is left is not the app in place: the old copy after a swap, an unchecked new
        // one, half-unpacked folders. Then the stamps, last, so a crash before here is finished
        // again by the next start.
        if placed.exists() {
            fs::remove_dir_all(&placed)?;
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if self.is_leftover(&name, "part") || self.is_leftover(&name, "old") {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        for (_, stamp) in stamps {
            match fs::remove_file(&stamp) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(done)
    }

    fn newest_old(&self) -> io::Result<Option<PathBuf>> {
        let mut olds = Vec::new();
        for entry in fs::read_dir(self.dir())? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if self.is_leftover(&name, "old") {
                olds.push((entry.metadata()?.modified()?, entry.path()));
            }
        }
        olds.sort();
        Ok(olds.pop().map(|(_, p)| p))
    }

    /// The checked new app at `placed` takes the app's path.
    fn move_in(&self, placed: &Path, swap: Swap) -> io::Result<()> {
        let dir = self.dir();
        if !self.path.exists() {
            fs::rename(placed, &self.path)?;
        } else if swap == Swap::Exchange && crate::sys::exchange(placed, &self.path)? {
            // `placed` now holds the old app; the caller deletes it.
        } else {
            fs::rename(&self.path, self.unique("old"))?;
            fs::rename(placed, &self.path)?;
        }
        crate::sys::sync_dir(&dir)
    }
}

fn this_system() -> Swap {
    if cfg!(target_os = "macos") {
        Swap::Exchange
    } else {
        Swap::Aside
    }
}

/// The program that unpacks the app's archive: the system's own.
fn tar() -> &'static str {
    if Path::new("/usr/bin/tar").exists() {
        "/usr/bin/tar"
    } else {
        "tar"
    }
}

/// `a` against `b` as versions (`0.1.10` after `0.1.9`); text that isn't one sorts first.
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parse =
        |v: &str| -> Vec<u64> { v.split(['.', '-']).filter_map(|n| n.parse().ok()).collect() };
    parse(a).cmp(&parse(b)).then_with(|| a.cmp(b))
}

/// The version an app says it is: its Info.plist's `CFBundleShortVersionString`.
pub fn bundle_version(app: &Path) -> io::Result<String> {
    let text = fs::read_to_string(app.join("Contents").join("Info.plist"))?;
    plist_string(&text, "CFBundleShortVersionString").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} names no version", app.display()),
        )
    })
}

/// The string after `<key>{key}</key>` in an XML property list.
fn plist_string(text: &str, key: &str) -> Option<String> {
    let after = text.split(&format!("<key>{key}</key>")).nth(1)?;
    let rest = after.trim_start().strip_prefix("<string>")?;
    let value = rest.split("</string>").next()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Opens the app at `bundle` once the process `pid` has ended: a small detached helper waits
/// for it (at most a minute), then asks the system to open the app. `env` is passed to the new
/// app. macOS only; elsewhere it fails with `Unsupported`.
pub fn relaunch_after_exit(bundle: &Path, pid: u32, env: &[(String, String)]) -> io::Result<()> {
    crate::sys::relaunch_after_exit(bundle, pid, env)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    pub(crate) fn info_plist(version: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?>\n<plist version=\"1.0\">\n<dict>\n  <key>CFBundleName</key>\n  <string>rondun</string>\n  <key>CFBundleShortVersionString</key>\n  <string>{version}</string>\n</dict>\n</plist>\n"
        )
    }

    fn make_app(at: &Path, version: &str) {
        fs::create_dir_all(at.join("Contents").join("MacOS")).unwrap();
        fs::write(at.join("Contents").join("Info.plist"), info_plist(version)).unwrap();
        fs::write(
            at.join("Contents").join("MacOS").join("rondun-desktop"),
            version,
        )
        .unwrap();
    }

    struct Setup {
        _dir: TestDir,
        apps: PathBuf,
        command: PathBuf,
        bundle: AppBundle,
    }

    fn setup(name: &str) -> Setup {
        let dir = TestDir::new(name);
        let apps = dir.path().join("Applications");
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let command = bin.join("rondun");
        fs::write(&command, b"v1").unwrap();
        make_app(&apps.join("rondun.app"), "0.1.2");
        Setup {
            bundle: AppBundle::at(apps.join("rondun.app")),
            apps,
            command,
            _dir: dir,
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn archive(s: &Setup, version: &str) -> PathBuf {
        let src = s.apps.parent().unwrap().join(format!("src-{version}"));
        make_app(&src.join("rondun.app"), version);
        let file = s
            .apps
            .parent()
            .unwrap()
            .join(format!("app-{version}.tar.gz"));
        let ok = std::process::Command::new(tar())
            .arg("-czf")
            .arg(&file)
            .arg("-C")
            .arg(&src)
            .arg("rondun.app")
            .status()
            .unwrap()
            .success();
        assert!(ok);
        file
    }

    #[test]
    fn the_version_is_read_from_info_plist() {
        assert_eq!(
            plist_string(&info_plist("0.1.3"), "CFBundleShortVersionString").as_deref(),
            Some("0.1.3")
        );
        // As desktop/packaging/macos/Info.plist lays it out: two-space indents, one per line.
        let packaged = "<dict>\n  <key>CFBundleVersion</key>\n  <string>9</string>\n  <key>CFBundleShortVersionString</key>\n  <string>@VERSION@</string>\n</dict>";
        assert_eq!(
            plist_string(packaged, "CFBundleShortVersionString").as_deref(),
            Some("@VERSION@")
        );
        assert_eq!(
            plist_string("<dict></dict>", "CFBundleShortVersionString"),
            None
        );
    }

    #[test]
    fn an_update_leaves_only_the_new_app() {
        for swap in [Swap::Exchange, Swap::Aside] {
            let s = setup("bundle-all");
            let held = ProgramUpdate::try_begin(&s.command).unwrap().unwrap();
            let app = s.bundle.unpack(&held, &archive(&s, "0.1.3")).unwrap();
            s.bundle.place(&held, &app, "0.1.3").unwrap();
            assert_eq!(
                bundle_version(s.bundle.path()).unwrap(),
                "0.1.2",
                "placed, not yet in"
            );
            assert_eq!(
                s.bundle.finish_with(swap).unwrap(),
                Finished::MovedIn("0.1.3".into())
            );
            assert_eq!(
                bundle_version(s.bundle.path()).unwrap(),
                "0.1.3",
                "{swap:?}"
            );
            assert_eq!(files(&s.apps), ["rondun.app"], "{swap:?}");
        }
    }

    #[test]
    fn an_app_that_says_another_version_is_not_placed() {
        let s = setup("bundle-ver");
        let held = ProgramUpdate::try_begin(&s.command).unwrap().unwrap();
        let app = s.bundle.unpack(&held, &archive(&s, "0.1.4")).unwrap();
        let e = s.bundle.place(&held, &app, "0.1.3").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        s.bundle.discard(&app).unwrap();
        assert_eq!(s.bundle.swap(&held).unwrap(), Finished::Nothing);
        assert_eq!(bundle_version(s.bundle.path()).unwrap(), "0.1.2");
        assert_eq!(files(&s.apps), ["rondun.app"]);
    }

    #[test]
    fn an_archive_without_the_app_is_refused() {
        let s = setup("bundle-bad");
        let held = ProgramUpdate::try_begin(&s.command).unwrap().unwrap();
        let junk = s.apps.parent().unwrap().join("junk.tar.gz");
        fs::write(&junk, b"not an archive").unwrap();
        assert!(s.bundle.unpack(&held, &junk).is_err());
        assert_eq!(files(&s.apps), ["rondun.app"], "its folder is gone too");
    }

    /// Each state a crash can leave, built by hand, for both ways of swapping: the app's path
    /// holds an app in every one where it held one before (never neither), and the next start
    /// leaves exactly one app, the new one once it was checked and placed.
    #[test]
    fn a_crash_at_each_step_leaves_one_app_and_the_next_start_finishes() {
        for swap in [Swap::Exchange, Swap::Aside] {
            // (step, the version in place after the next start)
            for (step, after) in [
                ("unpacking", "0.1.2"),
                ("moved-not-stamped", "0.1.2"),
                ("placed", "0.1.3"),
                ("exchanged", "0.1.3"),
                ("aside", "0.1.3"),
                ("aside-old-only", "0.1.2"),
                ("in-not-cleaned", "0.1.3"),
            ] {
                let s = setup("bundle-crash");
                let app = s.bundle.path().to_owned();
                let new = s.apps.join(".rondun.app.new");
                let stamp = s.apps.join(".rondun.app.update-0.1.3.stamp");
                let old = s.apps.join(".rondun.app.old-1-2-3");
                match step {
                    "unpacking" => {
                        make_app(&s.apps.join(".rondun.app.part-1-2-3/rondun.app"), "0.1.3")
                    }
                    "moved-not-stamped" => make_app(&new, "0.1.3"),
                    "placed" => {
                        make_app(&new, "0.1.3");
                        fs::write(&stamp, "0.1.3").unwrap();
                    }
                    // RENAME_SWAP done: the new app in place, the old under the new's name.
                    "exchanged" => {
                        fs::rename(&app, s.apps.join("tmp")).unwrap();
                        make_app(&app, "0.1.3");
                        fs::rename(s.apps.join("tmp"), &new).unwrap();
                        fs::write(&stamp, "0.1.3").unwrap();
                    }
                    // Between the two renames of Aside: no app at its path for a moment.
                    "aside" => {
                        fs::rename(&app, &old).unwrap();
                        make_app(&new, "0.1.3");
                        fs::write(&stamp, "0.1.3").unwrap();
                    }
                    "aside-old-only" => fs::rename(&app, &old).unwrap(),
                    "in-not-cleaned" => {
                        fs::rename(&app, &old).unwrap();
                        make_app(&app, "0.1.3");
                        fs::write(&stamp, "0.1.3").unwrap();
                    }
                    _ => unreachable!(),
                }
                let may_be_away = matches!(step, "aside" | "aside-old-only");
                assert!(
                    may_be_away || app.join("Contents/Info.plist").is_file(),
                    "{step}: an app is at its path while stopped"
                );
                // The next start.
                let held = ProgramUpdate::try_begin(&s.command).unwrap().unwrap();
                s.bundle.finish_with(swap).unwrap();
                drop(held);
                assert_eq!(bundle_version(&app).unwrap(), after, "{swap:?} {step}");
                assert_eq!(files(&s.apps), ["rondun.app"], "{swap:?} {step}");
                // And again: nothing more to do.
                assert_eq!(s.bundle.finish_with(swap).unwrap(), Finished::Nothing);
            }
        }
    }

    /// The real steps one by one, each followed by a stop and the next start: the app's path
    /// holds an app after every step, and the next start ends with exactly one app.
    #[test]
    fn the_steps_one_by_one_never_leave_the_path_empty() {
        for stop_after in 0..3 {
            let s = setup("bundle-steps");
            let held = ProgramUpdate::try_begin(&s.command).unwrap().unwrap();
            let app = s.bundle.unpack(&held, &archive(&s, "0.1.3")).unwrap();
            assert!(s.bundle.path().join("Contents/Info.plist").is_file());
            if stop_after >= 1 {
                s.bundle.place(&held, &app, "0.1.3").unwrap();
                assert!(s.bundle.path().join("Contents/Info.plist").is_file());
            }
            if stop_after >= 2 {
                s.bundle.swap(&held).unwrap();
                assert!(s.bundle.path().join("Contents/Info.plist").is_file());
            }
            drop(held);
            let held = ProgramUpdate::try_begin(&s.command).unwrap().unwrap();
            s.bundle.finish(&held).unwrap();
            let want = if stop_after >= 1 { "0.1.3" } else { "0.1.2" };
            assert_eq!(
                bundle_version(s.bundle.path()).unwrap(),
                want,
                "{stop_after}"
            );
            assert_eq!(files(&s.apps), ["rondun.app"], "{stop_after}");
        }
    }

    #[test]
    fn a_first_app_is_moved_in_where_there_was_none() {
        let s = setup("bundle-first");
        fs::remove_dir_all(s.bundle.path()).unwrap();
        let held = ProgramUpdate::try_begin(&s.command).unwrap().unwrap();
        let app = s.bundle.unpack(&held, &archive(&s, "0.1.3")).unwrap();
        s.bundle.place(&held, &app, "0.1.3").unwrap();
        assert_eq!(
            s.bundle.swap(&held).unwrap(),
            Finished::MovedIn("0.1.3".into())
        );
        assert_eq!(bundle_version(s.bundle.path()).unwrap(), "0.1.3");
    }

    #[test]
    fn other_files_beside_the_app_are_left_alone() {
        let s = setup("bundle-other");
        make_app(&s.apps.join("Other.app"), "9.9.9");
        fs::write(s.apps.join(".rondun.app.notes"), b"x").unwrap();
        let held = ProgramUpdate::try_begin(&s.command).unwrap().unwrap();
        let app = s.bundle.unpack(&held, &archive(&s, "0.1.3")).unwrap();
        s.bundle.place(&held, &app, "0.1.3").unwrap();
        s.bundle.swap(&held).unwrap();
        assert_eq!(
            files(&s.apps),
            [".rondun.app.notes", "Other.app", "rondun.app"]
        );
    }

    #[test]
    fn a_version_must_be_a_version() {
        let s = setup("bundle-badver");
        let held = ProgramUpdate::try_begin(&s.command).unwrap().unwrap();
        let app = s.bundle.unpack(&held, &archive(&s, "0.1.3")).unwrap();
        for bad in ["", "../x", "1 2"] {
            assert_eq!(
                s.bundle.place(&held, &app, bad).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }
}
