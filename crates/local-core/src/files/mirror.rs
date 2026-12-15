//! Two-way mirror between a project's canonical folder (`~/rondun/projects/<project>/`) and a
//! git-excluded workspace folder inside each linked repository checkout
//! (`<repo>/.rondun/files/<project>/`).
//!
//! Agents and desktop IDEs (Claude Code Desktop, Codex, Cursor, Antigravity) restrict file links
//! and workspace viewers to paths inside the session's repository folder. Mirroring project files
//! into `<repo>/.rondun/files/<project>/` — hidden from git via `.git/info/exclude`, never
//! touching `.gitignore` — lets agents and IDEs read, write, and click-to-open plans naturally
//! while `~/rondun/projects/<project>/` stays the canonical store for Desktop UI, local history,
//! and team sync.

use super::blobs::sha256_hex;
use super::cloud::{self, FILES_DIR, FilesPlace};
use super::scan;
use super::sync::write_whole;
use super::{FilesError, folder_of, lock_project, project_of_repository, ready_folder};
use platform::Folders;
use rules::Millis;
use rules::project::{FolderState, Follow};
use rules::project_file as pf;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use store::{ProjectRow, Store};

/// Subdirectory inside `<repo>/.rondun/files/` where per-project mirror sync state lives.
const STATE_DIR: &str = ".mirror-state";

/// Cache of checkouts already verified hidden by `cloud::hide_from_git` in this process, so
/// periodic mirror ticks avoid spawning `git check-ignore` every few seconds.
static VERIFIED_EXCLUDES: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// Summary of what one mirror pass copied or removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirrorReport {
    /// Files written or removed in the canonical `~/rondun/projects/<project>/` folder.
    pub canonical_changed: usize,
    /// Files written or removed in `<repo>/.rondun/files/<project>/`.
    pub mirror_changed: usize,
}

/// The repo-local mirror locations prepared for one repository checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceMirror {
    /// `<repo>/.rondun/files/<project_folder>`
    pub project_dir: PathBuf,
    /// Repo-local paths (or canonical fallbacks) for each active read-only shortcut.
    pub read_only: Vec<PathBuf>,
    pub report: MirrorReport,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct MirrorState {
    files: BTreeMap<String, String>,
}

struct DiskFile {
    sha256: String,
    mtime_ns: i64,
    executable: bool,
    bytes: Vec<u8>,
}

/// The repo-local mirror directory for `project_folder` inside `checkout`.
pub fn workspace_project_dir(checkout: &Path, project_folder: &str) -> PathBuf {
    checkout.join(FILES_DIR).join(project_folder)
}

fn state_file_path(checkout: &Path, project_folder: &str) -> PathBuf {
    checkout
        .join(FILES_DIR)
        .join(STATE_DIR)
        .join(format!("{project_folder}.json"))
}

fn exclude_lock_path(folders: &Folders) -> PathBuf {
    folders.locks().join("git-exclude.lock")
}

/// Ensures `<checkout>/.rondun/` is ignored via `.git/info/exclude` (never touching `.gitignore`)
/// and untracked by git. Returns `false` for non-git folders or checkouts inside `folders.projects()`.
pub fn ensure_git_hidden(folders: &Folders, checkout: &Path) -> bool {
    if !checkout.is_dir() {
        return false;
    }
    let canon_checkout = checkout
        .canonicalize()
        .unwrap_or_else(|_| checkout.to_path_buf());
    let projects_root = folders
        .projects()
        .canonicalize()
        .unwrap_or_else(|_| folders.projects().to_path_buf());
    if canon_checkout.starts_with(&projects_root) {
        return false;
    }
    // Check process-local cache first (re-verify if `.git` disappeared).
    if checkout.join(".git").exists()
        && let Ok(guard) = VERIFIED_EXCLUDES.lock()
        && guard
            .as_ref()
            .is_some_and(|set| set.contains(&canon_checkout))
    {
        return true;
    }
    let lock = exclude_lock_path(folders);
    let place = cloud::hide_from_git(checkout, &lock, folders.projects());
    if matches!(place, FilesPlace::Beside { .. }) {
        if let Ok(mut guard) = VERIFIED_EXCLUDES.lock() {
            guard
                .get_or_insert_with(HashSet::new)
                .insert(canon_checkout);
        }
        true
    } else {
        false
    }
}

