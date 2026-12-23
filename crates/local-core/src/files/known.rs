//! Deleting a copy of a file whose content is kept elsewhere, while agents may write to it.

use super::sync::{disk_path, disk_sha, now, remove_empty_parents};
use rules::project_file as pf;
use std::io;
use std::path::Path;

/// What a folder that a file is moved aside to is called: no scan looks into it (`pf::ignored`).
const ASIDE: (&str, &str) = (".rondun-", ".tmp");

/// Deletes the file at `path` in `folder` if its content is `sha256`, which the caller knows is
/// kept elsewhere, and the folders that are empty then. Returns whether the file is gone.
///
/// Somebody may write to it in the same moment. So it is moved aside first, where nobody looks
/// for it, and read again there: what it holds now is what is deleted. Any other content goes
/// back to its place, or beside it when another file is there meanwhile. A program that ends in
/// the middle leaves it aside, under its own name, and [`put_back`] brings it back.
pub(crate) fn delete(folder: &Path, path: &str, sha256: &str) -> io::Result<bool> {
    delete_after(folder, path, sha256, || ())
}

/// [`delete`], with what a test does between the first look and the move.
fn delete_after(
    folder: &Path,
    path: &str,
    sha256: &str,
    meanwhile: impl FnOnce(),
) -> io::Result<bool> {
    let at = disk_path(folder, path);
    if disk_sha(&at)?.as_deref() != Some(sha256) {
        return Ok(false);
    }
    meanwhile();
    let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
        return Ok(false);
    };
    let aside = parent.join(format!("{}{}{}", ASIDE.0, uuid::Uuid::new_v4(), ASIDE.1));
    std::fs::create_dir(&aside)?;
    let held = aside.join(name);
    if let Err(e) = platform::move_file(&at, &held) {
        let _ = std::fs::remove_dir(&aside);
        return Err(e);
    }
    if disk_sha(&held)?.as_deref() != Some(sha256) {
        back(&aside)?;
        return Ok(false);
    }
    #[cfg(windows)]
    {
        // A read-only copy can't be deleted there.
        let mut rights = std::fs::symlink_metadata(&held)?.permissions();
        if rights.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            rights.set_readonly(false);
            std::fs::set_permissions(&held, rights)?;
        }
    }
    std::fs::remove_file(&held)?;
    std::fs::remove_dir(&aside)?;
    remove_empty_parents(&platform::long_path(folder), &at);
    Ok(true)
}

/// Moves what is in `aside` back to the folder it is in: to its name, or beside another file that
/// has it now.
fn back(aside: &Path) -> io::Result<()> {
    let Some(home) = aside.parent() else {
        return Ok(());
    };
    for entry in std::fs::read_dir(aside)? {
        let held = entry?.path();
        let Some(name) = held.file_name() else {
            continue;
        };
        if platform::move_file(&held, &home.join(name)).is_err() {
            let taken = |p: &str| home.join(p).symlink_metadata().is_ok();
            let name = name.to_string_lossy();
            let beside = pf::conflict_path(&name, "this machine", now(), taken);
            platform::move_file(&held, &home.join(beside))?;
        }
    }
    std::fs::remove_dir(aside)
}

/// Puts back what a [`delete`] that was cut short left aside anywhere in `folder`. The caller
/// holds the lock under which files are deleted there.
pub(crate) fn put_back(folder: &Path) -> io::Result<()> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        // Links are never followed.
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(ASIDE.0) && name.ends_with(ASIDE.1) {
            back(&entry.path())?;
        } else if !pf::ignored(&name) {
            put_back(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn folder() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rondun-known-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("plans")).unwrap();
        dir
    }

    fn sha(text: &str) -> String {
        super::super::blobs::sha256_hex(text.as_bytes())
    }

    /// Every file below `dir`, by path, with its text.
    fn all(dir: &Path) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = super::super::scan::walk(dir, &|_: &str| false)
            .unwrap()
            .files
            .into_iter()
            .map(|f| {
                let text = std::fs::read_to_string(dir.join(&f.disk)).unwrap();
                (f.path, text)
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn only_the_known_content_is_deleted() {
        let dir = folder();
        std::fs::write(dir.join("plans/a.md"), "one").unwrap();
        assert!(!delete(&dir, "plans/a.md", &sha("two")).unwrap());
        assert_eq!(all(&dir), [("plans/a.md".into(), "one".into())]);
        assert!(delete(&dir, "plans/a.md", &sha("one")).unwrap());
        assert!(!dir.join("plans").exists(), "its empty folder went too");
        assert!(dir.exists());
        assert!(!delete(&dir, "plans/a.md", &sha("one")).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A program that ended between the move and the delete: the file comes back, beside another
    /// one that has its name now.
    #[test]
    fn a_file_left_aside_comes_back() {
        let dir = folder();
        for (n, text) in ["one", "two"].into_iter().enumerate() {
            let aside = dir.join(format!("plans/{}{n}{}", ASIDE.0, ASIDE.1));
            std::fs::create_dir(&aside).unwrap();
            std::fs::write(aside.join("a.md"), text).unwrap();
        }
        let scan = super::super::scan::walk(&dir, &pf::ignored).unwrap();
        assert!(scan.files.is_empty(), "no scan sees it");
        put_back(&dir).unwrap();
        let found = all(&dir);
        let texts: std::collections::BTreeSet<&str> =
            found.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, ["one", "two"].into());
        assert!(found.iter().any(|(path, _)| path == "plans/a.md"));
        put_back(&dir).unwrap();
        assert_eq!(all(&dir), found);
        assert_eq!(std::fs::read_dir(dir.join("plans")).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An agent saves the file after it was looked at and before it is deleted.
    #[test]
    fn a_file_written_in_the_same_moment_stays() {
        let dir = folder();
        let at = dir.join("plans/a.md");
        std::fs::write(&at, "one").unwrap();
        let write = || std::fs::write(&at, "new").unwrap();
        assert!(!delete_after(&dir, "plans/a.md", &sha("one"), write).unwrap());
        assert_eq!(all(&dir), [("plans/a.md".into(), "new".into())]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
