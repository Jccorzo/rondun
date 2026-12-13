//! Project files in a cloud sandbox (plan 07, section 6). Owner: the files-hook area; the rest of
//! `files/` is the files-core area's.
//!
//! A sandbox has no core: everything happens inside a hook, before it exits. The files go beside
//! the repository, in `<checkout>/.agent-sync/files/<project>/`, which git is told to ignore
//! ([`hide_from_git`]). When git can't be made to ignore them, they go outside the checkout.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// The folder inside a checkout that holds a sandbox's project files.
pub const FILES_DIR: &str = ".agent-sync/files";
/// The line `info/exclude` gets. The handover writes the same line
/// (`checkpoint::handover::write`), so either finds the other's.
pub const EXCLUDE_LINE: &str = "/.agent-sync/";
/// How long [`hide_from_git`] waits for the lock on `info/exclude`.
const EXCLUDE_WAIT: Duration = Duration::from_secs(2);

/// Where a sandbox keeps its project files: one folder per project below [`FilesPlace::root`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesPlace {
    /// `<checkout>/.agent-sync/files`, which git ignores.
    Beside { top: PathBuf },
    /// A folder outside the checkout (`$HOME/agent-sync/projects`), because git wouldn't ignore
    /// the one beside it.
    Outside { root: PathBuf },
}

impl FilesPlace {
    /// The folder that holds one folder per project.
    pub fn root(&self) -> PathBuf {
        match self {
            FilesPlace::Beside { top } => top.join(FILES_DIR),
            FilesPlace::Outside { root } => root.clone(),
        }
    }

    /// A project's folder (or a shortcut's source project's).
    pub fn folder(&self, project: &str) -> PathBuf {
        self.root().join(project)
    }

    /// A project's folder as the agent is told it, ending with `/`: relative to the checkout
    /// when the files are beside it (the agent works there), else the full path.
    pub fn shown(&self, project: &str) -> String {
        match self {
            FilesPlace::Beside { .. } => format!("{FILES_DIR}/{project}/"),
            FilesPlace::Outside { root } => {
                let mut s = root.join(project).to_string_lossy().into_owned();
                if !s.ends_with(std::path::MAIN_SEPARATOR) {
                    s.push(std::path::MAIN_SEPARATOR);
                }
                s
            }
        }
    }
}

/// Makes sure git never sees the project files beside the checkout `top`, and says where they
/// go (plan 07, 6.3):
///
/// 1. `info/exclude` gets [`EXCLUDE_LINE`], unless a line already says so. It is written whole,
///    under `lock`. `info/exclude` is never committed or pushed, and `.gitignore` isn't touched,
///    so the repository's history doesn't change. Tracked files under `.agent-sync/cloud/` stay
///    tracked: `info/exclude` only hides what git doesn't track.
/// 2. Git is asked: `git check-ignore -q .agent-sync/files/x` must succeed, and git must track
///    nothing under `.agent-sync/files/`.
/// 3. If either fails (no git, an unusual setup, a file someone committed there), the files go
///    to `outside` instead.
///
/// Safe to repeat. It never fails: the answer is always a place, and the safe one when in doubt.
pub fn hide_from_git(top: &Path, lock: &Path, outside: &Path) -> FilesPlace {
    let out = || FilesPlace::Outside {
        root: outside.to_path_buf(),
    };
    let Ok(repo) = checkpoint::git::Repo::discover(top) else {
        return out();
    };
    let exclude = repo.common_dir.join("info").join("exclude");
    if add_exclude_line(&exclude, lock).is_err() {
        return out();
    }
    let env = checkpoint::git::Env::default();
    let probe = format!("{FILES_DIR}/x");
    let ignored = repo
        .git(&env, &["check-ignore", "-q", "--", &probe])
        .is_ok();
    let tracked = repo
        .git(&env, &["ls-files", "-z", "--", FILES_DIR])
        .map(|o| !o.is_empty());
    if ignored && matches!(tracked, Ok(false)) {
        // The caller's own spelling of the folder, which the agent sees (not git's, which
        // resolves links).
        FilesPlace::Beside {
            top: top.to_path_buf(),
        }
    } else {
        out()
    }
}

