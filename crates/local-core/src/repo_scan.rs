//! Finding git repositories and inspecting folders to link from the desktop app.
//!
//! Reads `.git/config` directly without starting `git`, matching `cli`'s hook repo discovery, and
//! supports plain non-git folders with a `folder:<canonical_path>` key.

use api::local::ScannedFolder;
use rules::Millis;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// One local folder ready to be added to the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedFolder {
    pub root: PathBuf,
    pub root_key: String,
    pub name: String,
    pub is_git: bool,
}

/// Inspects a folder chosen by the user: if it (or an ancestor) has `.git`, uses that git
/// repository's root and cleaned origin (or `path:<root>`); otherwise treats the folder itself as
/// a plain non-git folder (`folder:<canonical_path>`).
pub fn inspect_folder(folder: &Path) -> Result<InspectedFolder, String> {
    let canon = platform::canonical_path(folder)
        .map_err(|e| format!("Could not open folder {}: {e}", folder.display()))?;
    if !canon.is_dir() {
        return Err(format!("{} is not a folder.", canon.display()));
    }
    if let Some(git) = find_git(&canon) {
        return Ok(git);
    }
    let root_text = canon.to_string_lossy().replace('\\', "/");
    let name = canon
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| root_text.clone());
    Ok(InspectedFolder {
        root: canon,
        root_key: format!("folder:{root_text}"),
        name,
        is_git: false,
    })
}

/// Finds the nearest git repository containing `start`.
pub fn find_git(start: &Path) -> Option<InspectedFolder> {
    let root = start
        .ancestors()
        .find(|dir| dir.join(".git").exists())?
        .to_path_buf();
    let remote = git_dir_config(&root.join(".git")).and_then(|config| origin_url(&config));
    let key = remote.as_deref().and_then(clean_remote);
    let root_text = root.to_string_lossy().replace('\\', "/");
    let name = match &key {
        Some(k) => k.rsplit('/').next().unwrap_or(k).to_string(),
        None => root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| root_text.clone()),
    };
    Some(InspectedFolder {
        root,
        root_key: key.unwrap_or_else(|| format!("path:{root_text}")),
        name,
        is_git: true,
    })
}

/// Bounded scan of common developer folders under `home` (depth 2) for git repositories.
pub fn scan_home(
    home: &Path,
    tracked_keys: &HashSet<String>,
    tracked_folders: &HashSet<String>,
) -> Vec<ScannedFolder> {
    const ROOTS: &[&str] = &[
        "Documents",
        "Code",
        "code",
        "Projects",
        "projects",
        "Developer",
        "dev",
        "src",
        "work",
        "repos",
        "workspace",
        "GitHub",
        "Desktop",
    ];
    const SKIP: &[&str] = &[
        "node_modules",
        "target",
        "Library",
        "Applications",
        "Pictures",
        "Music",
        "Movies",
        "Downloads",
        "wt",
        "dist",
        "build",
        "vendor",
    ];
    const MAX_RESULTS: usize = 60;

    let mut seen_paths = HashSet::new();
    let mut found = Vec::new();
    let mut scan_roots = Vec::new();
    for name in ROOTS {
        let p = home.join(name);
        if p.is_dir() {
            scan_roots.push(p);
        }
    }

    fn walk(
        dir: &Path,
        depth: usize,
        tracked_keys: &HashSet<String>,
        tracked_folders: &HashSet<String>,
        seen_paths: &mut HashSet<PathBuf>,
        found: &mut Vec<ScannedFolder>,
    ) {
        if found.len() >= MAX_RESULTS {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if found.len() >= MAX_RESULTS {
                return;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || SKIP.iter().any(|s| *s == name_str.as_ref()) {
                continue;
            }
            let path = entry.path();
            if path.join(".git").exists() {
                let canon = platform::canonical_path(&path).unwrap_or_else(|_| path.clone());
                if !seen_paths.insert(canon.clone()) {
                    continue;
                }
                if let Some(info) = find_git(&canon) {
                    let folder = info.root.to_string_lossy().into_owned();
                    let normalized = folder.replace('\\', "/");
                    let already_tracked = tracked_keys.contains(&info.root_key)
                        || tracked_folders.contains(&folder)
                        || tracked_folders.contains(&normalized);
                    found.push(ScannedFolder {
                        folder,
                        name: info.name,
                        root_key: info.root_key,
                        is_git: true,
                        already_tracked,
                    });
                }
                continue;
            }
            if depth > 0 {
                walk(
                    &path,
                    depth - 1,
                    tracked_keys,
                    tracked_folders,
                    seen_paths,
                    found,
                );
            }
        }
    }

    for root in &scan_roots {
        walk(
            root,
            1,
            tracked_keys,
            tracked_folders,
            &mut seen_paths,
            &mut found,
        );
    }
    found.sort_by(|a, b| {
        a.already_tracked
            .cmp(&b.already_tracked)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.folder.cmp(&b.folder))
    });
    found
}

fn git_dir_config(dot_git: &Path) -> Option<String> {
    std::fs::read_to_string(common_dir(dot_git)?.join("config")).ok()
}

