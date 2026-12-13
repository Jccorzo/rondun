//! The scan (plan 07, 5.3): the core walks each project folder, never watches it. The walk
//! doesn't follow links, so nothing outside the folder is ever read; it skips sockets, devices,
//! other filesystems' mount points, and names `rules::project_file::ignored` names.

use crate::files::blobs::{Blobs, sha256_hex};
use rules::Millis;
use rules::project_file::{self as pf, HeldBack, MARKER};
use std::collections::{HashMap, HashSet};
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

// ---- Deciding what changed ----

/// What the store knows of one file of the project, as the scan compares it with the disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Known {
    pub id: String,
    pub path: String,
    /// The last scan found it on disk (`disk = 'present'`).
    pub present: bool,
    pub size: Option<i64>,
    pub mtime_ns: Option<i64>,
    /// The SHA-256 of what the last scan found; `None` for a file held back unread.
    pub sha256: Option<String>,
    pub executable: bool,
    pub held: Option<HeldBack>,
    /// The SHA-256 of a newer team version this machine is putting in place, if any: bytes on
    /// disk equal to it are a fetch cut short after the file was replaced.
    pub incoming_sha256: Option<String>,
}

/// One thing the scan found. The caller records each in one transaction (`Changed`, `Gone` and
/// `Held` move the sync by `rules::project_file::file_sync_step`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    /// The same content; only the stored size, time or letter case of the path moved.
    Touched {
        id: String,
        path: String,
        size: i64,
        mtime_ns: i64,
    },
    /// New content (or a new file, `id: None`), already kept in the blob folder.
    Changed {
        id: Option<String>,
        path: String,
        sha256: String,
        size: i64,
        mtime_ns: i64,
        executable: bool,
    },
    /// The bytes on disk are the team's version this machine was putting in place: finish the
    /// fetch (`Pulled`) instead of sending them back.
    FinishPull {
        id: String,
        sha256: String,
        size: i64,
        mtime_ns: i64,
    },
    /// Not read, or not sendable: over 1 MiB, or a name other systems can't use.
    Held {
        id: Option<String>,
        path: String,
        size: i64,
        mtime_ns: i64,
        reason: HeldBack,
    },
    /// The file isn't in the folder any more.
    Gone { id: String },
}

/// What one scan found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scanned {
    pub findings: Vec<Finding>,
    /// Never tracked: ignored names, links, sockets, other filesystems.
    pub skipped: usize,
    /// Files still being written (changed less than `SETTLE` ago): the next scan takes them.
    pub unsettled: usize,
    /// So many files are gone at once that it may be a mistake (`rules::project::many_missing`):
    /// no `Gone` is in `findings`, and the folder should move to `many_missing`.
    pub many_gone: bool,
    /// The paths of the files found gone, for the person's question (at most 20 are shown).
    pub gone_paths: Vec<String>,
}

/// How a scan reads the disk: by size and time (`Quick`), or every file's bytes (`Full`, once an
/// hour, because an edit can keep both).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    Quick,
    Full,
}

fn ns_to_millis(ns: i64) -> Millis {
    Millis(ns / 1_000_000)
}

/// Reads a file whole, then checks it didn't change while it was read. `None`: it changed, or
/// went away; the next scan takes it.
fn read_still(path: &Path, found: &Found) -> io::Result<Option<Vec<u8>>> {
    let path = platform::long_path(path);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let after = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let same = after.is_file()
        && after.len() == found.size
        && bytes.len() as u64 == found.size
        && mtime_ns(&after) == found.mtime_ns;
    Ok(same.then_some(bytes))
}

