//! Helpers for this crate's tests: temporary folders and git repositories.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

/// A folder removed when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> TempDir {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "rondun-checkpoint-{name}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        // Canonical, so paths git prints compare equal (macOS: /var is /private/var).
        TempDir(platform::canonical_path(&path).unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs git in `dir` as a person would, with a throwaway identity and no global config.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = person_git(dir).args(args).output().expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A git command for the test's "person": no global or system config.
pub fn person_git(dir: &Path) -> Command {
    let mut cmd = crate::git::bare_command();
    cmd.current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test Person")
        .env("GIT_AUTHOR_EMAIL", "person@company.test")
        .env("GIT_COMMITTER_NAME", "Test Person")
        .env("GIT_COMMITTER_EMAIL", "person@company.test");
    cmd
}

pub fn write(dir: &Path, path: &str, text: &str) {
    let p = dir.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// An "origin" with two commits and a clone of it in `<root>/work`, which has one unpushed
/// commit. Returns the clone's path.
pub fn clone_with_work(root: &Path) -> PathBuf {
    let origin = root.join("origin");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "-b", "main"]);
    write(&origin, "README.md", "hello\n");
    write(&origin, "src/lib.rs", "pub fn a() {}\n");
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-q", "-m", "first"]);
    let work = root.join("work");
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    write(&work, "src/local.rs", "pub fn local() {}\n");
    git(&work, &["add", "src/local.rs"]);
    git(&work, &["commit", "-q", "-m", "unpushed"]);
    work
}

/// The person's view: `git status --short` and the number of loose objects and refs.
pub fn fingerprint(work: &Path) -> (String, usize, String) {
    let status = git(work, &["status", "--short", "-uall"]);
    let objects = walk_count(&work.join(".git/objects"));
    let refs = git(work, &["for-each-ref"]);
    (status, objects, refs)
}

fn walk_count(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                walk_count(&e.path())
            } else {
                1
            }
        })
        .sum()
}
