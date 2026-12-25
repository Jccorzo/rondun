//! The scan (plan 07, 5.3): the core walks each project folder, never watches it. The walk
//! doesn't follow links, so nothing outside the folder is ever read; it skips sockets, devices,
//! other filesystems' mount points, and names `rules::project_file::ignored` names.

use crate::files::blobs::{Blobs, sha256_hex};
use rules::Millis;
use rules::project_file::{self as pf, MARKER};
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
    /// When it last changed in any way, and its number, where the system has them
    /// ([`platform::changed_at_ns`], [`platform::file_number`]).
    pub changed_ns: Option<i64>,
    pub number: Option<u64>,
    /// `None` on a system without the bit (Windows).
    pub executable: Option<bool>,
}

impl Found {
    pub fn stamp(&self) -> Stamp {
        Stamp {
            size: self.size,
            mtime_ns: self.mtime_ns,
            changed_ns: self.changed_ns,
            number: self.number,
        }
    }
}

/// What tells that a file changed without reading it. The same stamp isn't yet the same content:
/// see [`super::seen`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub mtime_ns: i64,
    pub changed_ns: Option<i64>,
    pub number: Option<u64>,
}

impl Stamp {
    pub fn of(meta: &std::fs::Metadata) -> Stamp {
        Stamp {
            size: meta.len(),
            mtime_ns: mtime_ns(meta),
            changed_ns: platform::changed_at_ns(meta),
            number: platform::file_number(meta),
        }
    }
}

/// What a walk of a project folder found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Walked {
    pub files: Vec<Found>,
    /// Names `ignored()` skipped, links, sockets, devices, other filesystems' mount points, and
    /// names that aren't text: never tracked, only counted for `rondun files status`.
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
                let stamp = Stamp::of(&meta);
                out.files.push(Found {
                    path: child,
                    disk,
                    size: stamp.size,
                    mtime_ns: stamp.mtime_ns,
                    changed_ns: stamp.changed_ns,
                    number: stamp.number,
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
    /// The SHA-256 of what the last scan found; `None` for a file over 1 MiB, never read.
    pub sha256: Option<String>,
    pub executable: bool,
    /// The SHA-256 of a newer team version this machine is putting in place, if any: bytes on
    /// disk equal to it are a fetch cut short after the file was replaced.
    pub incoming_sha256: Option<String>,
}

/// What a file on disk holds now. `sha256: None` for a file over 1 MiB: its bytes aren't read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnDisk {
    pub sha256: Option<String>,
    pub size: i64,
    pub mtime_ns: i64,
    pub executable: bool,
}

/// One thing the scan found. Whether a file is held back (too large, a bad name, a second name
/// that differs only by case) is the store's to decide when it records the change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    /// A file whose content, size, time or run bit may have moved: `seen` is what the store
    /// had for it (`None`: no file there). Content that was read is in the blob folder now.
    Changed {
        path: String,
        seen: Option<String>,
        disk: OnDisk,
    },
    /// The bytes on disk are the team's version this machine was putting in place: finish the
    /// fetch (`Pulled`) instead of sending them back.
    FinishPull { id: String, disk: OnDisk },
    /// The file isn't in the folder any more.
    Gone { id: String, path: String },
}

/// A new or changed file that is still being written, as it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Early {
    pub path: String,
    pub seen: Option<String>,
    pub disk: OnDisk,
    /// Its content, which isn't in the blob folder yet. A file over 1 MiB isn't read before it is
    /// settled: its `disk` has no SHA-256.
    pub bytes: Vec<u8>,
}

/// What one scan found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scanned {
    /// Files found gone come first, so a name that came back in other letters isn't taken for
    /// a twin of the old one.
    pub findings: Vec<Finding>,
    /// Never tracked: ignored names, links, sockets, other filesystems.
    pub skipped: usize,
    /// Files still being written (changed less than `SETTLE` ago): the next scan takes them.
    pub unsettled: usize,
    /// Those files, where the scan was asked for them.
    pub early: Vec<Early>,
    /// So many files are gone at once that it may be a mistake (`rules::project::many_missing`):
    /// no `Gone` is in `findings`, and the folder should move to `many_missing`.
    pub many_gone: bool,
    /// The paths of the files found gone.
    pub gone_paths: Vec<String>,
}