/// Adds [`EXCLUDE_LINE`] to the exclude file once, written whole under `lock`.
fn add_exclude_line(exclude: &Path, lock: &Path) -> std::io::Result<()> {
    if let Some(dir) = exclude.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if let Some(dir) = lock.parent() {
        std::fs::create_dir_all(dir)?;
    }
    platform::edit_file(exclude, lock, EXCLUDE_WAIT, |old| {
        let text = String::from_utf8_lossy(old.unwrap_or_default()).into_owned();
        if text.lines().any(|l| l.trim() == EXCLUDE_LINE) {
            return Ok::<_, std::io::Error>((None, ()));
        }
        let mut new = text;
        if !new.is_empty() && !new.ends_with('\n') {
            new.push('\n');
        }
        new.push_str("# agent-sync's project files and handover, never committed\n");
        new.push_str(EXCLUDE_LINE);
        new.push('\n');
        Ok((Some(new.into_bytes()), ()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh git checkout with one commit, in a folder of its own.
    struct Checkout {
        dir: PathBuf,
    }

    impl Checkout {
        fn new(name: &str) -> Checkout {
            let dir = std::env::temp_dir().join(format!(
                "as-cloud-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(dir.join("top")).unwrap();
            let c = Checkout { dir };
            c.git(&["init", "-q"]);
            std::fs::create_dir_all(c.top().join(".agent-sync/cloud")).unwrap();
            std::fs::write(c.top().join(".agent-sync/cloud/hook.sh"), "#!/bin/sh\n").unwrap();
            std::fs::write(c.top().join("README.md"), "hi\n").unwrap();
            c.git(&["add", "-A"]);
            c.git(&["commit", "-q", "-m", "first"]);
            c
        }
        fn top(&self) -> PathBuf {
            self.dir.join("top")
        }
        fn lock(&self) -> PathBuf {
            self.dir.join("locks/exclude.lock")
        }
        fn outside(&self) -> PathBuf {
            self.dir.join("home/agent-sync/projects")
        }
        fn git(&self, args: &[&str]) -> String {
            let out = checkpoint::git::bare_command()
                .arg("-C")
                .arg(self.top())
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        }
        fn exclude(&self) -> String {
            std::fs::read_to_string(self.top().join(".git/info/exclude")).unwrap_or_default()
        }
    }

    impl Drop for Checkout {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn files_beside_the_checkout_never_show_in_git_status() {
        let c = Checkout::new("beside");
        let place = hide_from_git(&c.top(), &c.lock(), &c.outside());
        assert_eq!(place, FilesPlace::Beside { top: c.top() });
        let folder = place.folder("shop");
        std::fs::create_dir_all(folder.join("personal/plans")).unwrap();
        std::fs::write(folder.join("personal/plans/p.md"), "plan").unwrap();
        std::fs::write(folder.join("notes.md"), "n").unwrap();
        std::fs::write(place.root().join("README.md"), "list").unwrap();
        assert_eq!(
            c.git(&["status", "--porcelain", "--untracked-files=all"]),
            ""
        );
        // The committed cloud files stay tracked.
        assert!(c.git(&["ls-files"]).contains(".agent-sync/cloud/hook.sh"));
        assert_eq!(place.shown("shop"), ".agent-sync/files/shop/");
        // Again: the line is there once.
        let before = c.exclude();
        assert_eq!(
            hide_from_git(&c.top(), &c.lock(), &c.outside()),
            FilesPlace::Beside { top: c.top() }
        );
        assert_eq!(c.exclude(), before);
        assert_eq!(
            before.lines().filter(|l| l.trim() == EXCLUDE_LINE).count(),
            1
        );
    }

    #[test]
    fn a_line_the_handover_wrote_is_not_written_again() {
        let c = Checkout::new("handover");
        let file = c.top().join(".git/info/exclude");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "*.log\n# agent-sync's handover\n/.agent-sync/\n").unwrap();
        hide_from_git(&c.top(), &c.lock(), &c.outside());
        assert_eq!(
            c.exclude(),
            "*.log\n# agent-sync's handover\n/.agent-sync/\n"
        );
    }

    #[test]
    fn when_git_would_not_ignore_them_the_files_go_outside_the_checkout() {
        // A `.gitignore` that brings the folder back: git would show the files.
        let c = Checkout::new("unignored");
        std::fs::write(
            c.top().join(".gitignore"),
            "!/.agent-sync/\n!/.agent-sync/**\n",
        )
        .unwrap();
        c.git(&["add", ".gitignore"]);
        c.git(&["commit", "-q", "-m", "unignore"]);
        let place = hide_from_git(&c.top(), &c.lock(), &c.outside());
        assert_eq!(place, FilesPlace::Outside { root: c.outside() });
        assert!(
            place
                .shown("shop")
                .starts_with(&*c.outside().to_string_lossy())
        );
        assert!(
            place
                .shown("shop")
                .ends_with(&format!("shop{}", std::path::MAIN_SEPARATOR))
        );

        // A file someone committed under the folder: writing beside it would change it.
        let c = Checkout::new("tracked");
        std::fs::create_dir_all(c.top().join(".agent-sync/files/shop")).unwrap();
        std::fs::write(c.top().join(".agent-sync/files/shop/a.md"), "a").unwrap();
        c.git(&["add", "-A"]);
        c.git(&["commit", "-q", "-m", "oops"]);
        assert_eq!(
            hide_from_git(&c.top(), &c.lock(), &c.outside()),
            FilesPlace::Outside { root: c.outside() }
        );

        // No repository at all.
        let dir = std::env::temp_dir().join(format!("as-cloud-nogit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let place = hide_from_git(&dir, &dir.join("l.lock"), &dir.join("out"));
        assert_eq!(
            place,
            FilesPlace::Outside {
                root: dir.join("out")
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
