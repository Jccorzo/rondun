//! Putting a checkpoint's code back (plan 01, 3.7, "Continuing on the same machine").
//!
//! - The old session is gone: the code is already in the folder, so nothing is copied.
//!   [`drift`] says what changed in the folder since the checkpoint, such as a half-done edit
//!   from an agent that was stopped in the middle of one.
//! - The old session may still run: [`into_worktree`] makes a new git worktree from the
//!   checkpoint, with its changes uncommitted on top of the base commit. Build folders never
//!   travel: they aren't in the bundle.

use crate::capture::{CaptureError, Changed, Scratch, head_of};
use crate::git::{Env, Repo};
use std::path::Path;

/// What differs between the checkpoint and the folder now, from the checkpoint to the folder.
pub fn drift(folder: &Path, scratch: &Path, bundle: &Path) -> Result<Vec<Changed>, CaptureError> {
    let repo = Repo::discover(folder)?;
    let s = Scratch::new(&repo, scratch)?;
    let commit = s.unbundle(bundle)?;
    let now = s.tree_of_folder()?;
    let env = s.env();
    let then = format!("{commit}^{{tree}}");
    let out = repo.git(
        &env,
        &[
            "diff",
            "--name-status",
            "--no-renames",
            "-z",
            then.as_str(),
            now.as_str(),
        ],
    )?;
    let mut parts = out.split(|b| *b == 0).filter(|p| !p.is_empty());
    let mut changed = Vec::new();
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        changed.push(Changed {
            status: String::from_utf8_lossy(status).into_owned(),
            path: String::from_utf8_lossy(path).into_owned(),
            added: None,
            removed: None,
        });
    }
    Ok(changed)
}

/// Makes a worktree at `path` on a new branch `branch` from the checkpoint's base, with the
/// checkpoint's changes in it, uncommitted. The bundle's objects go into the repository, since
/// the worktree shares them.
pub fn into_worktree(
    folder: &Path,
    bundle: &Path,
    base: &str,
    path: &Path,
    branch: &str,
) -> Result<(), CaptureError> {
    let repo = Repo::discover(folder)?;
    let env = Env::default();
    let heads = repo.text(&env, &["bundle", "unbundle", &bundle.to_string_lossy()])?;
    let commit = head_of(&heads, bundle)?;
    let target = path.to_string_lossy();
    repo.git(
        &env,
        &["worktree", "add", "-q", "-b", branch, target.as_ref(), base],
    )?;
    let wt = Repo::discover(path)?;
    wt.git(&env, &["read-tree", "-u", "--reset", commit.as_str()])?;
    crate::endings::put_back(&wt, &commit)?;
    // The index back to the base: every change shows as not yet staged, new files as untracked.
    wt.git(&env, &["reset", "-q"])?;
    Ok(())
}