/// How a scan reads the disk: by size and time (`Quick`), or every file's bytes (`Full`, once an
/// hour, because an edit can keep both). `Last`: every file's bytes, even a file changed a
/// moment ago, which the other two leave for the next scan; for a pass after which none may
/// come (a sandbox's turn or session end).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    Quick,
    Full,
    Last,
}

pub(super) fn ns_to_millis(ns: i64) -> Millis {
    Millis(ns / 1_000_000)
}

/// Reads a file whole, then checks it didn't change while it was read: it still has the stamp
/// `was`. `None`: it changed, or went away; the next scan takes it.
pub(super) fn read_still(path: &Path, was: Stamp) -> io::Result<Option<Vec<u8>>> {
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
    let same = after.is_file() && Stamp::of(&after) == was && bytes.len() as u64 == was.size;
    Ok(same.then_some(bytes))
}

/// Scans the project folder at `root` against what the store knows. Content that is read is put
/// in the blob folder before it is returned, so a row always points to bytes that are kept
/// (invariant I1). Nothing in the folder is changed.
///
/// `hash_big`: the project's server keeps big files in its bucket, so a file over 1 MiB (up to
/// the top size) is read too, as a stream, for its SHA-256; it is not put in the blob folder.
/// Without it such a file is never read.
pub fn scan(
    root: &Path,
    known: &[Known],
    blobs: &Blobs,
    depth: Depth,
    now: Millis,
    hash_big: bool,
) -> io::Result<Scanned> {
    let big = BigFiles {
        read: hash_big,
        ..BigFiles::default()
    };
    scan_with(root, known, blobs, depth, now, &big, false)
}

/// How a scan treats files over 1 MiB.
#[derive(Clone, Debug, Default)]
pub struct BigFiles {
    /// The project's server keeps big files in its bucket: a big file is read, as a stream, for
    /// its SHA-256 (not put in the blob folder). Without it such a file is never read.
    pub read: bool,
    /// A sandbox's pass (`rules::project_presence::sends_by_itself`): a changed big file is not
    /// read, only recorded, and waits as `ask_to_send`; except `asked`.
    pub sandbox: bool,
    /// The path a person or an agent asked to send: read even in a sandbox.
    pub asked: Option<String>,
    /// Reading a big file stops at this time; it is read in a later scan.
    pub until: Option<std::time::Instant>,
}

