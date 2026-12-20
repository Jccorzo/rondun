//! The repository a tool works in: its top folder, and the key that names it in the store
//! (`RepositorySpec::root_key`). Read from files, without starting `git`: a hook lives a few
//! milliseconds.

use std::path::{Path, PathBuf};

/// A repository found from a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The top folder of the checkout: the folder that holds `.git`.
    pub root: PathBuf,
    /// The cleaned address of `origin`, such as `github.com/owner/name`, or `path:<root>` with
    /// `/` between names when the repository has no `origin`.
    pub root_key: String,
    /// The last name of the address or of the folder.
    pub name: String,
}

/// The repository that holds `start`, by the nearest folder up that has `.git` (a folder, or a
/// file as a worktree has).
pub fn find(start: &Path) -> Option<Repo> {
    let root = start
        .ancestors()
        .find(|dir| dir.join(".git").exists())?
        .to_path_buf();
    let common = git_common_dir(&root.join(".git"));
    let remote = common
        .as_ref()
        .and_then(|dir| std::fs::read_to_string(dir.join("config")).ok())
        .and_then(|config| origin_url(&config));
    let key = remote.as_deref().and_then(clean_remote);
    // Linked worktrees share a repository even without an origin. Keep the actual
    // checkout as root for file paths, and use the common checkout for identity.
    let identity = common
        .as_deref()
        .filter(|dir| dir.ends_with(".git"))
        .and_then(Path::parent)
        .unwrap_or(&root);
    // The key is the folder's real path, so a link or a Windows short name (`RUNNER~1`) on the
    // way in gives the same key. `root` stays as it was reached: event paths are cut against it.
    let real = platform::canonical_path(identity).unwrap_or_else(|_| identity.to_path_buf());
    let root_text = real.to_string_lossy().replace('\\', "/");
    let name = match &key {
        Some(k) => k.rsplit('/').next().unwrap_or(k).to_string(),
        None => identity
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root_text.clone()),
    };
    Some(Repo {
        root_key: key.unwrap_or_else(|| format!("path:{root_text}")),
        root,
        name,
    })
}

/// Finds a git repository containing `start`, or falls back to a linked plain folder recorded in
/// the local store's `checkouts` table.
pub fn find_with_store(start: &Path, folders: &platform::Folders) -> Option<Repo> {
    if let Some(git) = find(start) {
        return Some(git);
    }
    let canon = platform::canonical_path(start).unwrap_or_else(|_| start.to_path_buf());
    let path_str = canon.to_string_lossy();
    let mut store = store::Store::open(&folders.data().join(store::FILE_NAME)).ok()?;
    let (row, folder) = store
        .find_repository_by_folder(&path_str, local_core::daemon::system_now())
        .ok()??;
    Some(Repo {
        root: PathBuf::from(folder),
        root_key: row.root_key,
        name: row.name,
    })
}

/// Finds a repository when an agent opens a multi-repo parent workspace (a folder that has no
/// `.git` of its own): first checks tracked child checkouts recorded in the local store, then
/// falls back to a unique direct child git repository if exactly one exists.
pub fn find_in_parent_workspace(parent: &Path, folders: &platform::Folders) -> Option<Repo> {
    let canon = platform::canonical_path(parent).unwrap_or_else(|_| parent.to_path_buf());
    let path_str = canon.to_string_lossy();
    if let Ok(mut store) = store::Store::open(&folders.data().join(store::FILE_NAME))
        && let Ok(Some((row, folder))) =
            store.find_child_repository_under(&path_str, local_core::daemon::system_now())
    {
        return Some(Repo {
            root: PathBuf::from(folder),
            root_key: row.root_key,
            name: row.name,
        });
    }
    let entries = std::fs::read_dir(&canon).ok()?;
    let mut found: Option<Repo> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir()
            && p.join(".git").exists()
            && let Some(repo) = find(&p)
        {
            if found.is_some() {
                return None;
            }
            found = Some(repo);
        }
    }
    found
}

/// The repository's common directory, found from the checkout or the worktree's
/// `.git` file leads to.
fn git_common_dir(dot_git: &Path) -> Option<PathBuf> {
    let dir = if dot_git.is_dir() {
        dot_git.to_path_buf()
    } else {
        let text = std::fs::read_to_string(dot_git).ok()?;
        let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
        let gitdir = dot_git.parent()?.join(gitdir);
        match std::fs::read_to_string(gitdir.join("commondir")) {
            Ok(common) => platform::canonical_path(&gitdir.join(common.trim())).ok()?,
            Err(_) => gitdir,
        }
    };
    Some(dir)
}