fn load_state(path: &Path) -> MirrorState {
    std::fs::read(platform::long_path(path))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(path: &Path, state: &MirrorState) -> Result<(), FilesError> {
    let long = platform::long_path(path);
    if let Some(parent) = long.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(state).map_err(std::io::Error::other)?;
    platform::replace_file(&long, &bytes)?;
    Ok(())
}

fn read_tree(root: &Path) -> Result<BTreeMap<String, DiskFile>, FilesError> {
    let mut out = BTreeMap::new();
    if !root.is_dir() {
        return Ok(out);
    }
    let walked = scan::walk(root, &pf::ignored)?;
    for f in walked.files {
        if f.size as usize > pf::MAX_FILE_BYTES || pf::check_path(&f.path).is_err() {
            continue;
        }
        let full = platform::long_path(&root.join(&f.disk));
        let bytes = match std::fs::read(&full) {
            Ok(b) if b.len() <= pf::MAX_FILE_BYTES => b,
            _ => continue,
        };
        let sha256 = sha256_hex(&bytes);
        out.insert(
            f.path,
            DiskFile {
                sha256,
                mtime_ns: f.mtime_ns,
                executable: f.executable.unwrap_or(false),
                bytes,
            },
        );
    }
    Ok(out)
}

fn remove_file_and_empty_parents(root: &Path, rel: &str) {
    let full = platform::long_path(&root.join(rel));
    let _ = std::fs::remove_file(&full);
    let mut dir = full.parent();
    let root_long = platform::long_path(root);
    while let Some(d) = dir {
        if d == root_long || !d.starts_with(&root_long) {
            break;
        }
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

fn make_writable_if_exists(path: &Path) {
    let long = platform::long_path(path);
    if let Ok(meta) = std::fs::symlink_metadata(&long) {
        let mut perm = meta.permissions();
        if perm.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(&long, perm);
        }
    }
}

/// Runs a two-way mirror pass between `canonical` and `mirror_dir`, tracking the last agreed
/// SHA-256 per relative path in `state_file`.
pub(crate) fn sync_two_way(
    canonical: &Path,
    mirror_dir: &Path,
    state_file: &Path,
) -> Result<MirrorReport, FilesError> {
    std::fs::create_dir_all(platform::long_path(canonical))?;
    std::fs::create_dir_all(platform::long_path(mirror_dir))?;

    let prev_state = load_state(state_file);
    let c_files = read_tree(canonical)?;
    let m_files = read_tree(mirror_dir)?;

    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    all_paths.extend(c_files.keys().cloned());
    all_paths.extend(m_files.keys().cloned());
    all_paths.extend(prev_state.files.keys().cloned());

    let mut next_state = MirrorState::default();
    let mut report = MirrorReport::default();

    for rel in all_paths {
        let c = c_files.get(&rel);
        let m = m_files.get(&rel);
        let prev = prev_state.files.get(&rel).map(String::as_str);

        match (c, m) {
            (Some(cf), Some(mf)) => {
                if cf.sha256 == mf.sha256 {
                    next_state.files.insert(rel, cf.sha256.clone());
                } else if prev == Some(cf.sha256.as_str()) {
                    // Canonical unchanged, mirror edited → copy mirror → canonical.
                    let dst = platform::long_path(&canonical.join(&rel));
                    write_whole(&dst, &mf.bytes, mf.executable)?;
                    next_state.files.insert(rel, mf.sha256.clone());
                    report.canonical_changed += 1;
                } else if prev == Some(mf.sha256.as_str()) {
                    // Mirror unchanged, canonical edited → copy canonical → mirror.
                    let dst = platform::long_path(&mirror_dir.join(&rel));
                    write_whole(&dst, &cf.bytes, cf.executable)?;
                    next_state.files.insert(rel, cf.sha256.clone());
                    report.mirror_changed += 1;
                } else if mf.mtime_ns > cf.mtime_ns {
                    // Both modified independently; mirror is newer.
                    let dst = platform::long_path(&canonical.join(&rel));
                    write_whole(&dst, &mf.bytes, mf.executable)?;
                    next_state.files.insert(rel, mf.sha256.clone());
                    report.canonical_changed += 1;
                } else {
                    // Both modified independently; canonical wins on tie or newer mtime.
                    let dst = platform::long_path(&mirror_dir.join(&rel));
                    write_whole(&dst, &cf.bytes, cf.executable)?;
                    next_state.files.insert(rel, cf.sha256.clone());
                    report.mirror_changed += 1;
                }
            }
            (Some(cf), None) => {
                if prev == Some(cf.sha256.as_str()) {
                    // Previously synced, now removed from mirror while canonical untouched.
                    remove_file_and_empty_parents(canonical, &rel);
                    report.canonical_changed += 1;
                } else {
                    // New or updated in canonical (or `.rondun/` was freshly created/wiped).
                    let dst = platform::long_path(&mirror_dir.join(&rel));
                    write_whole(&dst, &cf.bytes, cf.executable)?;
                    next_state.files.insert(rel, cf.sha256.clone());
                    report.mirror_changed += 1;
                }
            }
            (None, Some(mf)) => {
                if prev == Some(mf.sha256.as_str()) {
                    // Previously synced, now removed from canonical while mirror untouched.
                    remove_file_and_empty_parents(mirror_dir, &rel);
                    report.mirror_changed += 1;
                } else {
                    // New or updated in mirror (e.g. plan written by agent in repo workspace).
                    let dst = platform::long_path(&canonical.join(&rel));
                    write_whole(&dst, &mf.bytes, mf.executable)?;
                    next_state.files.insert(rel, mf.sha256.clone());
                    report.canonical_changed += 1;
                }
            }
            (None, None) => {}
        }
    }

    if next_state.files != prev_state.files || !state_file.is_file() {
        save_state(state_file, &next_state)?;
    }
    Ok(report)
}

/// One-way mirror of a read-only shortcut (`canonical_root/<prefix>` → `mirror_root/<prefix>`).
fn sync_read_only_shortcut(
    canonical_root: &Path,
    prefix: &str,
    mirror_root: &Path,
) -> Result<usize, FilesError> {
    let trimmed = prefix.trim_matches('/');
    let src_base = if trimmed.is_empty() {
        canonical_root.to_path_buf()
    } else {
        canonical_root.join(trimmed)
    };
    let dst_base = if trimmed.is_empty() {
        mirror_root.to_path_buf()
    } else {
        mirror_root.join(trimmed)
    };
    let mut changed = 0;

    let src_meta = match std::fs::symlink_metadata(platform::long_path(&src_base)) {
        Ok(m) => m,
        Err(_) => return Ok(0),
    };
    if src_meta.is_file() {
        let bytes = std::fs::read(platform::long_path(&src_base))?;
        if bytes.len() <= pf::MAX_FILE_BYTES {
            let need = std::fs::read(platform::long_path(&dst_base))
                .map(|cur| cur != bytes)
                .unwrap_or(true);
            if need {
                make_writable_if_exists(&dst_base);
                let exec = platform::is_executable(&src_meta).unwrap_or(false);
                write_whole(&platform::long_path(&dst_base), &bytes, exec)?;
                if let Ok(m) = std::fs::metadata(platform::long_path(&dst_base)) {
                    let mut p = m.permissions();
                    p.set_readonly(true);
                    let _ = std::fs::set_permissions(platform::long_path(&dst_base), p);
                }
                changed += 1;
            }
        }
        return Ok(changed);
    }
    if !src_meta.is_dir() {
        return Ok(0);
    }

    std::fs::create_dir_all(platform::long_path(&dst_base))?;
    let src_files = read_tree(&src_base)?;
    let dst_files = read_tree(&dst_base)?;

    for (rel, sf) in &src_files {
        let needs_write = dst_files.get(rel).is_none_or(|df| df.sha256 != sf.sha256);
        if needs_write {
            let target = dst_base.join(rel);
            make_writable_if_exists(&target);
            write_whole(&platform::long_path(&target), &sf.bytes, sf.executable)?;
            if let Ok(m) = std::fs::metadata(platform::long_path(&target)) {
                let mut p = m.permissions();
                p.set_readonly(true);
                let _ = std::fs::set_permissions(platform::long_path(&target), p);
            }
            changed += 1;
        }
    }
    for rel in dst_files.keys() {
        if !src_files.contains_key(rel) {
            let target = dst_base.join(rel);
            make_writable_if_exists(&target);
            remove_file_and_empty_parents(&dst_base, rel);
            changed += 1;
        }
    }
    Ok(changed)
}

fn is_local_named_project(p: &ProjectRow) -> bool {
    !p.folder.is_empty() && !Path::new(&p.folder).is_absolute()
}

/// Mirrors a repository's project (and active read-only shortcuts) into `<checkout>/.rondun/files/`.
/// Returns `None` if the checkout is not a git repo, cannot safely hide `/.rondun/` in
/// `.git/info/exclude`, or the project uses an absolute sandbox path.
pub fn sync_checkout_for_repository(
    store: &mut Store,
    folders: &Folders,
    repository_id: &str,
    checkout: &Path,
    now: Millis,
) -> Option<WorkspaceMirror> {
    let project = project_of_repository(store, folders, repository_id, now).ok()?;
    if !is_local_named_project(&project) || project.read_only {
        return None;
    }
    if !ensure_git_hidden(folders, checkout) {
        return None;
    }
    let canonical = folder_of(folders, &project);
    let mirror_dir = workspace_project_dir(checkout, &project.folder);
    let state_file = state_file_path(checkout, &project.folder);
    let report = {
        let _lock = lock_project(folders, &project.id).ok()?;
        ready_folder(store, &project, &canonical).ok()?;
        sync_two_way(&canonical, &mirror_dir, &state_file).ok()?
    };

    let mut read_only = Vec::new();
    if let Ok(scope) = store.scope_of(repository_id) {
        for (source_id, prefix) in scope.shortcuts {
            let Ok(src) = store.project(&source_id) else {
                continue;
            };
            let src_canonical = folder_of(folders, &src);
            if is_local_named_project(&src) {
                let dst_root = workspace_project_dir(checkout, &src.folder);
                if sync_read_only_shortcut(&src_canonical, &prefix, &dst_root).is_ok() {
                    let trimmed = prefix.trim_matches('/');
                    let path = if trimmed.is_empty() {
                        dst_root
                    } else {
                        dst_root.join(trimmed)
                    };
                    read_only.push(path);
                    continue;
                }
            }
            let trimmed = prefix.trim_matches('/');
            read_only.push(if trimmed.is_empty() {
                src_canonical
            } else {
                src_canonical.join(trimmed)
            });
        }
    }

    Some(WorkspaceMirror {
        project_dir: mirror_dir,
        read_only,
        report,
    })
}

/// Syncs `project_id` two-way with every linked local git checkout of that project.
pub fn sync_project_mirrors(
    store: &mut Store,
    folders: &Folders,
    project_id: &str,
) -> Result<MirrorReport, FilesError> {
    let p = store.project(project_id)?;
    if !is_local_named_project(&p)
        || p.read_only
        || p.follow != Follow::On
        || p.folder_state != FolderState::Ok
    {
        return Ok(MirrorReport::default());
    }

    let mut checkouts: BTreeSet<PathBuf> = BTreeSet::new();
    for repo_id in store.project_repositories(&p.id)? {
        let Ok(r) = store.repository(&repo_id, Millis::ZERO) else {
            continue;
        };
        let mut found = store.checkouts(&r.id, Millis::ZERO)?;
        if found.is_empty() {
            let fallback = crate::local_routes::folder_of(&r.root_key);
            if !fallback.is_empty() {
                found.push(fallback);
            }
        }
        for c in found {
            let path = PathBuf::from(c);
            if path.is_dir() {
                checkouts.insert(path);
            }
        }
    }
    if checkouts.is_empty() {
        return Ok(MirrorReport::default());
    }

    let canonical = folder_of(folders, &p);
    let _lock = lock_project(folders, &p.id)?;
    if ready_folder(store, &p, &canonical).is_err() {
        return Ok(MirrorReport::default());
    }

    let mut total = MirrorReport::default();
    for checkout in checkouts {
        if !ensure_git_hidden(folders, &checkout) {
            continue;
        }
        let mirror_dir = workspace_project_dir(&checkout, &p.folder);
        let state_file = state_file_path(&checkout, &p.folder);
        if let Ok(r) = sync_two_way(&canonical, &mirror_dir, &state_file) {
            total.canonical_changed += r.canonical_changed;
            total.mirror_changed += r.mirror_changed;
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn setup(name: &str) -> (PathBuf, Folders, Store, PathBuf, String) {
        let root = std::env::temp_dir().join(format!(
            "rondun-mirror-{name}-{}-{}",
            std::process::id(),
            store::new_id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let home = root.join("home");
        let sync_home = root.join("rondun-home");
        let repo = root.join("repo");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "# repo\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);

        let folders = Folders::resolve(
            platform::Os::current(),
            &platform::Vars {
                home: Some(home),
                rondun_home: Some(sync_home),
                user_id: Some("test".into()),
                ..Default::default()
            },
        )
        .unwrap();
        folders.create().unwrap();
        let mut store = Store::open(&folders.data().join(store::FILE_NAME)).unwrap();
        let repo_row = store
            .ensure_repository(
                &store::RepositorySpec {
                    root_key: format!("path:{}", repo.display()),
                    name: "demo".into(),
                },
                Millis(1_000),
            )
            .unwrap();
        (root, folders, store, repo, repo_row.id)
    }

    #[test]
    fn two_way_mirror_syncs_both_directions_and_keeps_git_clean() {
        let (root, folders, mut store, repo, repo_id) = setup("two-way");
        // 1. Initial sync sets up .git/info/exclude and .rondun/files/demo/.
        let wm = sync_checkout_for_repository(&mut store, &folders, &repo_id, &repo, Millis(2_000))
            .expect("git checkout gets a workspace mirror");
        assert_eq!(wm.project_dir, repo.join(".rondun/files/demo"));
        assert!(!repo.join(".gitignore").exists());
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");

        let proj = store.project_of(&repo_id).unwrap().unwrap();
        let canonical = folder_of(&folders, &proj);

        // 2. Agent writes a plan inside <repo>/.rondun/files/demo/personal/plans/gtm.md.
        let plan_in_repo = wm.project_dir.join("personal/plans/gtm.md");
        std::fs::create_dir_all(plan_in_repo.parent().unwrap()).unwrap();
        std::fs::write(&plan_in_repo, "# GTM Plan\n\n- [ ] Ship v1\n").unwrap();
        // Still completely invisible to git!
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");

        // 3. Mirror sync copies the agent's plan into canonical ~/rondun/projects/demo/.
        let r1 = sync_project_mirrors(&mut store, &folders, &proj.id).unwrap();
        assert_eq!(r1.canonical_changed, 1);
        assert_eq!(
            std::fs::read_to_string(canonical.join("personal/plans/gtm.md")).unwrap(),
            "# GTM Plan\n\n- [ ] Ship v1\n"
        );

        // 4. Desktop/team creates a doc in canonical → mirrors back to <repo>/.rondun/files/demo/.
        let doc_in_canonical = canonical.join("architecture.md");
        std::fs::write(&doc_in_canonical, "# Architecture\n").unwrap();
        let r2 = sync_project_mirrors(&mut store, &folders, &proj.id).unwrap();
        assert_eq!(r2.mirror_changed, 1);
        assert_eq!(
            std::fs::read_to_string(wm.project_dir.join("architecture.md")).unwrap(),
            "# Architecture\n"
        );

        // 5. Removing a file from canonical removes it from mirror.
        std::fs::remove_file(&doc_in_canonical).unwrap();
        let r3 = sync_project_mirrors(&mut store, &folders, &proj.id).unwrap();
        assert_eq!(r3.mirror_changed, 1);
        assert!(!wm.project_dir.join("architecture.md").exists());

        // 6. Wiping `.rondun/` completely re-populates from canonical instead of deleting canonical!
        std::fs::remove_dir_all(repo.join(".rondun")).unwrap();
        let r4 = sync_project_mirrors(&mut store, &folders, &proj.id).unwrap();
        assert_eq!(r4.canonical_changed, 0);
        assert_eq!(r4.mirror_changed, 1);
        assert!(canonical.join("personal/plans/gtm.md").is_file());
        assert_eq!(
            std::fs::read_to_string(plan_in_repo).unwrap(),
            "# GTM Plan\n\n- [ ] Ship v1\n"
        );
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn read_only_shortcut_mirrors_one_way_into_workspace() {
        let (root, folders, mut store, repo, repo_id) = setup("shortcut");
        let brand_id = store::new_id();
        store.create_project(&brand_id, "brand", "brand").unwrap();
        let brand = store.project(&brand_id).unwrap();
        let brand_dir = folder_of(&folders, &brand);
        std::fs::create_dir_all(brand_dir.join("design")).unwrap();
        std::fs::write(brand_dir.join("design/tokens.md"), "# Tokens\n").unwrap();
        store
            .put_shortcut(&store::new_id(), &repo_id, &brand_id, "design/")
            .unwrap();

        let wm = sync_checkout_for_repository(&mut store, &folders, &repo_id, &repo, Millis(2_000))
            .unwrap();
        assert_eq!(wm.read_only, vec![repo.join(".rondun/files/brand/design")]);
        assert_eq!(
            std::fs::read_to_string(repo.join(".rondun/files/brand/design/tokens.md")).unwrap(),
            "# Tokens\n"
        );
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");

        // Updating canonical updates the read-only mirror cleanly.
        std::fs::write(brand_dir.join("design/tokens.md"), "# Tokens v2\n").unwrap();
        let _ = sync_checkout_for_repository(&mut store, &folders, &repo_id, &repo, Millis(3_000))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join(".rondun/files/brand/design/tokens.md")).unwrap(),
            "# Tokens v2\n"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn non_git_folder_skips_mirror_safely() {
        let (root, folders, mut store, _repo, repo_id) = setup("non-git");
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let wm =
            sync_checkout_for_repository(&mut store, &folders, &repo_id, &plain, Millis(2_000));
        assert!(wm.is_none());
        assert!(!plain.join(".rondun").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
