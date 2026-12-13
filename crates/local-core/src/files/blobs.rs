//! The blob folder: every content a project file had on this machine, once, under its SHA-256
//! (plan 07, 3.6 and 5.8). `<data>/files/blobs/<first two hex digits>/<sha256>`.
//!
//! A blob is written whole and private ([`platform::replace_private_file`]) before anything that
//! points to it is committed, and before the core replaces or removes a file in a project folder
//! (invariant I1: the core never replaces or removes a file whose current bytes aren't here).
//! A blob is read back only if its bytes still hash to its name, so a damaged blob is never put
//! in a folder or sent.

use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};

/// The SHA-256 of `bytes`, in lower-case hex: the name of a content everywhere in this feature.
pub fn sha256_hex(bytes: &[u8]) -> String {
    checkpoint::capture::hex(&Sha256::digest(bytes))
}

/// Whether `text` can be a blob's name: 64 lower-case hex digits. Anything else is refused
/// before it becomes part of a path.
pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn not_a_hash(text: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{text:?} isn't a SHA-256"),
    )
}

/// The blob folder of one machine.
#[derive(Clone, Debug)]
pub struct Blobs {
    root: PathBuf,
}

impl Blobs {
    /// The blob folder under the data folder. Nothing is created until the first [`Blobs::put`].
    pub fn new(folders: &platform::Folders) -> Blobs {
        Blobs::at(folders.data().join("files").join("blobs"))
    }

    /// A blob folder at `root`.
    pub fn at(root: PathBuf) -> Blobs {
        Blobs { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the blob named `sha256` is, or would be.
    pub fn path(&self, sha256: &str) -> io::Result<PathBuf> {
        if !is_sha256(sha256) {
            return Err(not_a_hash(sha256));
        }
        Ok(self.root.join(&sha256[..2]).join(sha256))
    }

    /// Whether the blob is here and whole.
    pub fn has(&self, sha256: &str) -> bool {
        self.get(sha256).is_ok()
    }

    /// Keeps `bytes` and returns their SHA-256. A blob already here with the right bytes is left
    /// alone; a damaged one is written again.
    pub fn put(&self, bytes: &[u8]) -> io::Result<String> {
        let sha = sha256_hex(bytes);
        if self.has(&sha) {
            return Ok(sha);
        }
        let path = self.path(&sha)?;
        if let Some(parent) = path.parent() {
            platform::make_private_dir(&self.root)?;
            platform::make_private_dir(parent)?;
        }
        platform::replace_private_file(&path, bytes)?;
        Ok(sha)
    }

    /// The bytes of the blob named `sha256`. `NotFound` when it isn't here; `InvalidData` when its
    /// bytes don't hash to its name (it is then of no use, and [`Blobs::put`] writes it again).
    pub fn get(&self, sha256: &str) -> io::Result<Vec<u8>> {
        let bytes = std::fs::read(self.path(sha256)?)?;
        if sha256_hex(&bytes) != sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the blob {sha256} is damaged"),
            ));
        }
        Ok(bytes)
    }

    /// Removes a blob nothing points to any more. A blob that isn't here is fine.
    pub fn remove(&self, sha256: &str) -> io::Result<()> {
        match std::fs::remove_file(self.path(sha256)?) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("as-blobs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn a_blob_is_kept_once_under_its_hash_and_read_back() {
        let root = dir("put");
        let blobs = Blobs::at(root.clone());
        let sha = blobs.put(b"plan").unwrap();
        assert_eq!(sha, sha256_hex(b"plan"));
        assert_eq!(blobs.put(b"plan").unwrap(), sha);
        assert_eq!(blobs.get(&sha).unwrap(), b"plan");
        assert!(blobs.path(&sha).unwrap().starts_with(root.join(&sha[..2])));
        blobs.remove(&sha).unwrap();
        blobs.remove(&sha).unwrap();
        assert_eq!(blobs.get(&sha).unwrap_err().kind(), io::ErrorKind::NotFound);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_damaged_blob_is_never_read_and_is_written_again() {
        let root = dir("damaged");
        let blobs = Blobs::at(root.clone());
        let sha = blobs.put(b"good").unwrap();
        std::fs::write(blobs.path(&sha).unwrap(), b"bad").unwrap();
        assert_eq!(
            blobs.get(&sha).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(!blobs.has(&sha));
        blobs.put(b"good").unwrap();
        assert_eq!(blobs.get(&sha).unwrap(), b"good");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_name_that_isnt_a_hash_never_becomes_a_path() {
        let blobs = Blobs::at(dir("names"));
        for bad in ["", "../../etc/passwd", &"A".repeat(64), &"0".repeat(63)] {
            assert!(blobs.path(bad).is_err(), "{bad}");
        }
    }
}