/// [`scan`], with how big files are read. `early`: files still being written are looked at too
/// ([`Scanned::early`]).
pub fn scan_with(
    root: &Path,
    known: &[Known],
    blobs: &Blobs,
    depth: Depth,
    now: Millis,
    big: &BigFiles,
    early: bool,
) -> io::Result<Scanned> {
    let walked = walk(root, &pf::ignored)?;
    let mut out = Scanned {
        skipped: walked.skipped,
        ..Scanned::default()
    };
    let by_path: HashMap<&str, &Known> = known
        .iter()
        .filter(|k| k.present)
        .map(|k| (k.path.as_str(), k))
        .collect();
    let on_disk: HashSet<&str> = walked.files.iter().map(|f| f.path.as_str()).collect();
    // A row whose path isn't found exactly, but a file with the same name in other letters is:
    // on a disk that ignores case that is the same file, renamed in its case only. It keeps
    // its path here (plan 07, 5.7: not worth a version).
    let mut by_key: HashMap<String, &Known> = HashMap::new();
    for k in known.iter().filter(|k| k.present) {
        if !on_disk.contains(k.path.as_str()) && root.join(&k.path).exists() {
            by_key.insert(pf::path_key(&k.path), k);
        }
    }
    let mut accounted: HashSet<&str> = HashSet::new();
    let mut changed: Vec<Finding> = Vec::new();
    let mut new_shas: HashSet<String> = HashSet::new();
    for f in &walked.files {
        let row = by_path
            .get(f.path.as_str())
            .or_else(|| by_key.get(&pf::path_key(&f.path)))
            .copied();
        let path = row.map_or(f.path.clone(), |k| k.path.clone());
        if let Some(k) = row {
            accounted.insert(k.path.as_str());
        }
        let size = i64::try_from(f.size).unwrap_or(i64::MAX);
        let executable = f
            .executable
            .unwrap_or_else(|| row.is_some_and(|k| k.executable));
        let same_stat = row.is_some_and(|k| {
            k.size == Some(size) && k.mtime_ns == Some(f.mtime_ns) && k.executable == executable
        });
        let seen = row.and_then(|k| k.sha256.clone());
        let unsettled = depth != Depth::Last && !pf::settled(ns_to_millis(f.mtime_ns), now);
        if f.size > pf::MAX_FILE_BYTES as u64 {
            let asked = big.asked.as_deref() == Some(path.as_str());
            let readable = big.read
                && size <= pf::TOP_FILE_BYTES
                && (rules::project_presence::sends_by_itself(f.size, big.sandbox) || asked);
            if !readable {
                // Never read, never kept: the core never replaces such a file. In a sandbox, a
                // file as it was recorded (fetched, or read when asked) is no change.
                let kept = same_stat && (big.sandbox || row.is_some_and(|k| k.sha256.is_none()));
                if !kept {
                    changed.push(Finding::Changed {
                        path,
                        seen,
                        disk: OnDisk {
                            sha256: None,
                            size,
                            mtime_ns: f.mtime_ns,
                            executable,
                        },
                    });
                }
                continue;
            }
            // A big file goes to the bucket: its SHA-256 is read as a stream, once, and again
            // only when its size or time moves, at any depth. Its bytes stay where they are:
            // the row's SHA-256 names the file on disk (with its size and time), never a blob.
            if same_stat && row.is_some_and(|k| k.sha256.is_some()) {
                continue;
            }
            if unsettled {
                out.unsettled += 1;
                if early && !same_stat {
                    out.early.push(Early {
                        path,
                        seen,
                        disk: OnDisk {
                            sha256: None,
                            size,
                            mtime_ns: f.mtime_ns,
                            executable,
                        },
                        bytes: Vec::new(),
                    });
                }
                continue;
            }
            let at = root.join(&f.disk);
            let Some(sha) = super::bucket::hash_file_until(&at, f.size, f.mtime_ns, big.until)?
            else {
                out.unsettled += 1;
                continue;
            };
            let disk = OnDisk {
                sha256: Some(sha.clone()),
                size,
                mtime_ns: f.mtime_ns,
                executable,
            };
            if let Some(k) = row
                && k.sha256.as_deref() != Some(sha.as_str())
                && k.incoming_sha256.as_deref() == Some(sha.as_str())
            {
                changed.push(Finding::FinishPull {
                    id: k.id.clone(),
                    disk,
                });
                continue;
            }
            if row.is_some_and(|k| k.sha256.as_deref() == Some(sha.as_str())) && same_stat {
                continue;
            }
            new_shas.insert(sha);
            changed.push(Finding::Changed { path, seen, disk });
            continue;
        }
        if same_stat && depth == Depth::Quick {
            continue;
        }
        if unsettled && !early {
            out.unsettled += 1;
            continue;
        }
        let Some(bytes) = read_still(&root.join(&f.disk), f.stamp())? else {
            out.unsettled += 1;
            continue;
        };
        let sha = sha256_hex(&bytes);
        let disk = OnDisk {
            sha256: Some(sha.clone()),
            size,
            mtime_ns: f.mtime_ns,
            executable,
        };
        if unsettled {
            out.unsettled += 1;
            out.early.push(Early {
                path,
                seen,
                disk,
                bytes,
            });
            continue;
        }
        if let Some(k) = row
            && k.sha256.as_deref() != Some(sha.as_str())
            && k.incoming_sha256.as_deref() == Some(sha.as_str())
        {
            changed.push(Finding::FinishPull {
                id: k.id.clone(),
                disk,
            });
            continue;
        }
        if row.is_some_and(|k| k.sha256.as_deref() == Some(sha.as_str())) && same_stat {
            continue;
        }
        blobs.put(&bytes)?;
        new_shas.insert(sha);
        changed.push(Finding::Changed { path, seen, disk });
    }
    // Files gone from the folder. One whose content reappeared under another path is a rename:
    // it doesn't count towards the many-files-gone guard.
    let gone: Vec<&Known> = known
        .iter()
        .filter(|k| k.present && !accounted.contains(k.path.as_str()))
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
        out.findings.extend(gone.iter().map(|k| Finding::Gone {
            id: k.id.clone(),
            path: k.path.clone(),
        }));
    }
    out.findings.extend(changed);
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

    /// What the store would know after recording these findings.
    fn known_of(w: &Scanned) -> Vec<Known> {
        w.findings
            .iter()
            .filter_map(|f| match f {
                Finding::Changed { path, disk, .. } => Some(Known {
                    id: path.clone(),
                    path: path.clone(),
                    present: true,
                    size: Some(disk.size),
                    mtime_ns: Some(disk.mtime_ns),
                    sha256: disk.sha256.clone(),
                    executable: disk.executable,
                    incoming_sha256: None,
                }),
                _ => None,
            })
            .collect()
    }

    fn setup(name: &str) -> (Dir, Blobs, PathBuf) {
        let d = Dir::new(name);
        let blobs = Blobs::at(d.0.join(".blobs"));
        let project = d.0.join("p");
        std::fs::create_dir_all(&project).unwrap();
        (d, blobs, project)
    }

    #[test]
    fn a_new_file_is_kept_in_the_blob_folder_and_an_untouched_one_is_not_read_again() {
        let (_d, blobs, project) = setup("new");
        std::fs::write(project.join("plan.md"), b"step 1").unwrap();
        let first = scan(&project, &[], &blobs, Depth::Quick, later(), false).unwrap();
        let [
            Finding::Changed {
                seen: None, disk, ..
            },
        ] = first.findings.as_slice()
        else {
            panic!("{first:?}");
        };
        assert_eq!(
            blobs.get(disk.sha256.as_deref().unwrap()).unwrap(),
            b"step 1"
        );
        let known = known_of(&first);
        let again = scan(&project, &known, &blobs, Depth::Quick, later(), false).unwrap();
        assert!(again.findings.is_empty(), "{again:?}");
        // A full scan reads it, and finds the same content: nothing to record.
        let full = scan(&project, &known, &blobs, Depth::Full, later(), false).unwrap();
        assert!(full.findings.is_empty(), "{full:?}");
        // An edit is recorded against what the store had.
        std::fs::write(project.join("plan.md"), b"step 1, step 2").unwrap();
        let edited = scan(&project, &known, &blobs, Depth::Quick, later(), false).unwrap();
        let [Finding::Changed { seen, .. }] = edited.findings.as_slice() else {
            panic!("{edited:?}");
        };
        assert_eq!(seen, &known[0].sha256);
    }

    #[test]
    fn a_big_file_is_read_as_a_stream_once_only_when_its_server_keeps_big_files() {
        let (_d, blobs, project) = setup("big");
        let bytes = vec![7u8; pf::MAX_FILE_BYTES + 1];
        std::fs::write(project.join("clip.mp4"), &bytes).unwrap();
        // No bucket: never read.
        let unread = scan(&project, &[], &blobs, Depth::Full, later(), false).unwrap();
        let [Finding::Changed { disk, .. }] = unread.findings.as_slice() else {
            panic!("{unread:?}");
        };
        assert_eq!(disk.sha256, None);
        // A bucket: its SHA-256 is read, and it isn't copied to the blob folder.
        let first = scan(&project, &[], &blobs, Depth::Quick, later(), true).unwrap();
        let [Finding::Changed { disk, .. }] = first.findings.as_slice() else {
            panic!("{first:?}");
        };
        let sha = disk.sha256.clone().expect("read");
        assert_eq!(sha, sha256_hex(&bytes));
        assert!(!blobs.has(&sha));
        // With the same size and time it isn't read again, not even by the hourly full scan:
        // these bytes changed, but the scan can't know without reading 1 MiB again.
        let known = known_of(&first);
        let at = project.join("clip.mp4");
        let time = std::fs::metadata(&at).unwrap().modified().unwrap();
        let mut edited = bytes.clone();
        edited[0] = 8;
        std::fs::write(&at, &edited).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&at)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let full = scan(&project, &known, &blobs, Depth::Full, later(), true).unwrap();
        assert!(full.findings.is_empty(), "{full:?}");
        // Its time moves: read again.
        std::fs::File::options()
            .write(true)
            .open(&at)
            .unwrap()
            .set_modified(time + std::time::Duration::from_secs(1))
            .unwrap();
        let again = scan(&project, &known, &blobs, Depth::Quick, later(), true).unwrap();
        let [Finding::Changed { disk, seen, .. }] = again.findings.as_slice() else {
            panic!("{again:?}");
        };
        assert_eq!(seen.as_deref(), Some(sha.as_str()));
        assert_eq!(disk.sha256, Some(sha256_hex(&edited)));
    }

    #[test]
    fn a_file_still_being_written_waits_for_the_next_scan() {
        let (_d, blobs, project) = setup("settle");
        std::fs::write(project.join("draft.md"), b"half").unwrap();
        let now = crate::daemon::system_now();
        let first = scan(&project, &[], &blobs, Depth::Quick, now, false).unwrap();
        assert!(first.findings.is_empty(), "{first:?}");
        assert_eq!(first.unsettled, 1);
        let later = scan(&project, &[], &blobs, Depth::Quick, later(), false).unwrap();
        assert_eq!(later.findings.len(), 1);
    }

    /// Asked for them, the scan says what files still being written hold now. It keeps nothing of
    /// them, and the next scan takes them as before.
    #[test]
    fn a_file_still_being_written_is_looked_at_when_asked() {
        let (_d, blobs, project) = setup("early");
        std::fs::write(project.join("draft.md"), b"half").unwrap();
        std::fs::write(project.join("clip.mp4"), vec![7u8; pf::MAX_FILE_BYTES + 1]).unwrap();
        let big = BigFiles {
            read: true,
            ..BigFiles::default()
        };
        let look = |known: &[Known], now: Millis| {
            scan_with(&project, known, &blobs, Depth::Quick, now, &big, true).unwrap()
        };
        let now = crate::daemon::system_now();
        let first = look(&[], now);
        assert!(first.findings.is_empty(), "{first:?}");
        assert_eq!(first.unsettled, 2);
        let early: Vec<_> = first.early.iter().collect();
        assert_eq!(early[0].path, "clip.mp4");
        assert_eq!(early[0].disk.sha256, None);
        assert_eq!(early[0].disk.size, pf::MAX_FILE_BYTES as i64 + 1);
        assert_eq!(early[1].disk.sha256, Some(sha256_hex(b"half")));
        assert_eq!(early[1].bytes, b"half");
        assert!(!blobs.root().exists(), "nothing is kept yet");
        let settled = look(&[], later());
        assert_eq!(settled.findings.len(), 2);
        assert!(settled.early.is_empty(), "{settled:?}");
        // As the last scan recorded them: nothing to look at.
        let again = look(&known_of(&settled), now);
        assert!(again.early.is_empty() && again.findings.is_empty());
    }

    #[test]
    fn a_file_over_one_mebibyte_is_never_read_or_kept() {
        let (_d, blobs, project) = setup("large");
        std::fs::write(project.join("big.bin"), vec![7u8; pf::MAX_FILE_BYTES + 1]).unwrap();
        let s = scan(&project, &[], &blobs, Depth::Full, later(), false).unwrap();
        let [Finding::Changed { disk, .. }] = s.findings.as_slice() else {
            panic!("{s:?}");
        };
        assert_eq!(disk.sha256, None);
        assert!(!blobs.root().exists(), "its bytes are never kept");
        let again = scan(&project, &known_of(&s), &blobs, Depth::Full, later(), false).unwrap();
        assert!(again.findings.is_empty(), "{again:?}");
    }

    #[test]
    fn a_name_in_other_letters_on_a_disk_that_ignores_case_keeps_its_path() {
        let (_d, blobs, project) = setup("case");
        std::fs::write(project.join("notes.md"), b"one").unwrap();
        let known = known_of(&scan(&project, &[], &blobs, Depth::Quick, later(), false).unwrap());
        std::fs::rename(project.join("notes.md"), project.join("Notes.md")).unwrap();
        let s = scan(&project, &known, &blobs, Depth::Full, later(), false).unwrap();
        if project.join("notes.md").exists() {
            // The same file: nothing is gone, and the path stays.
            assert!(
                s.findings
                    .iter()
                    .all(|f| !matches!(f, Finding::Gone { .. })),
                "{s:?}"
            );
            assert!(
                s.findings
                    .iter()
                    .all(|f| !matches!(f, Finding::Changed { path, .. } if path == "Notes.md")),
                "{s:?}"
            );
        } else {
            // A disk that keeps case: the old name is gone, before the new one is found.
            assert!(matches!(s.findings[0], Finding::Gone { .. }), "{s:?}");
        }
    }

    #[test]
    fn the_teams_bytes_found_on_disk_finish_a_fetch_instead_of_being_sent() {
        let (_d, blobs, project) = setup("finish");
        std::fs::write(project.join("plan.md"), b"old").unwrap();
        let mut known =
            known_of(&scan(&project, &[], &blobs, Depth::Quick, later(), false).unwrap());
        known[0].incoming_sha256 = Some(sha256_hex(b"team's"));
        std::fs::write(project.join("plan.md"), b"team's").unwrap();
        let s = scan(&project, &known, &blobs, Depth::Full, later(), false).unwrap();
        assert!(
            matches!(s.findings.as_slice(), [Finding::FinishPull { .. }]),
            "{s:?}"
        );
    }

    #[test]
    fn many_files_gone_is_held_and_a_renamed_folder_is_not() {
        let (d, blobs, project) = setup("gone");
        for n in 0..12 {
            d.write(&format!("p/docs/{n}.md"), format!("doc {n}").as_bytes());
        }
        let known = known_of(&scan(&project, &[], &blobs, Depth::Quick, later(), false).unwrap());
        assert_eq!(known.len(), 12);
        // The folder renamed: twelve gone, twelve new with the same contents.
        std::fs::rename(project.join("docs"), project.join("notes")).unwrap();
        let renamed = scan(&project, &known, &blobs, Depth::Quick, later(), false).unwrap();
        assert!(!renamed.many_gone);
        let gone = renamed
            .findings
            .iter()
            .filter(|f| matches!(f, Finding::Gone { .. }))
            .count();
        assert_eq!(gone, 12);
        // The folder emptied: twelve gone and nothing new.
        std::fs::remove_dir_all(project.join("notes")).unwrap();
        let emptied = scan(&project, &known, &blobs, Depth::Quick, later(), false).unwrap();
        assert!(emptied.many_gone);
        assert!(emptied.findings.is_empty(), "{emptied:?}");
        assert_eq!(emptied.gone_paths.len(), 12);
        // Nine gone of twelve is not many.
        for n in 0..3 {
            d.write(&format!("p/docs/{n}.md"), format!("doc {n}").as_bytes());
        }
        let nine = scan(&project, &known, &blobs, Depth::Quick, later(), false).unwrap();
        assert!(!nine.many_gone);
    }

    #[test]
    fn names_are_given_in_composed_form() {
        // "é" as e and a combining accent.
        assert_eq!(nfc("cafe\u{301}.md"), "caf\u{e9}.md");
        assert_eq!(nfc("plain.md"), "plain.md");
    }
}