/// The `url` of `[remote "origin"]` in a git config.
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

/// A remote address without its scheme, user, password, port, `.git` and trailing `/`, the host
/// in small letters: `https://u:p@GitHub.com/o/r.git` and `git@github.com:o/r` both give
/// `github.com/o/r`. `None` for a local path.
pub fn clean_remote(url: &str) -> Option<String> {
    let url = url.trim();
    let (rest, scp) = match url.split_once("://") {
        Some((scheme, rest)) if scheme != "file" => (rest, false),
        Some(_) => return None,
        // `user@host:path`, not a Windows drive (`C:\…`) or a plain path.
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
    fn remotes_are_cleaned_to_one_key() {
        for url in [
            "https://github.com/owner/shop.git",
            "https://user:secret@GitHub.com/owner/shop",
            "git@github.com:owner/shop.git",
            "ssh://git@github.com:22/owner/shop.git",
            "github.com:owner/shop/",
        ] {
            assert_eq!(
                clean_remote(url).as_deref(),
                Some("github.com/owner/shop"),
                "{url}"
            );
        }
        for local in [
            "/srv/git/shop.git",
            "file:///srv/git/shop",
            "C:\\git\\shop",
            "../shop",
        ] {
            assert_eq!(clean_remote(local), None, "{local}");
        }
    }

    #[test]
    fn origin_is_read_from_the_config() {
        let config = "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://x.org/a/b\n[remote \"origin\"]\n\turl = git@github.com:o/r.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n";
        assert_eq!(
            origin_url(config).as_deref(),
            Some("git@github.com:o/r.git")
        );
        assert_eq!(origin_url("[core]\n"), None);
    }

    #[test]
    fn a_folder_inside_a_checkout_finds_its_top() {
        let dir = std::env::temp_dir().join(format!("rondun-repo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("shop/.git")).unwrap();
        std::fs::create_dir_all(dir.join("shop/src/deep")).unwrap();
        std::fs::write(
            dir.join("shop/.git/config"),
            "[remote \"origin\"]\n\turl = https://github.com/o/shop.git\n",
        )
        .unwrap();
        let repo = find(&dir.join("shop/src/deep")).unwrap();
        assert_eq!(repo.root, dir.join("shop"));
        assert_eq!(repo.root_key, "github.com/o/shop");
        assert_eq!(repo.name, "shop");
        // A worktree: `.git` is a file that leads to the main repository's config.
        std::fs::create_dir_all(dir.join("shop/.git/worktrees/wt")).unwrap();
        std::fs::write(dir.join("shop/.git/worktrees/wt/commondir"), "../..\n").unwrap();
        std::fs::create_dir_all(dir.join("wt")).unwrap();
        std::fs::write(
            dir.join("wt/.git"),
            format!("gitdir: {}\n", dir.join("shop/.git/worktrees/wt").display()),
        )
        .unwrap();
        let wt = find(&dir.join("wt")).unwrap();
        assert_eq!(wt.root_key, "github.com/o/shop");
        std::fs::remove_file(dir.join("shop/.git/config")).unwrap();
        let linked = find(&dir.join("wt")).unwrap();
        assert_eq!(linked.root, dir.join("wt"));
        assert_eq!(
            linked.root_key,
            find(&platform::canonical_path(&dir.join("shop")).unwrap())
                .unwrap()
                .root_key
        );
        // No origin: the folder names it.
        std::fs::create_dir_all(dir.join("plain/.git")).unwrap();
        let plain = find(&dir.join("plain")).unwrap();
        assert!(plain.root_key.starts_with("path:"), "{}", plain.root_key);
        assert!(plain.root_key.ends_with("/plain"));
        assert!(!plain.root_key.contains('\\'));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A checkout with no origin has one key however its folder is reached: through a link, or
    /// on Windows by a short name such as `RUNNER~1`, as a tool's event or a shell can give it.
    #[test]
    fn a_folder_reached_another_way_has_the_same_key() {
        let dir = std::env::temp_dir().join(format!("rondun-repo-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("plain/.git")).unwrap();
        let real = find(&dir.join("plain")).unwrap();
        assert_eq!(
            real.root_key,
            format!(
                "path:{}",
                platform::canonical_path(&dir.join("plain"))
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            )
        );
        // Windows makes links only with Developer Mode or the right to; the short name case is
        // covered there by the cli's files_alone test.
        if platform::make_link(&dir.join("plain"), &dir.join("link")).is_ok() {
            let linked = find(&dir.join("link")).unwrap();
            assert_eq!(linked.root, dir.join("link"));
            assert_eq!(linked.root_key, real.root_key);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