/// Puts a checkpoint from another machine into `folder` itself: a new branch `branch` at the
/// checkpoint's base, with its changes uncommitted on top, as [`into_worktree`] does in a new
/// folder. Only when the folder has no change of its own, so nothing is lost or mixed; else
/// `Err` says why, and nothing is written.
pub fn into_folder(folder: &Path, bundle: &Path, base: &str, branch: &str) -> Result<(), String> {
    let repo = Repo::discover(folder).map_err(|e| e.to_string())?;
    let env = Env::default();
    let status = repo
        .text(&env, &["status", "--porcelain", "--untracked-files=normal"])
        .map_err(|e| e.to_string())?;
    if !status.is_empty() {
        return Err("this folder has changes of its own; continue in a new worktree".into());
    }
    let heads = repo
        .text(&env, &["bundle", "unbundle", &bundle.to_string_lossy()])
        .map_err(|e| format!("{e} (fetch first: the saved work needs commits this clone lacks)"))?;
    let commit = head_of(&heads, bundle).map_err(|e| e.to_string())?;
    repo.git(&env, &["checkout", "-q", "-b", branch, base])
        .map_err(|e| e.to_string())?;
    repo.git(&env, &["read-tree", "-u", "--reset", commit.as_str()])
        .map_err(|e| e.to_string())?;
    crate::endings::put_back(&repo, &commit).map_err(|e| e.to_string())?;
    // The index back to the base: every change shows as not yet staged, new files as untracked.
    repo.git(&env, &["reset", "-q"])
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{Captured, capture};
    use crate::redact::Redactor;
    use crate::testutil::{TempDir, clone_with_work, fingerprint, git, write};

    #[test]
    fn a_worktree_gets_the_checkpoint_and_the_folder_stays() {
        let t = TempDir::new("restore");
        let work = clone_with_work(t.path());
        write(&work, "src/lib.rs", "pub fn a() { 1 }\n");
        write(&work, "src/new.rs", "new\n");
        write(&work, "target/debug/app", "old program\n");
        write(&work, ".gitignore", "target/\n");
        let bundle = t.path().join("b");
        let Captured::New { facts, .. } =
            capture(&work, &t.path().join("s"), &bundle, &Redactor::new(), None).unwrap()
        else {
            panic!()
        };
        // The agent goes on editing after the checkpoint and is stopped halfway.
        write(&work, "src/lib.rs", "pub fn a() { 1 + \n");
        let before = fingerprint(&work);
        let d = drift(&work, &t.path().join("s2"), &bundle).unwrap();
        assert_eq!(
            d,
            [Changed {
                status: "M".into(),
                path: "src/lib.rs".into(),
                added: None,
                removed: None,
            }]
        );
        assert_eq!(fingerprint(&work), before, "drift writes nothing");

        let wt = t.path().join("continue");
        into_worktree(
            &work,
            &bundle,
            facts.base.as_deref().unwrap(),
            &wt,
            "rondun/continue-1",
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(wt.join("src/lib.rs")).unwrap(),
            "pub fn a() { 1 }\n"
        );
        assert!(wt.join("src/new.rs").exists());
        assert!(!wt.join("target").exists(), "build folders don't travel");
        let status = git(&wt, &["status", "--short"]);
        assert!(
            status.lines().any(|l| l.trim() == "M src/lib.rs"),
            "{status}"
        );
        assert!(status.contains("?? src/new.rs"), "{status}");
        assert_eq!(
            std::fs::read_to_string(work.join("src/lib.rs")).unwrap(),
            "pub fn a() { 1 + \n",
            "the old folder is left as it was"
        );
    }

    #[test]
    fn another_clone_gets_the_checkpoint_in_its_own_folder_only_when_clean() {
        let t = TempDir::new("restore-here");
        let work = clone_with_work(t.path());
        write(&work, "src/lib.rs", "pub fn a() { 2 }\n");
        write(&work, "src/new.rs", "new\n");
        let bundle = t.path().join("b");
        let Captured::New { facts, .. } =
            capture(&work, &t.path().join("s"), &bundle, &Redactor::new(), None).unwrap()
        else {
            panic!()
        };
        let base = facts.base.clone().unwrap();
        // Another clone of the same origin.
        let other = t.path().join("other");
        let origin = git(&work, &["remote", "get-url", "origin"]);
        git(
            t.path(),
            &["clone", "-q", origin.trim(), other.to_str().unwrap()],
        );
        write(&other, "mine.txt", "x\n");
        let refused = into_folder(&other, &bundle, &base, "rondun/continue-1").unwrap_err();
        assert!(refused.contains("changes of its own"), "{refused}");
        std::fs::remove_file(other.join("mine.txt")).unwrap();
        into_folder(&other, &bundle, &base, "rondun/continue-1").unwrap();
        assert_eq!(
            std::fs::read_to_string(other.join("src/lib.rs")).unwrap(),
            "pub fn a() { 2 }\n"
        );
        assert!(other.join("src/new.rs").exists());
        assert!(
            other.join("src/local.rs").exists(),
            "the unpushed commit came too"
        );
        assert_eq!(
            git(&other, &["branch", "--show-current"]).trim(),
            "rondun/continue-1"
        );
        let status = git(&other, &["status", "--short"]);
        assert!(status.contains("?? src/new.rs"), "{status}");
    }

    /// Git for Windows sets `core.autocrlf=true`: a file saved with LF would come back with CRLF,
    /// and one saved with CRLF is stored with LF. The restored files are the saved bytes.
    #[test]
    fn restored_files_keep_their_saved_line_endings() {
        let t = TempDir::new("restore-eol");
        let work = clone_with_work(t.path());
        git(&work, &["config", "core.autocrlf", "true"]);
        let lf = "pub fn lf() {}\nfn b() {}\n";
        let crlf = "pub fn a() { 3 }\r\nfn c() {}\r\n";
        write(&work, "src/lf.rs", lf);
        write(&work, "src/lib.rs", crlf);
        let bundle = t.path().join("b");
        let Captured::New { facts, .. } =
            capture(&work, &t.path().join("s"), &bundle, &Redactor::new(), None).unwrap()
        else {
            panic!()
        };
        let base = facts.base.clone().unwrap();
        let wt = t.path().join("continue");
        into_worktree(&work, &bundle, &base, &wt, "rondun/continue-1").unwrap();
        // The blobs are what git stores: LF, so they compare well with the base.
        let stored = git(
            &work,
            &["cat-file", "-p", &format!("{}:src/lib.rs", facts.commit)],
        );
        assert!(!stored.contains('\r'), "{stored:?}");

        assert_eq!(std::fs::read_to_string(wt.join("src/lf.rs")).unwrap(), lf);
        assert_eq!(
            std::fs::read_to_string(wt.join("src/lib.rs")).unwrap(),
            crlf
        );
        let status = git(&wt, &["status", "--short"]);
        assert!(
            status.lines().any(|l| l.trim() == "M src/lib.rs"),
            "{status}"
        );
        assert!(status.contains("?? src/lf.rs"), "{status}");

        // A clone whose git reads CRLF as other content gets git's own checkout of the blob,
        // so it sees no more changed than the change itself.
        let other = t.path().join("other");
        let origin = git(&work, &["remote", "get-url", "origin"]);
        git(
            t.path(),
            &["clone", "-q", origin.trim(), other.to_str().unwrap()],
        );
        git(&other, &["config", "core.autocrlf", "false"]);
        into_folder(&other, &bundle, &base, "rondun/continue-1").unwrap();
        assert_eq!(
            std::fs::read_to_string(other.join("src/lib.rs")).unwrap(),
            "pub fn a() { 3 }\nfn c() {}\n"
        );
        assert_eq!(
            std::fs::read_to_string(other.join("src/lf.rs")).unwrap(),
            lf
        );
    }
}
