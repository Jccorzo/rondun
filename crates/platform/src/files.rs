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

/// The longest name of a file that every disk takes.
const NAME_BYTES: usize = 255;

/// How many times [`replace_file_if`] looks at a file that comes or goes right then.
const LOOKS: usize = 10;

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

/// `bytes` in a temporary file beside `path`, flushed to disk, with the mode of the file it is to
/// replace.
fn write_beside(path: &Path, bytes: &[u8], private: bool) -> io::Result<PathBuf> {
    let tmp = temporary_beside(path)?;
    let written = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        crate::sys::private_file_options(&mut options, private);
        let mut file = options.open(&tmp)?;
        if !private {
            // Keep the mode of the file it replaces (a settings file stays as the person set it).
            if let Ok(meta) = fs::metadata(path) {
                crate::sys::copy_mode(&file, &meta)?;
            }
        }
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(tmp)
}

/// What `step` gives. While it fails because another program has the file at `path` open, it is
/// tried again, for up to [`BUSY_RETRY`].
fn retry_busy<T>(path: &Path, mut step: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let start = Instant::now();
    loop {
        match step() {
            Err(e) if crate::sys::rename_may_succeed_later(&e) => {
                if start.elapsed() >= BUSY_RETRY {
                    return Err(busy(path, "is in use by another program"));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            done => return done,
        }
    }
}

fn sync_parent(path: &Path) -> io::Result<()> {
    match path.parent() {
        Some(parent) => crate::sys::sync_dir(parent),
        None => Ok(()),
    }
}

fn replace(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let tmp = write_beside(path, bytes, private)?;
    let renamed = retry_busy(path, || {
        crate::sys::before_replace(path)?;
        fs::rename(&tmp, path)
    });
    if let Err(e) = renamed {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    sync_parent(path)
}

fn number_at(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path)
        .ok()
        .and_then(|m| file_number(&m))
}

/// Whether nothing is at `aside`, the name that a file had to make room under. Another program can
/// take it away there: it looks like something that a program left behind. The change is made by
/// then, and there is nothing to look at any more, and nothing to give back.
fn is_gone(aside: &Path) -> bool {
    fs::symlink_metadata(aside).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

/// A file as [`give_back`] knows it again: its number and its bytes. The number alone doesn't
/// tell that somebody wrote into it.
type Held = (Option<u64>, Option<Vec<u8>>);

fn held_at(path: &Path) -> Held {
    (number_at(path), fs::read(path).ok())
}

/// Moves the file at `from` to `to`, where nothing may be. `false`: something is, and `from` stays.
fn move_where_nothing_is(from: &Path, to: &Path) -> io::Result<bool> {
    // A second name for a file is only made where nothing is.
    match fs::hard_link(from, to) {
        Ok(()) => {
            let _ = fs::remove_file(from);
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        // The disk has no such names.
        Err(_) => fs::rename(from, to).map(|()| true),
    }
}

/// Swaps the new file at `tmp` with the one at `path`. `Ok(false)` when the disk or the system can't.
///
/// The order of the two names counts. Linux tells the programs that watch the folder of two moves,
/// and the second is the one to the first name: they hear last that a file came to `path`. The
/// other way round it is that `path` went away, and some then say nothing of the change
/// (@parcel/watcher, which VS Code uses).
fn swap_in(tmp: &Path, path: &Path) -> io::Result<bool> {
    crate::sys::exchange(path, tmp)
}

/// Puts the new file at `tmp` where `path` is, if `still` allows it. `None`: something came or went
/// there meanwhile, so it has to look again. `flush` brings the folder of a path to the disk.
fn take_place(
    tmp: &Path,
    path: &Path,
    bytes: &[u8],
    still: &mut impl FnMut(&Path) -> io::Result<bool>,
    flush: &mut impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<Option<bool>> {
    // Before `still` looks: a file that comes after this is seen by it, or found in the way below.
    let there = match fs::symlink_metadata(path) {
        // A rename fails there, and an exchange doesn't.
        Ok(meta) if meta.is_dir() => return Err(io::ErrorKind::IsADirectory.into()),
        Ok(_) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    if !still(path)? {
        return Ok(Some(false));
    }
    if !there {
        if !move_where_nothing_is(tmp, path)? {
            return Ok(None);
        }
        return flush(path).map(|()| Some(true));
    }
    let ours = number_at(tmp);
    match swap_in(tmp, path) {
        // Now the file that was there is at `tmp`, with whatever somebody saved since the look.
        Ok(true) => {}
        // The disk or the system can't: what is saved between the look and this is lost.
        Ok(false) => {
            crate::sys::before_replace(path)?;
            fs::rename(tmp, path)?;
            return flush(path).map(|()| Some(true));
        }
        // Nothing is at `path` any more. Without the new file there is nothing to put there.
        Err(e) if e.kind() == io::ErrorKind::NotFound && fs::symlink_metadata(tmp).is_ok() => {
            return Ok(None);
        }
        Err(e) => return Err(e),
    }
    // Before the look: a program that had the file open writes into the old one, and is mostly done
    // by the time this is.
    let flushed = flush(path);
    let is_folder = fs::symlink_metadata(tmp).is_ok_and(|m| m.is_dir());
    let may_go = !is_folder && matches!(still(tmp), Ok(true));
    if may_go || is_gone(tmp) {
        let _ = fs::remove_file(tmp);
        return flushed.map(|()| Some(true));
    }
    give_back(tmp, path, (ours, Some(bytes.to_vec())))?;
    flush(path).map(|()| Some(false))
}

/// Somebody's text came out of `path` when `ours` took its place: it goes back there. They may
/// save again before it does. Then that text comes out, which is the newer one, and goes back in
/// its turn, until what comes out is what was put there last.
fn give_back(tmp: &Path, path: &Path, ours: Held) -> io::Result<()> {
    let mut there = ours;
    loop {
        let theirs = held_at(tmp);
        match swap_in(tmp, path) {
            Ok(true) => {}
            // They removed the file, perhaps to save a new one.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if move_where_nothing_is(tmp, path)? {
                    return Ok(());
                }
                continue;
            }
            _ => return fs::rename(tmp, path),
        }
        if held_at(tmp) == there {
            return fs::remove_file(tmp);
        }
        there = theirs;
    }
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

/// [`replace_file`] for a file that a person or another program may write to at any time, without
/// a lock. `still` says of the file at the path it gets whether that one may be written over. When
/// it says no, nothing changed and the answer is `false`.
///
/// It is asked right before the new file takes the place, after the slow part: the new bytes are
/// written and flushed by then. On macOS and Linux the two files then swap their names, and it is
/// asked once more, of the old file under its new name: what somebody saved since the first look
/// goes back to its place. The folder is flushed before that second look, some milliseconds in
/// which a program that had the old file open ends its write. Where nothing is, the new file never
/// takes the place of one that comes. On Windows, and on disks that can't swap two names, there is
/// no second look.
pub fn replace_file_if(
    path: &Path,
    bytes: &[u8],
    still: impl FnMut(&Path) -> io::Result<bool>,
) -> io::Result<bool> {
    replace_if(path, bytes, still, sync_parent)
}

/// [`replace_file_if`], with what flushes the folder of a path.
fn replace_if(
    path: &Path,
    bytes: &[u8],
    mut still: impl FnMut(&Path) -> io::Result<bool>,
    mut flush: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<bool> {
    let tmp = write_beside(path, bytes, false)?;
    let ours = number_at(&tmp);
    let mut written = Ok(None);
    for _ in 0..LOOKS {
        written = retry_busy(path, || {
            take_place(&tmp, path, bytes, &mut still, &mut flush)
        });
        if !matches!(written, Ok(None)) {
            break;
        }
    }
    // A file that came or went each time is left as it is.
    let written = written.map(|w| w.unwrap_or(false));
    if !matches!(written, Ok(true)) && number_at(&tmp) == ours {
        // Never another file than the new one: a text that couldn't go back stays there.
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// Removes the file at `path`, which a person or another program may write to at any time. `still`
/// says of the file at the path it gets whether that one may go. When it says no, the file stays
/// and the answer is `false`.
///
/// It is asked twice. After the first look the file moves aside, where nobody saves to it by its
/// name, and what is there now is looked at again: what somebody saved in between goes back. With a
/// name so long that none fits beside it, it is asked once.
pub fn remove_file_if(
    path: &Path,
    mut still: impl FnMut(&Path) -> io::Result<bool>,
) -> io::Result<bool> {
    if !still(path)? {
        return Ok(false);
    }
    let aside = temporary_beside(path)?;
    if aside.file_name().is_some_and(|n| n.len() > NAME_BYTES) {
        crate::sys::before_replace(path)?;
        return fs::remove_file(path).map(|()| true);
    }
    fs::rename(path, &aside)?;
    let may_go = matches!(still(&aside), Ok(true));
    if is_gone(&aside) {
        return Ok(true);
    }
    if may_go {
        let gone = crate::sys::before_replace(&aside).and_then(|()| fs::remove_file(&aside));
        if gone.is_ok() {
            return Ok(true);
        }
    }
    if !move_where_nothing_is(&aside, path)? {
        // They saved again meanwhile, and that is the newer one.
        fs::remove_file(&aside)?;
    }
    Ok(false)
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

/// When a file last changed in any way, its content, its dates or its rights, in nanoseconds since
/// 1970 (its ctime). The system sets it, and no program can set it back: it tells an edit whose date
/// was put back. `None` on Windows, which gives it only with unstable APIs.
pub fn changed_at_ns(meta: &fs::Metadata) -> Option<i64> {
    crate::sys::changed_at_ns(meta)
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
    fn a_file_that_may_not_be_written_over_stays_as_it_is() {
        let dir = TestDir::new("replace-if");
        let file = dir.path().join("plan.md");
        fs::write(&file, b"one").unwrap();
        // Asked once the new bytes are on the disk, with the old ones still in place.
        let mut asked = 0;
        let written = replace_file_if(&file, b"two", |old| {
            asked += 1;
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
            assert!(asked > 1 || old == file);
            Ok(fs::read(old)? == b"one")
        });
        assert!(written.unwrap());
        assert_eq!(all(&dir), ["plan.md: two"]);
        let written = replace_file_if(&file, b"three", |old| Ok(fs::read(old)? == b"one"));
        assert!(!written.unwrap());
        assert!(replace_file_if(&file, b"three", |_| Err(io::Error::other("no answer"))).is_err());
        assert_eq!(all(&dir), ["plan.md: two"]);
    }

    /// Every file in `dir`: its name and its text.
    fn all(dir: &TestDir) -> Vec<String> {
        let mut out: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| {
                let path = e.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                format!("{name}: {}", fs::read_to_string(path).unwrap())
            })
            .collect();
        out.sort();
        out
    }

    /// Whether the disk of `dir` swaps two files in one call.
    fn swaps(dir: &TestDir) -> bool {
        let [a, b] = ["a", "b"].map(|n| dir.path().join(n));
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        let swapped = crate::sys::exchange(&a, &b).unwrap();
        assert_eq!(fs::read(&a).unwrap() == b"b", swapped);
        fs::remove_file(&a).unwrap();
        fs::remove_file(&b).unwrap();
        swapped
    }

    /// A program saves `text` as many do: a new file that takes the place of the old one.
    fn save(file: &Path, text: &str) {
        let new = file.with_extension("new");
        fs::write(&new, text).unwrap();
        fs::rename(&new, file).unwrap();
    }

    /// Whether the file at `at` holds these bytes; `None`: whether no file is there.
    fn holds(at: &Path, bytes: Option<&[u8]>) -> io::Result<bool> {
        match fs::read(at) {
            Ok(there) => Ok(bytes == Some(there.as_slice())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(bytes.is_none()),
            Err(e) => Err(e),
        }
    }

    /// Somebody saves between the last look at the file and the moment the new one takes its
    /// place. Their text is there afterwards, and nothing else.
    #[test]
    fn a_save_after_the_last_look_is_not_written_over() {
        let dir = TestDir::new("replace-late");
        let file = dir.path().join("plan.md");
        // Where there was no file yet, on every disk: a new one never takes another's place.
        let mut looks = 0;
        let written = replace_file_if(&file, b"ours", |old| {
            looks += 1;
            let nothing = !old.exists();
            if looks == 1 {
                fs::write(&file, b"theirs").unwrap();
            }
            Ok(nothing)
        });
        assert!(!written.unwrap());
        assert_eq!(all(&dir), ["plan.md: theirs"]);
        if !swaps(&dir) {
            return;
        }
        // Saved as a new file, in place, and by a program that had the file open already.
        for how in ["new", "in place", "open"] {
            fs::write(&file, b"one").unwrap();
            let mut open = OpenOptions::new().append(true).open(&file).unwrap();
            let mut looks = 0;
            let written = replace_file_if(&file, b"ours", |old| {
                looks += 1;
                let known = fs::read(old)? == b"one";
                match (looks, how) {
                    (1, "new") => save(&file, "theirs"),
                    (1, "in place") => fs::write(&file, b"theirs").unwrap(),
                    (1, _) => open.write_all(b" and theirs").unwrap(),
                    _ => {}
                }
                Ok(known)
            });
            assert!(!written.unwrap(), "{how}");
            let text = if how == "open" {
                "one and theirs"
            } else {
                "theirs"
            };
            assert_eq!(all(&dir), [format!("plan.md: {text}")], "{how}");
        }
    }

    /// A program that has the file open when the new one takes its place writes into the old one,
    /// and may need a moment for it. Until the folder is on the disk, it has that moment.
    #[test]
    fn a_write_that_ends_while_the_folder_is_flushed_is_put_back() {
        let dir = TestDir::new("replace-open");
        if !swaps(&dir) {
            return;
        }
        let file = dir.path().join("plan.md");
        fs::write(&file, b"one").unwrap();
        let mut open = OpenOptions::new().append(true).open(&file).unwrap();
        let mut writes = Some(b" and theirs");
        let written = replace_if(
            &file,
            b"ours",
            |old| holds(old, Some(b"one")),
            |path| {
                if let Some(text) = writes.take() {
                    open.write_all(text)?;
                }
                sync_parent(path)
            },
        );
        assert!(!written.unwrap());
        assert_eq!(all(&dir), ["plan.md: one and theirs"]);
    }

    /// Another program cleans the folder while a file is replaced or removed, and takes the old one
    /// away under its new name. The change is made, and the caller is told so.
    #[test]
    fn a_change_whose_old_file_somebody_takes_away_is_made() {
        let dir = TestDir::new("replace-swept");
        let sweep = |dir: &TestDir| {
            for e in fs::read_dir(dir.path()).unwrap().flatten() {
                if e.file_name().to_string_lossy().ends_with(".tmp") {
                    fs::remove_file(e.path()).unwrap();
                }
            }
        };
        let file = dir.path().join("plan.md");
        fs::write(&file, b"one").unwrap();
        if swaps(&dir) {
            let written = replace_if(
                &file,
                b"ours",
                |old| holds(old, Some(b"one")),
                |path| {
                    sweep(&dir);
                    sync_parent(path)
                },
            );
            assert!(written.unwrap());
            assert_eq!(all(&dir), ["plan.md: ours"]);
        }
        fs::write(&file, b"one").unwrap();
        let removed = remove_file_if(&file, |old| {
            if old != file {
                sweep(&dir);
            }
            holds(old, Some(b"one"))
        });
        assert!(removed.unwrap());
        assert!(all(&dir).is_empty());
    }

    /// The same for a writer that knows the file by the bytes it read, twice in a row.
    #[test]
    fn a_save_in_the_last_moment_is_put_back() {
        let dir = TestDir::new("replace-last-moment");
        if !swaps(&dir) {
            return;
        }
        let file = dir.path().join("plan.md");
        fs::write(&file, b"one").unwrap();
        let replace = |read: &[u8], last_moment: &dyn Fn()| {
            let mut looks = 0;
            let written = replace_file_if(&file, b"two", |there| {
                looks += 1;
                let known = holds(there, Some(read));
                if looks == 1 {
                    last_moment();
                }
                known
            });
            written.unwrap()
        };
        assert!(!replace(b"one", &|| save(&file, "typed")));
        assert_eq!(all(&dir), ["plan.md: typed"]);
        // In place, as some editors write.
        let in_place = || fs::write(&file, b"typed more").unwrap();
        assert!(!replace(b"typed", &in_place));
        assert_eq!(all(&dir), ["plan.md: typed more"]);
    }

    /// And while their text goes back to its place, they save again, or delete the file.
    #[test]
    fn a_save_while_a_text_goes_back_is_not_written_over() {
        let dir = TestDir::new("replace-back");
        if !swaps(&dir) {
            return;
        }
        let file = dir.path().join("plan.md");
        for (then, left) in [
            ("again", ["plan.md: again"]),
            // The same text as the new file, which must not be taken for it.
            ("ours", ["plan.md: ours"]),
            // It went away while rondun had its place: what they had saved is kept.
            ("", ["plan.md: theirs"]),
        ] {
            fs::write(&file, b"one").unwrap();
            let mut looks = 0;
            let written = replace_file_if(&file, b"ours", |old| {
                looks += 1;
                let known = fs::read(old)? == b"one";
                match (looks, then) {
                    (1, _) => save(&file, "theirs"),
                    (2, "") => fs::remove_file(&file).unwrap(),
                    (2, _) => save(&file, then),
                    _ => {}
                }
                Ok(known)
            });
            assert!(!written.unwrap(), "{then}");
            assert_eq!(looks, 2, "{then}");
            assert_eq!(all(&dir), left, "{then}");
        }
    }

    /// The new file went away before it could take the place, as when somebody clears out temporary
    /// files. That is an error, and not a reason to look for ever.
    #[test]
    fn a_new_file_that_went_away_ends_the_replacing() {
        let dir = TestDir::new("replace-tmp-gone");
        let file = dir.path().join("plan.md");
        fs::write(&file, b"one").unwrap();
        let mut looks = 0;
        let written = replace_file_if(&file, b"ours", |_| {
            looks += 1;
            for e in fs::read_dir(dir.path()).unwrap() {
                let path = e.unwrap().path();
                if path.extension().is_some_and(|e| e == "tmp") {
                    fs::remove_file(path).unwrap();
                }
            }
            if looks > 100 {
                return Err(io::Error::other("it never ends"));
            }
            Ok(true)
        });
        assert_eq!(written.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(all(&dir), ["plan.md: one"]);
    }

    /// The writer read the file, or found none, before it made the new text of it.
    #[test]
    fn a_file_that_another_program_saved_is_not_replaced() {
        let dir = TestDir::new("replace-read");
        let file = dir.path().join("plan.md");
        let replace = |new: &[u8], read: Option<&[u8]>| {
            replace_file_if(&file, new, |there| holds(there, read)).unwrap()
        };
        assert!(replace(b"one", None));
        assert!(!replace(b"two", None), "it is there");
        assert!(!replace(b"two", Some(b"zero")));
        assert_eq!(all(&dir), ["plan.md: one"]);
        assert!(replace(b"two", Some(b"one")));
        assert_eq!(all(&dir), ["plan.md: two"]);

        // It is taken away in the last moment, or before.
        if swaps(&dir) {
            let mut looks = 0;
            let gone = replace_file_if(&file, b"three", |there| {
                looks += 1;
                let known = holds(there, Some(b"two"));
                if looks == 1 {
                    fs::remove_file(&file).unwrap();
                }
                known
            });
            assert!(!gone.unwrap());
            assert!(all(&dir).is_empty());
        }
        let _ = fs::remove_file(&file);
        assert!(!replace(b"three", Some(b"two")));
        assert!(all(&dir).is_empty());
    }

    /// The file comes and goes each time it is looked at: another pass has to do it.
    #[test]
    fn a_file_that_comes_and_goes_is_left_alone_in_the_end() {
        let dir = TestDir::new("replace-restless");
        if !swaps(&dir) {
            return;
        }
        let file = dir.path().join("plan.md");
        let mut looks = 0;
        let written = replace_file_if(&file, b"ours", |_| {
            looks += 1;
            if looks > 100 {
                return Err(io::Error::other("it never ends"));
            }
            if file.exists() {
                fs::remove_file(&file).unwrap();
            } else {
                fs::write(&file, b"theirs").unwrap();
            }
            Ok(true)
        });
        assert!(!written.unwrap());
        assert!(all(&dir).iter().all(|f| f == "plan.md: theirs"));
    }

    /// What happened to the names in `dir` while `act` ran, as the kernel tells the programs that
    /// watch the folder.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    fn told_of(dir: &Path, act: impl FnOnce()) -> Vec<(String, u32)> {
        use std::io::Read;
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt as _;
        let folder = std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap();
        // SAFETY: a new descriptor that only this `File` has, and a NUL-terminated path.
        let mut events = unsafe {
            let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            assert!(fd >= 0, "{}", io::Error::last_os_error());
            let what = libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVE;
            assert!(libc::inotify_add_watch(fd, folder.as_ptr(), what) >= 0);
            File::from_raw_fd(fd)
        };
        act();
        let mut out = Vec::new();
        let mut bytes = [0; 4096];
        while let Ok(n) = events.read(&mut bytes) {
            let mut rest = &bytes[..n];
            // `struct inotify_event`: wd, mask, cookie and len, 4 bytes each, then the name.
            while !rest.is_empty() {
                let number = |at: usize| u32::from_ne_bytes(rest[at..at + 4].try_into().unwrap());
                let (mask, end) = (number(4), 16 + number(12) as usize);
                let name = String::from_utf8_lossy(&rest[16..end]);
                out.push((name.trim_end_matches('\0').to_owned(), mask));
                rest = &rest[end..];
            }
        }
        out
    }

    /// Programs that watch the folder go by the last thing they hear of a name. After a swap that
    /// must be that a file came there, not that one went away.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_watcher_hears_last_that_the_replaced_file_came() {
        let dir = TestDir::new("replace-watched");
        let file = dir.path().join("plan.md");
        for theirs in [false, true] {
            fs::write(&file, b"one").unwrap();
            let mut looks = 0;
            let told = told_of(dir.path(), || {
                replace_file_if(&file, b"two", |old| {
                    looks += 1;
                    let known = fs::read(old)? == b"one";
                    if theirs && looks == 1 {
                        save(&file, "theirs");
                    }
                    Ok(known)
                })
                .unwrap();
            });
            let last = told.iter().rfind(|(name, _)| name == "plan.md");
            assert_eq!(last.unwrap().1, libc::IN_MOVED_TO, "{theirs}: {told:?}");
        }
    }

    /// The same for a file that is to go: what somebody saves after the last look stays, and what
    /// they save while that one goes back.
    #[test]
    fn a_save_after_the_last_look_is_not_removed() {
        let dir = TestDir::new("remove-late");
        let file = dir.path().join("plan.md");
        for (first, then, left) in [
            ("", "", vec![]),
            ("theirs", "", vec!["plan.md: theirs"]),
            ("theirs", "again", vec!["plan.md: again"]),
        ] {
            fs::write(&file, b"one").unwrap();
            let mut looks = 0;
            let removed = remove_file_if(&file, |old| {
                looks += 1;
                let known = fs::read(old)? == b"one";
                match looks {
                    1 if !first.is_empty() => save(&file, first),
                    2 if !then.is_empty() => save(&file, then),
                    _ => {}
                }
                Ok(known)
            });
            assert_eq!(removed.unwrap(), left.is_empty(), "{first} {then}");
            assert_eq!(all(&dir), left, "{first} {then}");
        }
        // Another text from the start, and no file at all.
        fs::write(&file, b"two").unwrap();
        assert!(!remove_file_if(&file, |old| Ok(fs::read(old)? == b"one")).unwrap());
        assert_eq!(all(&dir), ["plan.md: two"]);
        fs::remove_file(&file).unwrap();
        assert!(remove_file_if(&file, |_| Ok(true)).is_err());
        assert!(all(&dir).is_empty());
    }

    /// A file whose name is so long that none fits beside it goes after the first look.
    #[test]
    fn a_file_with_the_longest_name_is_removed() {
        let dir = TestDir::new("remove-long-name");
        let file = long_path(&dir.path().join("n".repeat(NAME_BYTES)));
        fs::write(&file, b"one").unwrap();
        assert!(!remove_file_if(&file, |old| Ok(fs::read(old)? == b"two")).unwrap());
        assert!(remove_file_if(&file, |old| Ok(fs::read(old)? == b"one")).unwrap());
        assert!(all(&dir).is_empty());
    }

    /// A read-only file goes too, as it is replaced.
    #[test]
    fn a_read_only_file_is_removed() {
        let dir = TestDir::new("remove-read-only");
        let file = dir.path().join("plan.md");
        fs::write(&file, b"one").unwrap();
        let mut p = fs::metadata(&file).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&file, p).unwrap();
        assert!(remove_file_if(&file, |old| Ok(fs::read(old)? == b"one")).unwrap());
        assert!(all(&dir).is_empty());
    }

    /// A folder is no file to write over, and isn't moved from its place for a moment either.
    #[test]
    fn a_folder_stays_where_a_file_was_to_go() {
        let dir = TestDir::new("replace-folder");
        let folder = dir.path().join("plan.md");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside"), b"x").unwrap();
        assert!(replace_file_if(&folder, b"ours", |_| Ok(true)).is_err());
        assert_eq!(fs::read(folder.join("inside")).unwrap(), b"x");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// An edit of the same size whose date is put back: only the time of the last change moved.
    #[test]
    fn the_time_of_the_last_change_moves_when_a_date_is_put_back() {
        let dir = TestDir::new("changed-at");
        let file = dir.path().join("plan.md");
        fs::write(&file, b"one").unwrap();
        let was = fs::metadata(&file).unwrap();
        assert_eq!(changed_at_ns(&was).is_some(), !cfg!(windows));
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&file, b"two").unwrap();
        let opened = OpenOptions::new().write(true).open(&file).unwrap();
        opened.set_modified(was.modified().unwrap()).unwrap();
        drop(opened);
        let is = fs::metadata(&file).unwrap();
        assert_eq!(is.len(), was.len());
        assert_eq!(is.modified().unwrap(), was.modified().unwrap());
        assert_eq!(file_number(&is), file_number(&was));
        assert_eq!(changed_at_ns(&is) > changed_at_ns(&was), !cfg!(windows));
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
