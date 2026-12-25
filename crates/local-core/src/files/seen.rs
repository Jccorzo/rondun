//! What the files of the mirrored folders held when they were last read: the SHA-256 of each, in
//! this process's memory. [`super::mirror`] goes over these folders every few seconds, and a file
//! is read again only when something says that it may have changed:
//!
//! - its [`Stamp`] is another one: its size, its date, the time of its last change or its number;
//! - the last read was an hour ago ([`pf::FULL_SCAN_EVERY`]), or lies ahead, because the clock was
//!   set back.
//!
//! What was read is kept only when the file had been still for a while ([`pf::SETTLE`]). Some disks
//! have dates of whole seconds, and a second edit in the same second keeps the stamp.
//!
//! What is kept can be wrong for up to an hour. Windows and some network disks don't say when a file
//! last changed, and there an edit can keep its size and its date. On macOS nothing of the stamp
//! moves while a program writes to the file through mapped memory and keeps it open: such an edit is
//! found once the program closes the file. So what is kept is only good for finding nothing to do.
//! Before the mirror writes over a file or removes one, it reads the file again.

use super::blobs::sha256_hex;
use super::scan::{self, Stamp};
use rules::Millis;
use rules::project_file as pf;
use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// How many times a file is read when it changes each time while it is read.
const TRIES: usize = 3;

/// What one file held.
#[derive(Clone, Debug)]
pub(super) struct Was {
    stamp: Stamp,
    sha256: String,
    read_at: Millis,
}

/// What the files of one folder held, by their path on disk in it.
pub(super) type Folder = HashMap<PathBuf, Was>;

/// A file as it is now, read whole.
pub(super) struct Read {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub executable: bool,
    stamp: Stamp,
}

impl Read {
    pub fn mtime_ns(&self) -> i64 {
        self.stamp.mtime_ns
    }
}

/// What is at a path now.
pub(super) enum Now {
    File(Read),
    /// No plain file.
    Nothing,
    /// A file that can't be read now, is too large, or changed each time while it was read.
    Unread,
}

/// Whether what was true at `at` still counts at `now`. Not for a time that is still to come.
fn recent(at: Millis, now: Millis) -> bool {
    !at.is_after(now) && (at + pf::FULL_SCAN_EVERY).is_after(now)
}

#[derive(Default)]
pub(super) struct Seen {
    /// Each folder with the time it was last gone over.
    folders: Mutex<HashMap<PathBuf, (Millis, Folder)>>,
    /// Files read whole, for the tests.
    read: AtomicU64,
    /// The tests see what Windows gives: no number, and no time of the last change.
    #[cfg(test)]
    pub as_on_windows: bool,
}

impl Seen {
    fn folders(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, (Millis, Folder)>> {
        self.folders.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn stamp(&self, stamp: Stamp) -> Stamp {
        #[cfg(test)]
        if self.as_on_windows {
            return Stamp {
                changed_ns: None,
                number: None,
                ..stamp
            };
        }
        stamp
    }

    /// What is known of the files in `root`, taken out: no file is opened while others wait for
    /// the lock. Give it back with [`Seen::put`]; without that, everything there is read again.
    pub fn take(&self, root: &Path) -> Folder {
        let folder = self.folders().remove(root);
        folder.map(|(_, files)| files).unwrap_or_default()
    }

    /// Keeps what is known of the files in `root`, and forgets the folders that nobody went over
    /// for so long that all their files are read again anyway.
    pub fn put(&self, root: &Path, files: Folder, now: Millis) {
        let mut folders = self.folders();
        folders.retain(|_, (at, _)| (*at + pf::FULL_SCAN_EVERY).is_after(now));
        folders.insert(root.to_path_buf(), (now, files));
    }

    pub fn forget(&self, root: &Path, disk: &Path) {
        if let Some((_, files)) = self.folders().get_mut(root) {
            files.remove(disk);
        }
    }

    /// `was`, when it still counts for a file that has the stamp `stamp` now.
    pub fn still(&self, was: Was, stamp: Stamp, now: Millis) -> Option<Was> {
        (was.stamp == self.stamp(stamp) && recent(was.read_at, now)).then_some(was)
    }

    /// What to keep of a file that was just read: nothing when a later edit could have its stamp.
    pub fn was(&self, read: &Read, now: Millis) -> Option<Was> {
        let stamp = self.stamp(read.stamp);
        // The time of the last change counts too: a date can be put back to an old one.
        let last = stamp.changed_ns.unwrap_or(0).max(stamp.mtime_ns);
        // A disk without dates gives 0.
        let dated = stamp.mtime_ns > 0;
        (dated && pf::settled(scan::ns_to_millis(last), now)).then(|| Was {
            stamp,
            sha256: read.sha256.clone(),
            read_at: now,
        })
    }

    /// Reads the file at `path`.
    pub fn read(&self, path: &Path) -> Now {
        let path = platform::long_path(path);
        for _ in 0..TRIES {
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(m) if m.is_file() => m,
                Ok(_) => return Now::Nothing,
                Err(e) if is_nothing(&e) => return Now::Nothing,
                Err(_) => return Now::Unread,
            };
            if meta.len() > pf::MAX_FILE_BYTES as u64 {
                return Now::Unread;
            }
            let stamp = Stamp::of(&meta);
            self.read.fetch_add(1, Ordering::Relaxed);
            match scan::read_still(&path, stamp) {
                Ok(Some(bytes)) => {
                    return Now::File(Read {
                        sha256: sha256_hex(&bytes),
                        bytes,
                        executable: platform::is_executable(&meta).unwrap_or(false),
                        stamp,
                    });
                }
                Ok(None) => {}
                Err(_) => return Now::Unread,
            }
        }
        Now::Unread
    }

    /// How many files were read whole.
    #[cfg(test)]
    pub fn files_read(&self) -> u64 {
        self.read.load(Ordering::Relaxed)
    }
}

impl Was {
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}

/// Whether an error says that no file has this path.
fn is_nothing(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder that nobody goes over any more, such as a checkout that was deleted, is forgotten
    /// after an hour. A pass of another project that began a little earlier takes nothing away.
    #[test]
    fn a_folder_that_is_not_gone_over_is_forgotten() {
        let seen = Seen::default();
        let stamp = Stamp {
            size: 3,
            mtime_ns: 1,
            changed_ns: None,
            number: None,
        };
        let known = |read_at| {
            let sha256 = sha256_hex(b"one");
            let was = Was {
                stamp,
                sha256,
                read_at,
            };
            Folder::from([(PathBuf::from("plan.md"), was)])
        };
        let (a, b) = (Path::new("a"), Path::new("b"));
        let now = Millis::days(1);
        seen.put(a, known(now), now);
        seen.put(b, known(now), now - Millis::SECOND);
        assert_eq!(seen.take(a).len(), 1);
        seen.put(a, known(now), now);
        seen.put(b, known(now), now + pf::FULL_SCAN_EVERY);
        assert_eq!(seen.take(a).len(), 0);
        assert_eq!(seen.take(b).len(), 1);
    }
}
