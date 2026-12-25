//! Files written whole, under a lock (plan 01, section 2 "Two tools writing at once"; plan 05,
//! 9.1 "Writing a file whole").
//!
//! A file is never written in place: the new bytes go to a temporary file in the same folder,
//! which is flushed to disk and then renamed over the old one. A reader sees the old file or the
//! new one, never half of each, and a crash leaves the old file and a stray temporary one.
//!
//! On Windows a rename fails while another program has the file open, which tools and antivirus
//! do for a moment. [`replace_file`] retries for up to a second, then changes nothing and fails
//! with [`std::io::ErrorKind::ResourceBusy`] ([`is_busy`]).
//!
//! Locks are taken on a separate `.lock` file, never on the file itself: on Windows a lock keeps
//! others from reading the locked bytes. A lock goes away when its process ends, however it ends.

use crate::{Folders, Os};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long [`replace_file`] retries a busy file.
const BUSY_RETRY: Duration = Duration::from_secs(1);

/// Whether an error means the file was busy: in use by another program, or locked by another
/// rondun process for longer than the caller waited.
pub fn is_busy(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::ResourceBusy
}

fn busy(path: &Path, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::ResourceBusy,
        format!("{} {why}; try again", path.display()),
    )
}

fn temporary_beside(path: &Path) -> io::Result<PathBuf> {
    static N: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no file name", path.display()),
        )
    })?;
    let n = N.fetch_add(1, Ordering::Relaxed);
    let mut tmp = std::ffi::OsString::from(".");
    tmp.push(name);
    tmp.push(format!(".{}-{n}.tmp", std::process::id()));
    Ok(path.with_file_name(tmp))
}

/// New bytes for a file, flushed to disk in a temporary one beside it, which goes away with this
/// unless it took the place.
struct Beside(PathBuf);

