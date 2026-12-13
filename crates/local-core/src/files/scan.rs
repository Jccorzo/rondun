//! The scan (plan 07, 5.3): the core walks each project folder, never watches it. The walk
//! doesn't follow links, so nothing outside the folder is ever read; it skips sockets, devices,
//! other filesystems' mount points, and names `rules::project_file::ignored` names.

use crate::files::MARKER;
use std::io;
use std::path::{Path, PathBuf};

// ---- Walking the folder ----

/// One plain file the walk found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Its path in the project, parts joined by `/`, each part in composed form (NFC).
    pub path: String,
    /// Its path on disk, relative to the project folder: the names as the disk has them.
    pub disk: PathBuf,
    pub size: u64,
    /// Its modification time, in nanoseconds since 1970. Compared only for equality and for
    /// "less than [`rules::project_file::SETTLE`] old", on this machine.
    pub mtime_ns: i64,
    /// `None` on a system without the bit (Windows).
    pub executable: Option<bool>,
}

/// What a walk of a project folder found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Walked {
    pub files: Vec<Found>,
    /// Names `ignored()` skipped, links, sockets, devices, other filesystems' mount points, and
    /// names that aren't text: never tracked, only counted for `agent-sync files status`.
    pub skipped: usize,
}

/// Nanoseconds since 1970 of a file's modification time (0 when the system has none).
pub fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

/// Walks `root` without following links. Only plain files are returned; a folder named by
/// `ignored` is skipped with all it holds, and so is a folder on another filesystem than `root`.
/// The marker file at the top is never returned.
pub fn walk(root: &Path, ignored: &dyn Fn(&str) -> bool) -> io::Result<Walked> {
    let top = std::fs::symlink_metadata(root)?;
    let device = platform::device_of(&top);
    let mut out = Walked::default();
    // (folder on disk relative to root, its project path)
    let mut folders: Vec<(PathBuf, String)> = vec![(PathBuf::new(), String::new())];
    while let Some((rel, path)) = folders.pop() {
        let entries = match std::fs::read_dir(platform::long_path(&root.join(&rel))) {
            Ok(e) => e,
            // A folder removed while walking: what it held is gone, as the next pass sees.
            Err(e) if e.kind() == io::ErrorKind::NotFound && !rel.as_os_str().is_empty() => {
                continue;
            }
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                out.skipped += 1;
                continue;
            };
            if path.is_empty() && name == MARKER {
                continue;
            }
            let child = if path.is_empty() {
                nfc(&name)
            } else {
                format!("{path}/{}", nfc(&name))
            };
            if ignored(&child) {
                out.skipped += 1;
                continue;
            }
            let disk = rel.join(&name);
            let meta = match std::fs::symlink_metadata(platform::long_path(&root.join(&disk))) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let kind = meta.file_type();
            if kind.is_dir() {
                if device.is_some() && platform::device_of(&meta) != device {
                    out.skipped += 1;
                } else {
                    folders.push((disk, child));
                }
            } else if kind.is_file() {
                out.files.push(Found {
                    path: child,
                    disk,
                    size: meta.len(),
                    mtime_ns: mtime_ns(&meta),
                    executable: platform::is_executable(&meta),
                });
            } else {
                // A link (never followed: nothing outside the folder is read), a socket, a device.
                out.skipped += 1;
            }
        }
    }
    out.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// A name in composed form (NFC), as every path of this feature is.
pub fn nfc(name: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
        .normalize(name)
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let p = std::env::temp_dir().join(format!("as-walk-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
        fn write(&self, rel: &str, bytes: &[u8]) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn paths(w: &Walked) -> Vec<&str> {
        w.files.iter().map(|f| f.path.as_str()).collect()
    }

    #[test]
    fn the_walk_finds_plain_files_and_skips_the_marker_and_ignored_folders() {
        let d = Dir::new("plain");
        d.write("notes.md", b"a");
        d.write("plans/rollout.md", b"bb");
        d.write(MARKER, b"{}");
        d.write("node_modules/x.js", b"x");
        d.write("plans/.DS_Store", b"x");
        let ignored = |p: &str| {
            p.rsplit('/').next() == Some(".DS_Store") || p.split('/').any(|s| s == "node_modules")
        };
        let w = walk(&d.0, &ignored).unwrap();
        assert_eq!(paths(&w), ["notes.md", "plans/rollout.md"]);
        assert_eq!(w.skipped, 2);
        assert_eq!(w.files[1].size, 2);
        assert_eq!(w.files[1].disk, Path::new("plans").join("rollout.md"));
        assert!(w.files[0].mtime_ns > 0);
    }

    #[test]
    fn a_link_is_never_followed() {
        let d = Dir::new("link");
        let outside = Dir::new("link-outside");
        outside.write("secret.txt", b"outside");
        outside.write("folder/inner.txt", b"outside");
        d.write("mine.md", b"mine");
        let file_link = platform::make_link(&outside.0.join("secret.txt"), &d.0.join("link.txt"));
        if file_link.is_err() {
            // Windows without the right to make links: there is nothing to follow.
            return;
        }
        platform::make_link(&outside.0.join("folder"), &d.0.join("linked")).unwrap();
        let w = walk(&d.0, &|_| false).unwrap();
        assert_eq!(paths(&w), ["mine.md"]);
        assert_eq!(w.skipped, 2);
    }

    #[test]
    fn names_are_given_in_composed_form() {
        // "é" as e and a combining accent.
        assert_eq!(nfc("cafe\u{301}.md"), "caf\u{e9}.md");
        assert_eq!(nfc("plain.md"), "plain.md");
    }
}