/// Scans the project folder at `root` against what the store knows. Contents that are new are
/// put in the blob folder before they are returned, so the caller's row always points to bytes
/// that are kept (invariant I1). Nothing in the folder is changed.
pub fn scan(
    root: &Path,
    known: &[Known],
    blobs: &Blobs,
    depth: Depth,
    now: Millis,
) -> io::Result<Scanned> {
    let walked = walk(root, &pf::ignored)?;
    let mut out = Scanned {
        skipped: walked.skipped,
        ..Scanned::default()
    };
    // The row of each path key, among files on disk; a row of a name held back as `bad_name`
    // because of its letter case is looked up by its exact path.
    let mut by_key: HashMap<String, &Known> = HashMap::new();
    let mut by_path: HashMap<&str, &Known> = HashMap::new();
    for k in known {
        by_path.insert(k.path.as_str(), k);
        let key = pf::path_key(&k.path);
        let case_twin = k.held == Some(HeldBack::BadName) && pf::check_path(&k.path).is_ok();
        if !case_twin {
            by_key.entry(key).or_insert(k);
        }
    }
    // Which found file has each key: the one whose row has exactly its path, else the first.
    let mut owner_of_key: HashMap<String, &str> = HashMap::new();
    for f in &walked.files {
        let key = pf::path_key(&f.path);
        if by_key.get(&key).is_some_and(|k| k.path == f.path) {
            owner_of_key.insert(key, f.path.as_str());
        } else {
            owner_of_key.entry(key).or_insert(f.path.as_str());
        }
    }
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut new_shas: HashSet<String> = HashSet::new();
    for f in &walked.files {
        let key = pf::path_key(&f.path);
        let size = i64::try_from(f.size).unwrap_or(i64::MAX);
        let is_owner = owner_of_key.get(&key) == Some(&f.path.as_str());
        let row = if is_owner {
            seen_keys.insert(key.clone());
            by_key.get(&key).copied()
        } else {
            by_path.get(f.path.as_str()).copied()
        };
        if !is_owner || pf::check_path(&f.path).is_err() {
            if row.is_some_and(|k| {
                k.held == Some(HeldBack::BadName)
                    && k.size == Some(size)
                    && k.mtime_ns == Some(f.mtime_ns)
                    && k.path == f.path
            }) {
                continue;
            }
            out.findings.push(Finding::Held {
                id: row.map(|k| k.id.clone()),
                path: f.path.clone(),
                size,
                mtime_ns: f.mtime_ns,
                reason: HeldBack::BadName,
            });
            continue;
        }
        let executable = f
            .executable
            .unwrap_or_else(|| row.is_some_and(|k| k.executable));
        if let Some(k) = row
            && k.present
            && depth == Depth::Quick
            && k.size == Some(size)
            && k.mtime_ns == Some(f.mtime_ns)
            && k.executable == executable
            && k.path == f.path
        {
            continue;
        }
        if f.size > pf::MAX_FILE_BYTES as u64 {
            if row.is_some_and(|k| {
                k.held == Some(HeldBack::TooLarge)
                    && k.size == Some(size)
                    && k.mtime_ns == Some(f.mtime_ns)
            }) {
                continue;
            }
            out.findings.push(Finding::Held {
                id: row.map(|k| k.id.clone()),
                path: f.path.clone(),
                size,
                mtime_ns: f.mtime_ns,
                reason: HeldBack::TooLarge,
            });
            continue;
        }
        if !pf::settled(ns_to_millis(f.mtime_ns), now) {
            out.unsettled += 1;
            continue;
        }
        let Some(bytes) = read_still(&root.join(&f.disk), f)? else {
            out.unsettled += 1;
            continue;
        };
        let sha = sha256_hex(&bytes);
        match row {
            Some(k) if k.sha256.as_deref() == Some(sha.as_str()) && k.executable == executable => {
                out.findings.push(Finding::Touched {
                    id: k.id.clone(),
                    path: f.path.clone(),
                    size,
                    mtime_ns: f.mtime_ns,
                });
            }
            Some(k) if k.incoming_sha256.as_deref() == Some(sha.as_str()) => {
                out.findings.push(Finding::FinishPull {
                    id: k.id.clone(),
                    sha256: sha,
                    size,
                    mtime_ns: f.mtime_ns,
                });
            }
            _ => {
                blobs.put(&bytes)?;
                new_shas.insert(sha.clone());
                out.findings.push(Finding::Changed {
                    id: row.map(|k| k.id.clone()),
                    path: f.path.clone(),
                    sha256: sha,
                    size,
                    mtime_ns: f.mtime_ns,
                    executable,
                });
            }
        }
    }
    // Files gone from the folder. One whose content reappeared under another path is a rename:
    // it doesn't count towards the many-files-gone guard.
    let gone: Vec<&Known> = known
        .iter()
        .filter(|k| k.present && !seen_keys.contains(&pf::path_key(&k.path)))
        .filter(|k| !walked.files.iter().any(|f| f.path == k.path))
        .collect();
    let tracked = known.iter().filter(|k| k.present).count();
    let unmatched = gone
        .iter()
        .filter(|k| k.sha256.as_ref().is_none_or(|s| !new_shas.contains(s)))
        .count();
    out.gone_paths = gone.iter().map(|k| k.path.clone()).collect();
    if rules::project::many_missing(tracked, unmatched) {
        out.many_gone = true;
    } else {
        out.findings
            .extend(gone.iter().map(|k| Finding::Gone { id: k.id.clone() }));
    }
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

    fn later() -> Millis {
        crate::daemon::system_now() + Millis(10_000)
    }

    fn known_of(w: &Scanned) -> Vec<Known> {
        w.findings
            .iter()
            .filter_map(|f| match f {
                Finding::Changed {
                    id,
                    path,
                    sha256,
                    size,
                    mtime_ns,
                    executable,
                } => Some(Known {
                    id: id.clone().unwrap_or_else(|| path.clone()),
                    path: path.clone(),
                    present: true,
                    size: Some(*size),
                    mtime_ns: Some(*mtime_ns),
                    sha256: Some(sha256.clone()),
                    executable: *executable,
                    ..Known::default()
                }),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_new_file_is_kept_in_the_blob_folder_and_an_untouched_one_is_not_read_again() {
        let d = Dir::new("new");
        let blobs = Blobs::at(
            d.0.join("..")
                .join(format!("blobs-new-{}", std::process::id())),
        );
        let project = d.0.join("p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("plan.md"), b"step 1").unwrap();
        let first = scan(&project, &[], &blobs, Depth::Quick, later()).unwrap();
        let [
            Finding::Changed {
                id: None, sha256, ..
            },
        ] = first.findings.as_slice()
        else {
            panic!("{first:?}");
        };
        assert_eq!(blobs.get(sha256).unwrap(), b"step 1");
        let known = known_of(&first);
        let again = scan(&project, &known, &blobs, Depth::Quick, later()).unwrap();
        assert!(again.findings.is_empty(), "{again:?}");
        // A full scan reads it, and finds the same content: nothing changes.
        let full = scan(&project, &known, &blobs, Depth::Full, later()).unwrap();
        assert!(
            matches!(full.findings.as_slice(), [Finding::Touched { .. }]),
            "{full:?}"
        );
        let _ = std::fs::remove_dir_all(blobs.root());
    }

    #[test]
    fn a_file_still_being_written_waits_for_the_next_scan() {
        let d = Dir::new("settle");
        let blobs = Blobs::at(d.0.join(".blobs"));
        let project = d.0.join("p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("draft.md"), b"half").unwrap();
        let now = crate::daemon::system_now();
        let first = scan(&project, &[], &blobs, Depth::Quick, now).unwrap();
        assert!(first.findings.is_empty(), "{first:?}");
        assert_eq!(first.unsettled, 1);
        let later = scan(&project, &[], &blobs, Depth::Quick, later()).unwrap();
        assert_eq!(later.findings.len(), 1);
    }

    #[test]
    fn a_file_over_one_mebibyte_is_held_back_unread() {
        let d = Dir::new("large");
        let blobs = Blobs::at(d.0.join(".blobs"));
        let project = d.0.join("p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("big.bin"), vec![7u8; pf::MAX_FILE_BYTES + 1]).unwrap();
        let s = scan(&project, &[], &blobs, Depth::Full, later()).unwrap();
        let [Finding::Held { reason, .. }] = s.findings.as_slice() else {
            panic!("{s:?}");
        };
        assert_eq!(*reason, HeldBack::TooLarge);
        assert!(!blobs.root().exists(), "its bytes are never kept");
    }

    #[test]
    fn a_device_name_is_held_back() {
        let d = Dir::new("device");
        let blobs = Blobs::at(d.0.join(".blobs"));
        let project = d.0.join("p");
        std::fs::create_dir_all(&project).unwrap();
        if std::fs::write(project.join("aux.md"), b"x").is_err() {
            // Windows can't make such a name at all.
            return;
        }
        let s = scan(&project, &[], &blobs, Depth::Quick, later()).unwrap();
        let [Finding::Held { reason, path, .. }] = s.findings.as_slice() else {
            panic!("{s:?}");
        };
        assert_eq!((*reason, path.as_str()), (HeldBack::BadName, "aux.md"));
    }

    #[test]
    fn two_names_that_differ_by_case_are_one_file() {
        let d = Dir::new("case");
        let blobs = Blobs::at(d.0.join(".blobs"));
        let project = d.0.join("p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("notes.md"), b"one").unwrap();
        let first = scan(&project, &[], &blobs, Depth::Quick, later()).unwrap();
        let known = known_of(&first);
        std::fs::write(project.join("Notes.md"), b"two").unwrap();
        let names = std::fs::read_dir(&project).unwrap().count();
        let s = scan(&project, &known, &blobs, Depth::Full, later()).unwrap();
        if names == 1 {
            // A disk that ignores case: the same file, with new content.
            assert!(
                matches!(
                    s.findings.as_slice(),
                    [Finding::Changed { id: Some(_), .. }]
                ),
                "{s:?}"
            );
        } else {
            // A disk that keeps both: the second name is held back.
            let held: Vec<_> = s
                .findings
                .iter()
                .filter(|f| {
                    matches!(f, Finding::Held { reason: HeldBack::BadName, path, .. } if path == "Notes.md")
                })
                .collect();
            assert_eq!(held.len(), 1, "{s:?}");
        }
    }

    #[test]
    fn the_teams_bytes_found_on_disk_finish_a_fetch_instead_of_being_sent() {
        let d = Dir::new("finish");
        let blobs = Blobs::at(d.0.join(".blobs"));
        let project = d.0.join("p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("plan.md"), b"old").unwrap();
        let mut known = known_of(&scan(&project, &[], &blobs, Depth::Quick, later()).unwrap());
        known[0].incoming_sha256 = Some(sha256_hex(b"team's"));
        std::fs::write(project.join("plan.md"), b"team's").unwrap();
        let s = scan(&project, &known, &blobs, Depth::Full, later()).unwrap();
        assert!(
            matches!(s.findings.as_slice(), [Finding::FinishPull { .. }]),
            "{s:?}"
        );
    }

    #[test]
    fn many_files_gone_is_held_and_a_renamed_folder_is_not() {
        let d = Dir::new("gone");
        let blobs = Blobs::at(d.0.join(".blobs"));
        let project = d.0.join("p");
        for n in 0..12 {
            d.write(&format!("p/docs/{n}.md"), format!("doc {n}").as_bytes());
        }
        let known = known_of(&scan(&project, &[], &blobs, Depth::Quick, later()).unwrap());
        assert_eq!(known.len(), 12);
        // The folder renamed: twelve gone, twelve new with the same contents.
        std::fs::rename(project.join("docs"), project.join("notes")).unwrap();
        let renamed = scan(&project, &known, &blobs, Depth::Quick, later()).unwrap();
        assert!(!renamed.many_gone);
        let gone = renamed
            .findings
            .iter()
            .filter(|f| matches!(f, Finding::Gone { .. }))
            .count();
        assert_eq!(gone, 12);
        // The folder emptied: twelve gone and nothing new.
        std::fs::remove_dir_all(project.join("notes")).unwrap();
        let emptied = scan(&project, &known, &blobs, Depth::Quick, later()).unwrap();
        assert!(emptied.many_gone);
        assert!(emptied.findings.is_empty(), "{emptied:?}");
        assert_eq!(emptied.gone_paths.len(), 12);
        // Nine gone of twelve is not many.
        for n in 0..3 {
            d.write(&format!("p/docs/{n}.md"), format!("doc {n}").as_bytes());
        }
        let nine = scan(&project, &known, &blobs, Depth::Quick, later()).unwrap();
        assert!(!nine.many_gone);
    }

    #[test]
    fn names_are_given_in_composed_form() {
        // "é" as e and a combining accent.
        assert_eq!(nfc("cafe\u{301}.md"), "caf\u{e9}.md");
        assert_eq!(nfc("plain.md"), "plain.md");
    }
}