impl Beside {
    fn write(path: &Path, bytes: &[u8], private: bool) -> io::Result<Beside> {
        let beside = Beside(temporary_beside(path)?);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        crate::sys::private_file_options(&mut options, private);
        let mut file = options.open(&beside.0)?;
        if !private {
            // Keep the mode of the file it replaces (a settings file stays as the person set it).
            if let Ok(meta) = fs::metadata(path) {
                crate::sys::copy_mode(&file, &meta)?;
            }
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(beside)
    }

    /// Renames it over `path`.
    fn take_the_place_of(&self, path: &Path) -> io::Result<()> {
        crate::sys::before_replace(path)?;
        let start = Instant::now();
        loop {
            match fs::rename(&self.0, path) {
                Ok(()) => break,
                Err(e) if crate::sys::rename_may_succeed_later(&e) => {
                    if start.elapsed() >= BUSY_RETRY {
                        return Err(busy(path, "is in use by another program"));
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => return Err(e),
            }
        }
        sync_folder_of(path)
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn sync_folder_of(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), crate::sys::sync_dir)
}

fn replace(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    Beside::write(path, bytes, private)?.take_the_place_of(path)
}

/// Replaces `path` with `bytes`, whole: a temporary file beside it, flushed, then renamed. The
/// replaced file's mode is kept. A busy file on Windows is retried for a second, then the call
/// fails with [`is_busy`] and the file is as it was.
///
/// This takes no lock. To read, change and write a file that another process may write too, use
/// [`edit_file`].
pub fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace(path, bytes, false)
}

/// [`replace_file`], but only while `path` still holds `old`; `None`: while no file is there.
/// `false`: another program saved it since `old` was read, and what it saved is there.
///
/// `path` is read again once the new bytes are on the disk, right before they take the place. On
/// macOS the two files change places in one step, so what came out is read too, and a save of that
/// last moment is put back. Elsewhere such a save is lost.
pub fn replace_file_if(path: &Path, bytes: &[u8], old: Option<&[u8]>) -> io::Result<bool> {
    replace_if(path, bytes, old, || {})
}

/// [`replace_file_if`]. `last_moment` runs between the last look at `path` and the change.
fn replace_if(
    path: &Path,
    bytes: &[u8],
    old: Option<&[u8]>,
    last_moment: impl FnOnce(),
) -> io::Result<bool> {
    let holds = |path: &Path, wanted: Option<&[u8]>| match fs::read(path) {
        Ok(now) => Ok(wanted == Some(now.as_slice())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(wanted.is_none()),
        Err(e) => Err(e),
    };
    let beside = Beside::write(path, bytes, false)?;
    if !holds(path, old)? {
        return Ok(false);
    }
    last_moment();
    let swapped = match old {
        Some(_) => crate::sys::exchange(&beside.0, path),
        None => Ok(false),
    };
    match swapped {
        Ok(true) => {}
        Ok(false) => return beside.take_the_place_of(path).map(|()| true),
        // It was taken away.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    }
    // Whoever had the file open at that moment writes into what came out, and is done by now.
    let on_disk = sync_folder_of(path);
    // It is somebody's save, unless it is known to be the old file.
    let is_old = holds(&beside.0, old).unwrap_or(false);
    if !is_old {
        let put_back = || -> io::Result<()> {
            crate::sys::exchange(&beside.0, path)?;
            // Saved once more, over the new bytes: that later save is the one that stays.
            if !holds(&beside.0, Some(bytes))? {
                crate::sys::exchange(&beside.0, path)?;
            }
            sync_folder_of(path)
        };
        if let Err(e) = put_back() {
            // The save is in the temporary file, and must not go away with it.
            std::mem::forget(beside);
            return Err(e);
        }
    }
    on_disk.map(|()| is_old)
}

/// [`replace_file`] for a file only this user may read: mode `0600` on Unix. On Windows files
/// under the user's profile already are.
pub fn replace_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace(path, bytes, true)
}

/// Puts the file at `from` in place of `path` by renaming it: for a file too big to hold in
/// memory, written beside `path` first (a part file of a download, flushed by its writer).
/// `path` keeps its mode when it existed; a busy file on Windows is retried for a second, then the
/// call fails with [`is_busy`] and both files are as they were. `from` must be on the same
/// filesystem as `path`.
pub fn replace_file_with(path: &Path, from: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::metadata(path) {
        let file = OpenOptions::new().write(true).open(from)?;
        crate::sys::copy_mode(&file, &meta)?;
        file.sync_all()?;
    } else {
        OpenOptions::new().write(true).open(from)?.sync_all()?;
    }
    crate::sys::before_replace(path)?;
    let start = Instant::now();
    loop {
        match fs::rename(from, path) {
            Ok(()) => break,
            Err(e) if crate::sys::rename_may_succeed_later(&e) => {
                if start.elapsed() >= BUSY_RETRY {
                    return Err(busy(path, "is in use by another program"));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(e),
        }
    }
    if let Some(parent) = path.parent() {
        crate::sys::sync_dir(parent)?;
    }
    Ok(())
}

/// Moves the file at `from` to `to` by a rename: for a file whose bytes must never be lost, such
/// as a file with changes not sent moved aside before another takes its place. An existing `to`
/// is never replaced: the call fails with [`io::ErrorKind::AlreadyExists`]. The folders of `to`
/// are made. A busy file on Windows is retried for a second, then the call fails with
/// [`is_busy`] and nothing moved. Both paths must be on one filesystem.
pub fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (long_path(from), long_path(to));
    if fs::symlink_metadata(&to).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is there already", to.display()),
        ));
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    rename_retrying(&from, &to)
}

/// Changes the letter case of a file's or folder's name (`Notes.md` to `notes.md`) by a rename,
/// which a file system that folds letter case needs: there the two names are one file, and
/// deleting the old name deletes it. Fails with [`io::ErrorKind::InvalidInput`] when the two
/// paths differ by more than letter case. A busy file on Windows is retried for a second, then
/// the call fails with [`is_busy`] and nothing moved.
pub fn rename_letter_case(from: &Path, to: &Path) -> io::Result<()> {
    let fold = |p: &Path| p.to_string_lossy().to_lowercase();
    if fold(from) != fold(to) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} and {} differ by more than letter case",
                from.display(),
                to.display()
            ),
        ));
    }
    rename_retrying(&long_path(from), &long_path(to))
}

/// A rename, retried for a second while the file is busy (Windows), then its folder synced.
fn rename_retrying(from: &Path, to: &Path) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match fs::rename(from, to) {
            Ok(()) => break,
            Err(e) if crate::sys::rename_may_succeed_later(&e) => {
                if start.elapsed() >= BUSY_RETRY {
                    return Err(busy(from, "is in use by another program"));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(e),
        }
    }
    if let Some(parent) = to.parent() {
        crate::sys::sync_dir(parent)?;
    }
    Ok(())
}

/// Reads `path` (`None` when it doesn't exist), passes the bytes to `change`, and writes back what
/// it returns, all under the lock at `lock`. `change` returns the new bytes, or `None` to leave the
/// file alone, and a value for the caller. Another process that edits the same file with the same
/// lock waits up to `wait`; after that the call fails with [`is_busy`] and nothing is written.
pub fn edit_file<T, E>(
    path: &Path,
    lock: &Path,
    wait: Duration,
    change: impl FnOnce(Option<&[u8]>) -> Result<(Option<Vec<u8>>, T), E>,
) -> Result<T, E>
where
    E: From<io::Error>,
{
    let _held = FileLock::acquire(lock, wait)?;
    let old = match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let (new, value) = change(old.as_deref())?;
    if let Some(new) = new
        && old.as_deref() != Some(new.as_slice())
    {
        replace_file(path, &new)?;
    }
    Ok(value)
}