/// The git data of the repository `dot_git` belongs to, which all its worktrees share.
fn common_dir(dot_git: &Path) -> Option<PathBuf> {
    if dot_git.is_dir() {
        return Some(dot_git.to_path_buf());
    }
    let text = std::fs::read_to_string(dot_git).ok()?;
    let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let gitdir = dot_git.parent()?.join(gitdir);
    Some(match std::fs::read_to_string(gitdir.join("commondir")) {
        Ok(common) => gitdir.join(common.trim()),
        Err(_) => gitdir,
    })
}

/// What tells whether the git data in a folder is the same as before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GitData {
    /// When it was made, in nanoseconds since 1970. Git writes `description` then and never again.
    pub made_at: i64,
    /// It came from another place, so it had an address from the start.
    pub cloned: bool,
}

/// [`GitData`] of the repository whose root is `root`. `None` when it can't be told.
pub fn git_data(root: &Path) -> Option<GitData> {
    let dir = common_dir(&root.join(".git"))?;
    let made = match std::fs::symlink_metadata(dir.join("description")) {
        Ok(m) if m.is_file() => m.modified().ok()?,
        _ => std::fs::metadata(&dir).ok()?.created().ok()?,
    };
    let made = made.duration_since(std::time::UNIX_EPOCH).ok()?;
    let log = std::fs::read(dir.join("logs").join("HEAD")).unwrap_or_default();
    let first = log.split(|b| *b == b'\n').next().unwrap_or_default();
    Some(GitData {
        made_at: i64::try_from(made.as_nanos()).ok()?,
        cloned: String::from_utf8_lossy(first).contains("\tclone: from "),
    })
}

/// Whether the git data in `root` shows that it had a remote before `at`: its settings are older
/// than that, or it heard of a branch there earlier. `false` when nothing shows it.
pub fn had_a_remote_before(root: &Path, at: Millis) -> bool {
    fn heard_before(logs: &Path, at: Millis) -> bool {
        let entries = std::fs::read_dir(logs).into_iter().flatten().flatten();
        entries.map(|e| e.path()).any(|log| {
            if log.is_dir() {
                return heard_before(&log, at);
            }
            // `<old> <new> <name> <address> <seconds> <zone>\t<what>`, the oldest first.
            let text = std::fs::read(&log).unwrap_or_default();
            let first = text.split(|b| *b == b'\n').next().unwrap_or_default();
            let first = String::from_utf8_lossy(first);
            let head = first.split('\t').next().unwrap_or_default();
            let seconds = head.rsplit(' ').nth(1).and_then(|s| s.parse::<i64>().ok());
            seconds.is_some_and(|s| s.saturating_mul(1000) < at.0)
        })
    }
    let Some(dir) = common_dir(&root.join(".git")) else {
        return false;
    };
    let settings = std::fs::metadata(dir.join("config")).and_then(|m| m.modified());
    let since = settings
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok());
    since.is_some_and(|s| (s.as_millis() as i64) < at.0)
        || heard_before(&dir.join("logs").join("refs").join("remotes"), at)
}

fn origin_url(config: &str) -> Option<String> {
    let mut in_origin = false;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_origin = line.replace(' ', "") == "[remote\"origin\"]";
            continue;
        }
        if in_origin
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == "url"
        {
            return Some(v.trim().trim_matches('"').to_string());
        }
    }
    None
}

fn clean_remote(url: &str) -> Option<String> {
    let url = url.trim();
    let (rest, scp) = match url.split_once("://") {
        Some((scheme, rest)) if scheme != "file" => (rest, false),
        Some(_) => return None,
        None if url.contains(':') && !url.starts_with('/') && url.find(':') > Some(1) => {
            (url, true)
        }
        None => return None,
    };
    let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
    let (host, path) = if scp {
        rest.split_once(':')?
    } else {
        rest.split_once('/')?
    };
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some(format!("{host}/{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_git_and_plain_folders() {
        let root = std::env::temp_dir().join(format!("rondun-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let git_dir = root.join("Code/shop");
        std::fs::create_dir_all(git_dir.join(".git")).unwrap();
        std::fs::write(
            git_dir.join(".git/config"),
            "[remote \"origin\"]\n\turl = https://github.com/acme/shop.git\n",
        )
        .unwrap();
        let plain_dir = root.join("Documents/notes");
        std::fs::create_dir_all(&plain_dir).unwrap();

        let git = inspect_folder(&git_dir).unwrap();
        assert!(git.is_git);
        assert_eq!(git.root_key, "github.com/acme/shop");
        assert_eq!(git.name, "shop");

        let plain = inspect_folder(&plain_dir).unwrap();
        assert!(!plain.is_git);
        assert!(plain.root_key.starts_with("folder:"));
        assert_eq!(plain.name, "notes");

        let scanned = scan_home(&root, &HashSet::new(), &HashSet::new());
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].name, "shop");
        assert!(scanned[0].is_git);
        assert!(!scanned[0].already_tracked);

        let mut keys = HashSet::new();
        keys.insert("github.com/acme/shop".to_string());
        let scanned_tracked = scan_home(&root, &keys, &HashSet::new());
        assert!(scanned_tracked[0].already_tracked);

        let _ = std::fs::remove_dir_all(&root);
    }
}
