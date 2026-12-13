//! Reading and replacing files, behind a trait so tests can make a file busy or change it at the
//! wrong moment.

use std::io;
use std::path::{Path, PathBuf};

/// The file operations the writer uses.
pub trait Disk {
    /// The file's bytes, or `None` when there is no file.
    fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>>;
    /// Replaces the file whole (a temporary file, then a rename), creating its folder.
    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    /// Deletes the file; no file is no error.
    fn remove(&self, path: &Path) -> io::Result<()>;
    /// Holds a lock for `path` until the guard is dropped. The lock is a separate file of ours,
    /// never the settings file: Windows locks keep others from reading a file.
    fn lock(&self, path: &Path) -> io::Result<Box<dyn std::any::Any>>;
}

/// How long we wait for another agent-sync process that is changing the same file.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The real file system. `locks` is the folder for our lock files.
#[derive(Clone, Debug)]
pub struct RealDisk {
    pub locks: PathBuf,
}

/// A link is followed, so a settings file kept elsewhere (a dotfiles folder) stays a link.
fn real_path(path: &Path) -> PathBuf {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        }
        _ => path.to_path_buf(),
    }
}

impl Disk for RealDisk {
    fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        match std::fs::read(path) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let path = real_path(path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        platform::replace_file(&path, bytes)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        match std::fs::remove_file(real_path(path)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn lock(&self, path: &Path) -> io::Result<Box<dyn std::any::Any>> {
        let name = crate::sha::hex(path.to_string_lossy().as_bytes());
        let lock = self.locks.join(format!("settings-{}.lock", &name[..16]));
        Ok(Box::new(platform::FileLock::acquire(&lock, LOCK_WAIT)?))
    }
}