/// An exclusive lock on a lock file, held until dropped or until the process ends.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
    path: PathBuf,
}

impl FileLock {
    fn open(path: &Path) -> io::Result<File> {
        if let Some(parent) = path.parent() {
            make_private_dir(parent)?;
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
    }

    /// Takes the lock if it is free now.
    pub fn try_acquire(path: &Path) -> io::Result<Option<FileLock>> {
        let file = FileLock::open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(FileLock {
                _file: file,
                path: path.to_owned(),
            })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    /// Takes the lock, waiting up to `wait`. After that it fails with [`is_busy`].
    pub fn acquire(path: &Path, wait: Duration) -> io::Result<FileLock> {
        let file = FileLock::open(path)?;
        let start = Instant::now();
        let mut pause = Duration::from_millis(1);
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(FileLock {
                        _file: file,
                        path: path.to_owned(),
                    });
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) => return Err(e),
            }
            let spent = start.elapsed();
            if spent >= wait {
                return Err(busy(path, "is locked by another rondun process"));
            }
            std::thread::sleep(pause.min(wait - spent));
            pause = (pause * 2).min(Duration::from_millis(20));
        }
    }

    /// The lock file's path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// One core per person: a lock on [`Folders::core_lock`], held for the core's whole life. The
/// socket may only be bound while it is held ([`crate::socket::CoreListener::bind`]).
#[derive(Debug)]
pub struct CoreLock(FileLock);

impl CoreLock {
    /// Takes the lock if no other core holds it, without waiting. `None`: a core already runs.
    /// The holder writes its process id and start time into the lock file, so [`stop_core`]
    /// can name it while it holds the lock, and only then.
    pub fn try_acquire(folders: &Folders) -> io::Result<Option<CoreLock>> {
        make_private_dir(folders.run())?;
        let Some(lock) = FileLock::try_acquire(&folders.core_lock())? else {
            return Ok(None);
        };
        let me = std::process::id();
        let started = crate::process_info(me).map_or(0, |p| p.started);
        let mut file = &lock._file;
        file.set_len(0)?;
        file.write_all(format!("{me} {started}\n").as_bytes())?;
        Ok(Some(CoreLock(lock)))
    }

    /// The lock file's path.
    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

/// How [`stop_core`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreStop {
    /// No core held the lock.
    NotRunning,
    /// The core was asked to stop and let its lock go.
    Stopped,
    /// A core holds the lock and is still running: it couldn't be named or asked, or it didn't
    /// stop within the wait.
    StillRunning,
}

/// Asks the core that holds [`Folders::core_lock`] to stop, as Ctrl-C would, and waits at most
/// `wait` for it to let the lock go. The process is the one the lock file names, and only when
/// its start time matches, so a reused process id is never signalled. Not on Windows.
pub fn stop_core(folders: &Folders, wait: Duration) -> io::Result<CoreStop> {
    let path = folders.core_lock();
    if !path.exists() {
        return Ok(CoreStop::NotRunning);
    }
    if FileLock::try_acquire(&path)?.is_some() {
        return Ok(CoreStop::NotRunning);
    }
    let text = fs::read_to_string(&path).unwrap_or_default();
    let mut words = text.split_whitespace().map(str::parse::<u64>);
    let (Some(Ok(pid)), Some(Ok(started))) = (words.next(), words.next()) else {
        return Ok(CoreStop::StillRunning);
    };
    let Ok(pid) = u32::try_from(pid) else {
        return Ok(CoreStop::StillRunning);
    };
    match crate::process_info(pid) {
        Some(p) if p.started == started => {}
        _ => return Ok(CoreStop::StillRunning),
    }
    crate::sys::interrupt(pid)?;
    let start = Instant::now();
    loop {
        if FileLock::try_acquire(&path)?.is_some() {
            return Ok(CoreStop::Stopped);
        }
        if start.elapsed() >= wait {
            return Ok(CoreStop::StillRunning);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Paths longer than this many UTF-16 units get the `\\?\` form on Windows. Windows' old limit
/// is 260 with the file name; 240 leaves room for the temporary name [`replace_file`] makes.
const LONG_PATH: usize = 240;

/// `path` in a form this system can open whatever its length (plan 07, 5.7). On Windows a path
/// longer than 240 characters gets `\\?\` in front (`\\?\UNC\` for a share), so the old
/// 260-character limit doesn't apply; such a path must be absolute, and its `/` become `\`.
/// Elsewhere, and for a short or relative path, it is returned as it is.
pub fn long_path(path: &Path) -> PathBuf {
    match long_path_text(Os::current(), &path.to_string_lossy()) {
        Some(long) => PathBuf::from(long),
        None => path.to_owned(),
    }
}

/// The text of [`long_path`] for `os`, or `None` when the path stays as it is. Pure, so every
/// system's rule is tested on any of them.
fn long_path_text(os: Os, text: &str) -> Option<String> {
    if os != Os::Windows || text.encode_utf16().count() <= LONG_PATH {
        return None;
    }
    let text = text.replace('/', "\\");
    if text.starts_with(r"\\?\") || text.starts_with(r"\\.\") {
        return None;
    }
    if let Some(share) = text.strip_prefix(r"\\") {
        return Some(format!(r"\\?\UNC\{share}"));
    }
    let b = text.as_bytes();
    let absolute = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    absolute.then(|| format!(r"\\?\{text}"))
}

/// Deletes a folder and everything in it, as [`fs::remove_dir_all`] does, also when files in it
/// are read-only. Git marks its object files read-only, and Windows deletes such a file only
/// with a flag that Windows 10 before 1809, a FAT disk or Wine don't take: there the read-only
/// marks are cleared and the delete tried once more. Links inside are deleted, never followed.
pub fn remove_tree(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    match fs::remove_dir_all(path) {
        Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
            clear_read_only(path)?;
            fs::remove_dir_all(path)
        }
        other => other,
    }
}

fn clear_read_only(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            clear_read_only(&entry?.path())?;
        }
    }
    let mut p = meta.permissions();
    if p.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        fs::set_permissions(path, p)?;
    }
    Ok(())
}

/// The real path of an existing file or folder: links followed, `.` and `..` gone, as
/// [`fs::canonicalize`] gives it, but on Windows without the `\\?\` in front when the path can
/// do without it (a drive or share path of at most 240 characters with no name Windows reserves).
/// Windows' own answer always has it, and git, the tools and people don't read that form: a
/// repository's key made from it would never match the folder a tool names.
pub fn canonical_path(path: &Path) -> io::Result<PathBuf> {
    let real = fs::canonicalize(path)?;
    Ok(
        match short_path_text(Os::current(), &real.to_string_lossy()) {
            Some(short) => PathBuf::from(short),
            None => real,
        },
    )
}

/// The text of a `\\?\` path without that prefix, for [`canonical_path`]; `None` when it stays
/// as it is. Pure, so the rule is tested on every system.
fn short_path_text(os: Os, text: &str) -> Option<String> {
    if os != Os::Windows {
        return None;
    }
    let (short, rest) = if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        (format!(r"\\{share}"), share)
    } else {
        let rest = text.strip_prefix(r"\\?\")?;
        let b = rest.as_bytes();
        let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
        if !drive {
            return None;
        }
        (rest.to_owned(), &rest[3..])
    };
    if short.encode_utf16().count() > LONG_PATH || rest.contains('/') {
        return None;
    }
    let reserved = |name: &str| {
        let stem = name
            .split('.')
            .next()
            .unwrap_or(name)
            .trim_end()
            .to_ascii_uppercase();
        matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
    };
    let plain = rest.split('\\').filter(|n| !n.is_empty()).all(|name| {
        name != "."
            && name != ".."
            && !name.ends_with('.')
            && !name.ends_with(' ')
            && !reserved(name)
    });
    plain.then_some(short)
}

/// The filesystem a file or folder is on, to tell a mount point inside a folder (plan 07, 5.3).
/// `None` on Windows, where a mount point inside a folder is a reparse point and reads as a link.
pub fn device_of(meta: &fs::Metadata) -> Option<u64> {
    crate::sys::device_of(meta)
}

/// The number the filesystem gave a file (its inode): another file put in its place has another
/// one. `None` on Windows, which gives it only with unstable APIs.
pub fn file_number(meta: &fs::Metadata) -> Option<u64> {
    crate::sys::file_number(meta)
}

/// Whether a file may be run as a program. `None` on Windows, which has no such bit: there the
/// caller keeps the bit it knew (plan 07, 5.7).
pub fn is_executable(meta: &fs::Metadata) -> Option<bool> {
    crate::sys::is_executable(meta)
}

/// Sets or clears the run bits of a file, where it has read bits (`0644` becomes `0755`). Does
/// nothing on Windows.
pub fn set_executable(path: &Path, on: bool) -> io::Result<()> {
    crate::sys::set_executable(path, on)
}

/// Makes a symbolic link at `link` to `target`. Tests use it to check links are never followed;
/// on Windows it fails without the right to make links.
pub fn make_link(target: &Path, link: &Path) -> io::Result<()> {
    crate::sys::make_link(target, link)
}

/// Creates a folder and its parents, with mode `0700` on Unix for the folder itself. On Windows a
/// folder under the user's profile is already private to them; its access list isn't changed.
pub fn make_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    crate::sys::make_private(path)
}

/// Lets a script be run as a program: mode `0755` on Unix. On Windows git runs hooks through its
/// own shell, so nothing changes.
pub fn make_runnable(path: &Path) -> io::Result<()> {
    crate::sys::make_runnable(path)
}

/// Whether only this user can read `path`, for `doctor`. Unix: no read, write or run bit for the
/// group or others. Windows: every entry of the access list that allows something names this
/// user, SYSTEM or Administrators (plan 05, 9.1). `None` is kept for a system where this can't
/// be told.
pub fn is_private(path: &Path) -> io::Result<Option<bool>> {
    crate::sys::is_private(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn replace_writes_the_whole_file_and_leaves_no_temporary() {
        let dir = TestDir::new("replace");
        let file = dir.path().join("settings.json");
        replace_file(&file, b"one").unwrap();
        replace_file(&file, b"two\r\nlines\r\n").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"two\r\nlines\r\n");
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("settings.json")]);
    }

    #[test]
    fn a_file_that_another_program_saved_is_not_replaced() {
        let dir = TestDir::new("replace-if");
        let file = dir.path().join("plan.md");
        let names = || -> Vec<std::ffi::OsString> {
            let all = fs::read_dir(dir.path()).unwrap();
            all.map(|e| e.unwrap().file_name()).collect()
        };
        assert!(replace_file_if(&file, b"one", None).unwrap());
        assert!(
            !replace_file_if(&file, b"two", None).unwrap(),
            "it is there"
        );
        assert!(!replace_file_if(&file, b"two", Some(b"zero")).unwrap());
        assert_eq!(fs::read(&file).unwrap(), b"one");
        assert!(replace_file_if(&file, b"two", Some(b"one")).unwrap());
        assert_eq!(fs::read(&file).unwrap(), b"two");
        assert_eq!(names(), ["plan.md"]);

        // It is taken away in the last moment, or before.
        let gone = replace_if(&file, b"three", Some(b"two"), || {
            fs::remove_file(&file).unwrap();
        });
        if Os::current() == Os::MacOs {
            assert!(!gone.unwrap());
            assert!(names().is_empty());
        }
        let _ = fs::remove_file(&file);
        assert!(!replace_file_if(&file, b"three", Some(b"two")).unwrap());
        assert!(names().is_empty());
    }

    #[test]
    fn a_save_in_the_last_moment_is_put_back() {
        // Only there two files change places in one step.
        if Os::current() != Os::MacOs {
            return;
        }
        let dir = TestDir::new("replace-last-moment");
        let file = dir.path().join("plan.md");
        let beside = dir.path().join("editor");
        fs::write(&file, b"one").unwrap();
        let saved = |text: &[u8]| {
            fs::write(&beside, text).unwrap();
            fs::rename(&beside, &file).unwrap();
        };
        assert!(!replace_if(&file, b"two", Some(b"one"), || saved(b"typed")).unwrap());
        assert_eq!(fs::read(&file).unwrap(), b"typed");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        // In place, as some editors write.
        let in_place = || fs::write(&file, b"typed more").unwrap();
        assert!(!replace_if(&file, b"two", Some(b"typed"), in_place).unwrap());
        assert_eq!(fs::read(&file).unwrap(), b"typed more");
    }

    #[test]
    fn a_file_moved_aside_never_replaces_another() {
        let dir = TestDir::new("move-file");
        let file = dir.path().join("clip.mp4");
        let aside = dir.path().join("deep").join("clip (this machine).mp4");
        fs::write(&file, b"mine").unwrap();
        move_file(&file, &aside).unwrap();
        assert_eq!(fs::read(&aside).unwrap(), b"mine");
        assert!(!file.exists());
        // A file at the target stays, and so does the one to move.
        fs::write(&file, b"other").unwrap();
        let e = move_file(&file, &aside).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&aside).unwrap(), b"mine");
        assert_eq!(fs::read(&file).unwrap(), b"other");
        // A file gone meanwhile is said as such.
        let gone = dir.path().join("gone.mp4");
        let e = move_file(&gone, &dir.path().join("x.mp4")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_name_changes_its_letter_case_and_nothing_else() {
        let dir = TestDir::new("letter-case");
        let file = dir.path().join("Notes.md");
        fs::write(&file, b"notes").unwrap();
        let lower = dir.path().join("notes.md");
        rename_letter_case(&file, &lower).unwrap();
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["notes.md"]);
        let e = rename_letter_case(&lower, &dir.path().join("other.md")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read(&lower).unwrap(), b"notes");
    }

    #[test]
    fn a_file_written_beside_takes_the_place_of_another() {
        let dir = TestDir::new("replace-with");
        let file = dir.path().join("video.mp4");
        let part = dir.path().join(".video.mp4.part");
        fs::write(&file, b"old").unwrap();
        fs::write(&part, b"new bytes").unwrap();
        replace_file_with(&file, &part).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new bytes");
        assert!(!part.exists());
        // A new path is made, and a missing part changes nothing.
        let other = dir.path().join("other.mp4");
        fs::write(&part, b"more").unwrap();
        replace_file_with(&other, &part).unwrap();
        assert_eq!(fs::read(&other).unwrap(), b"more");
        assert!(replace_file_with(&file, &part).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"new bytes");
    }

    #[test]
    fn a_failed_replace_changes_nothing() {
        let dir = TestDir::new("replace-fail");
        // The target is a folder: the rename fails, the temporary file is removed.
        let target = dir.path().join("folder");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("inside"), b"x").unwrap();
        assert!(replace_file(&target, b"new").is_err());
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("folder")]);
    }

    #[cfg(unix)]
    #[test]
    fn replace_keeps_the_mode_and_private_files_are_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TestDir::new("mode");
        let file = dir.path().join("s.json");
        fs::write(&file, b"a").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        replace_file(&file, b"b").unwrap();
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let secret = dir.path().join("token");
        replace_private_file(&secret, b"t").unwrap();
        assert_eq!(
            fs::metadata(&secret).unwrap().permissions().mode() & 0o777,
            0o600
        );
        make_private_dir(&dir.path().join("p")).unwrap();
        assert_eq!(is_private(&dir.path().join("p")).unwrap(), Some(true));
    }

    #[test]
    fn a_long_windows_path_gets_the_long_form_and_others_stay() {
        let long = format!(r"C:\Users\ana\rondun\projects\shop\{}", "a".repeat(240));
        assert_eq!(
            long_path_text(Os::Windows, &long),
            Some(format!(r"\\?\{long}"))
        );
        let mixed = format!("C:/Users/ana/{}", "b".repeat(240));
        assert_eq!(
            long_path_text(Os::Windows, &mixed),
            Some(format!(r"\\?\C:\Users\ana\{}", "b".repeat(240)))
        );
        let share = format!(r"\\server\share\{}", "c".repeat(240));
        assert_eq!(
            long_path_text(Os::Windows, &share),
            Some(format!(r"\\?\UNC\server\share\{}", "c".repeat(240)))
        );
        let already = format!(r"\\?\C:\{}", "d".repeat(240));
        assert_eq!(long_path_text(Os::Windows, &already), None);
        assert_eq!(long_path_text(Os::Windows, &"e".repeat(300)), None);
        assert_eq!(long_path_text(Os::Windows, r"C:\Users\ana\short.md"), None);
        assert_eq!(
            long_path_text(Os::MacOs, &format!("/{}", "f".repeat(300))),
            None
        );
        assert_eq!(
            long_path_text(Os::Linux, &format!("/{}", "f".repeat(300))),
            None
        );
    }

    #[test]
    fn a_canonical_windows_path_loses_its_prefix_when_it_can() {
        let w = |t: &str| short_path_text(Os::Windows, t);
        assert_eq!(
            w(r"\\?\C:\Users\ana\shop").as_deref(),
            Some(r"C:\Users\ana\shop")
        );
        assert_eq!(w(r"\\?\C:\").as_deref(), Some(r"C:\"));
        assert_eq!(
            w(r"\\?\UNC\server\share\shop").as_deref(),
            Some(r"\\server\share\shop")
        );
        // Names Windows reserves or trims, a long path, and other kinds stay as they are.
        for kept in [
            r"\\?\C:\work\con".to_owned(),
            r"\\?\C:\work\nul.txt".to_owned(),
            r"\\?\C:\work\COM1".to_owned(),
            r"\\?\C:\work\dot.".to_owned(),
            r"\\?\C:\work\space ".to_owned(),
            format!(r"\\?\C:\{}", "a".repeat(240)),
            r"\\?\Volume{0}\x".to_owned(),
            r"\\.\pipe\x".to_owned(),
            r"C:\already\short".to_owned(),
        ] {
            assert_eq!(w(&kept), None, "{kept}");
        }
        assert_eq!(w(r"\\?\C:\work\COM0").as_deref(), Some(r"C:\work\COM0"));
        assert_eq!(
            w(r"\\?\C:\work\console").as_deref(),
            Some(r"C:\work\console")
        );
        assert_eq!(short_path_text(Os::Linux, r"\\?\C:\x"), None);
        assert_eq!(short_path_text(Os::MacOs, r"\\?\C:\x"), None);
    }

    #[test]
    fn a_tree_with_read_only_files_is_deleted() {
        let dir = TestDir::new("remove-tree");
        let tree = dir.path().join("objects").join("ab");
        fs::create_dir_all(&tree).unwrap();
        let file = tree.join("cdef");
        fs::write(&file, b"object").unwrap();
        let mut p = fs::metadata(&file).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&file, p).unwrap();
        remove_tree(dir.path().join("objects")).unwrap();
        assert!(!dir.path().join("objects").exists());
        let e = remove_tree(dir.path().join("objects")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_canonical_path_names_the_same_folder() {
        let dir = TestDir::new("canonical");
        let sub = dir.path().join("a").join("b");
        fs::create_dir_all(&sub).unwrap();
        let real = canonical_path(&sub.join("..").join("b")).unwrap();
        assert!(
            !real.to_string_lossy().starts_with(r"\\?\"),
            "{}",
            real.display()
        );
        assert_eq!(
            fs::canonicalize(&real).unwrap(),
            fs::canonicalize(&sub).unwrap()
        );
    }

    #[test]
    fn a_long_path_is_written_and_read() {
        let dir = TestDir::new("long");
        let mut folder = dir.path().to_owned();
        for n in 0..6 {
            folder.push(format!("{n}{}", "x".repeat(60)));
        }
        let file = folder.join("notes.md");
        assert!(file.to_string_lossy().len() > LONG_PATH);
        fs::create_dir_all(long_path(&folder)).unwrap();
        replace_file(&long_path(&file), b"long").unwrap();
        assert_eq!(fs::read(long_path(&file)).unwrap(), b"long");
    }

    #[test]
    fn the_run_bit_is_read_and_set_where_the_system_has_one() {
        let dir = TestDir::new("exec");
        let file = dir.path().join("run.sh");
        fs::write(&file, b"echo").unwrap();
        let meta = || fs::metadata(&file).unwrap();
        let has_bit = is_executable(&meta()).is_some();
        assert_eq!(has_bit, !cfg!(windows));
        set_executable(&file, true).unwrap();
        if has_bit {
            assert_eq!(is_executable(&meta()), Some(true));
        }
        set_executable(&file, false).unwrap();
        if has_bit {
            assert_eq!(is_executable(&meta()), Some(false));
        }
        let top = fs::symlink_metadata(dir.path()).unwrap();
        assert_eq!(device_of(&top), device_of(&meta()));
    }

    #[test]
    fn a_read_only_file_is_replaced_and_stays_read_only() {
        let dir = TestDir::new("readonly");
        let file = dir.path().join("shared.md");
        fs::write(&file, b"old").unwrap();
        let mut p = fs::metadata(&file).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&file, p).unwrap();
        replace_file(&file, b"new").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"new");
        assert!(fs::metadata(&file).unwrap().permissions().readonly());
        let mut p = fs::metadata(&file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        fs::set_permissions(&file, p).unwrap();
    }

    #[test]
    fn a_held_lock_makes_others_wait_then_say_busy() {
        let dir = TestDir::new("lock");
        let lock = dir.path().join("locks").join("x.lock");
        let held = FileLock::acquire(&lock, Duration::ZERO).unwrap();
        assert!(FileLock::try_acquire(&lock).unwrap().is_none());
        let start = Instant::now();
        let err = FileLock::acquire(&lock, Duration::from_millis(100)).unwrap_err();
        assert!(is_busy(&err), "{err}");
        assert!(start.elapsed() < Duration::from_millis(500));
        drop(held);
        assert!(FileLock::try_acquire(&lock).unwrap().is_some());
    }

    #[test]
    fn edit_file_reads_changes_and_writes_under_the_lock() {
        let dir = TestDir::new("edit");
        let file = dir.path().join("count");
        let lock = dir.path().join("count.lock");
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (file, lock) = (file.clone(), lock.clone());
                std::thread::spawn(move || {
                    for _ in 0..25 {
                        edit_file(&file, &lock, Duration::from_secs(10), |old| {
                            let n: u32 = old
                                .map(|b| std::str::from_utf8(b).unwrap().parse().unwrap())
                                .unwrap_or(0);
                            Ok::<_, io::Error>((Some((n + 1).to_string().into_bytes()), ()))
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "200");
        // `None` writes nothing.
        edit_file(&file, &lock, Duration::ZERO, |_| {
            Ok::<_, io::Error>((None, ()))
        })
        .unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "200");
    }

    #[test]
    fn one_core_at_a_time() {
        let dir = TestDir::new("core");
        let folders = Folders::resolve(
            crate::Os::current(),
            &crate::Vars {
                rondun_home: Some(dir.path().to_owned()),
                user_id: Some("S-1".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let first = CoreLock::try_acquire(&folders).unwrap().unwrap();
        let start = Instant::now();
        assert!(CoreLock::try_acquire(&folders).unwrap().is_none());
        assert!(start.elapsed() < Duration::from_millis(500));
        drop(first);
        assert!(CoreLock::try_acquire(&folders).unwrap().is_some());
    }

    /// Run only as a child of `a_killed_holder_frees_the_lock`: holds the lock in the variable
    /// `AS_HOLD_LOCK`, says so, and waits to be killed.
    #[test]
    #[ignore = "a helper process, started by another test"]
    fn hold_lock_until_killed() {
        let Some(path) = std::env::var_os("AS_HOLD_LOCK") else {
            return;
        };
        let _held = FileLock::try_acquire(Path::new(&path)).unwrap().unwrap();
        println!("holding");
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn a_killed_holder_frees_the_lock() {
        use std::io::{BufRead, BufReader};
        let dir = TestDir::new("killed");
        let lock = dir.path().join("core.lock");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "files::tests::hold_lock_until_killed",
                "--ignored",
                "--nocapture",
            ])
            .env("AS_HOLD_LOCK", &lock)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        while !line.contains("holding") {
            line.clear();
            assert!(
                out.read_line(&mut line).unwrap() > 0,
                "the child ended early"
            );
        }
        let start = Instant::now();
        assert!(FileLock::try_acquire(&lock).unwrap().is_none());
        assert!(start.elapsed() < Duration::from_millis(500));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(FileLock::acquire(&lock, Duration::from_secs(5)).is_ok());
    }

    fn core_folders(dir: &Path) -> Folders {
        Folders::resolve(
            crate::Os::current(),
            &crate::Vars {
                rondun_home: Some(dir.to_owned()),
                user_id: Some("S-1".into()),
                ..Default::default()
            },
        )
        .unwrap()
    }

    /// Run only as a child of `stop_core_stops_the_core_the_lock_names`: holds the core lock
    /// under `AS_HOLD_CORE` and waits; Ctrl-C ends it.
    #[test]
    #[ignore = "a helper process, started by another test"]
    fn hold_core_until_stopped() {
        let Some(dir) = std::env::var_os("AS_HOLD_CORE") else {
            return;
        };
        let _held = CoreLock::try_acquire(&core_folders(Path::new(&dir)))
            .unwrap()
            .unwrap();
        println!("holding");
        std::thread::sleep(Duration::from_secs(60));
    }

    #[cfg(unix)]
    #[test]
    fn stop_core_stops_the_core_the_lock_names() {
        use std::io::{BufRead, BufReader};
        let dir = TestDir::new("stopcore");
        let folders = core_folders(dir.path());
        assert_eq!(
            stop_core(&folders, Duration::from_secs(1)).unwrap(),
            CoreStop::NotRunning
        );
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "files::tests::hold_core_until_stopped",
                "--ignored",
                "--nocapture",
            ])
            .env("AS_HOLD_CORE", dir.path())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        while !line.contains("holding") {
            line.clear();
            assert!(
                out.read_line(&mut line).unwrap() > 0,
                "the child ended early"
            );
        }
        let named = fs::read_to_string(folders.core_lock()).unwrap();
        assert!(named.starts_with(&format!("{} ", child.id())), "{named}");
        assert_eq!(
            stop_core(&folders, Duration::from_secs(10)).unwrap(),
            CoreStop::Stopped
        );
        child.wait().unwrap();
        assert!(CoreLock::try_acquire(&folders).unwrap().is_some());
    }

    /// A lock file that names a process by id but with another start time (the id was reused)
    /// signals nothing. Unix only, as `stop_core` is: a lock on Windows keeps every other handle
    /// from writing the file, this test's included.
    #[cfg(unix)]
    #[test]
    fn a_reused_process_id_is_never_signalled() {
        let dir = TestDir::new("reused");
        let folders = core_folders(dir.path());
        let held = CoreLock::try_acquire(&folders).unwrap().unwrap();
        // This process holds it; the file is changed to name this process at another start.
        fs::write(folders.core_lock(), format!("{} 1\n", std::process::id())).unwrap();
        assert_eq!(
            stop_core(&folders, Duration::from_millis(100)).unwrap(),
            CoreStop::StillRunning
        );
        drop(held);
    }
}
