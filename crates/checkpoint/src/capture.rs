//! Capturing the code: a git bundle of everything not on the remote (plan 01, section 6).
//!
//! The person's index, objects and refs are never written. The capture copies the index into a
//! scratch folder, points git's object folder there too (with the repository's objects as an
//! alternate), runs `git add -A`, makes a commit with its own author, and bundles it from a
//! scratch bare repository, without what the remote already has. Git-ignored files never enter;
//! secret files, build folders and very large files are taken out again and listed.

use crate::git::{AUTHOR_EMAIL, AUTHOR_NAME, Env, GitError, Repo};
use crate::redact::{Redactor, always_left_out};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The ref the bundle carries.
pub const BUNDLE_REF: &str = "refs/rondun/checkpoint";
/// The bundle's file name in a checkpoint folder.
pub const BUNDLE_FILE: &str = "code.bundle";
/// The largest bundle that is uploaded (plan 01, section 6: an estimate). Bigger ones stay here.
pub const CODE_LIMIT: u64 = 20 * 1024 * 1024;
/// A changed file bigger than this is left out.
pub const FILE_LIMIT: u64 = 8 * 1024 * 1024;
/// Files up to this size are searched for secrets; bigger text files are left out unread.
pub const SCAN_LIMIT: u64 = 2 * 1024 * 1024;

/// Folders whose content never travels: build output and installed packages.
pub const BUILD_FOLDERS: &[&str] = &[
    "target",
    "node_modules",
    ".next",
    ".nuxt",
    "__pycache__",
    ".venv",
    "venv",
    ".gradle",
    ".terraform",
    ".pytest_cache",
    ".mypy_cache",
    ".turbo",
    ".parcel-cache",
    "DerivedData",
];

/// One changed path, from the base commit to the captured tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changed {
    /// Git's letter: `A` added, `M` modified, `D` deleted, `T` type changed.
    pub status: String,
    pub path: String,
    /// Lines added, as `git diff --numstat` counts them. `None` for a binary file, and in facts
    /// saved before the counts were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    /// Lines removed; `None` as for [`Changed::added`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
}

/// A path that was left out of the code, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    pub path: String,
    pub why: String,
}

/// What the code part of a checkpoint holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeFacts {
    /// `HEAD` when captured; `None` in a repository with no commit yet.
    pub base: Option<String>,
    pub branch: Option<String>,
    /// The captured tree: what the folder held, less what was left out.
    pub tree: String,
    /// The temporary commit on top of `base`, which the bundle carries.
    pub commit: String,
    /// Commits the bundle leaves out, because the target repository has them (remote branches,
    /// or the base when there is no remote).
    pub prerequisites: Vec<String>,
    /// Commits on `HEAD` that no remote branch has, newest first, as `sha subject`.
    pub unpushed: Vec<String>,
    pub changed: Vec<Changed>,
    pub left_out: Vec<LeftOut>,
    pub bundle_bytes: u64,
    pub bundle_sha256: String,
    /// The bundle is bigger than [`CODE_LIMIT`]: it stays on this machine.
    pub over_limit: bool,
}

impl CodeFacts {
    /// Whether `other` holds the same code: same base and same tree.
    pub fn same_code(&self, other: &CodeFacts) -> bool {
        self.base == other.base && self.tree == other.tree
    }
}

/// A capture's result.
#[derive(Debug)]
pub enum Captured {
    /// New code, with the bundle written at this path.
    New { facts: CodeFacts, bundle: PathBuf },
    /// The same code as the previous checkpoint: point to its bundle.
    Unchanged { facts: CodeFacts },
}

impl Captured {
    pub fn facts(&self) -> &CodeFacts {
        match self {
            Captured::New { facts, .. } | Captured::Unchanged { facts } => facts,
        }
    }
}

/// A capture failed.
#[derive(Debug)]
pub enum CaptureError {
    Git(GitError),
    Io(std::io::Error),
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CaptureError::Git(e) => write!(f, "{e}"),
            CaptureError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CaptureError {}

impl From<GitError> for CaptureError {
    fn from(e: GitError) -> Self {
        CaptureError::Git(e)
    }
}

impl From<std::io::Error> for CaptureError {
    fn from(e: std::io::Error) -> Self {
        CaptureError::Io(e)
    }
}

/// A scratch place for git: its own index and objects, with the repository's objects behind
/// them. Removed when dropped.
pub struct Scratch {
    dir: PathBuf,
    repo: Repo,
}

impl Scratch {
    /// Makes `dir` (emptied first) a scratch place for `repo`.
    pub fn new(repo: &Repo, dir: &Path) -> std::io::Result<Scratch> {
        if dir.exists() {
            platform::remove_tree(dir)?;
        }
        std::fs::create_dir_all(dir.join("objects"))?;
        Ok(Scratch {
            dir: dir.to_path_buf(),
            repo: repo.clone(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The environment that writes only here.
    pub fn env(&self) -> Env {
        Env {
            git_dir: None,
            index: Some(self.dir.join("index")),
            objects: Some(self.dir.join("objects")),
            alternates: vec![self.repo.objects()],
            extra: vec![("GIT_LITERAL_PATHSPECS".into(), "1".into())],
        }
    }

    /// The tree of the folder as it is now (`git add -A` into a copy of the index).
    pub fn tree_of_folder(&self) -> Result<String, CaptureError> {
        let index = self.repo.git_dir.join("index");
        if index.exists() {
            std::fs::copy(&index, self.dir.join("index"))?;
        }
        let env = self.env();
        self.repo.git(&env, &["add", "-A"])?;
        Ok(self.repo.text(&env, &["write-tree"])?)
    }

    /// Reads a bundle's objects into this scratch place and returns the commit it carries.
    pub fn unbundle(&self, bundle: &Path) -> Result<String, CaptureError> {
        let env = self.env();
        let path = bundle.to_string_lossy();
        let out = self.repo.text(&env, &["bundle", "unbundle", &path])?;
        head_of(&out, bundle)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = platform::remove_tree(&self.dir);
    }
}

pub(crate) fn head_of(list_heads: &str, bundle: &Path) -> Result<String, CaptureError> {
    list_heads
        .lines()
        .find_map(|l| {
            let (sha, name) = l.split_once(' ')?;
            (name == BUNDLE_REF).then(|| sha.to_owned())
        })
        .ok_or_else(|| {
            CaptureError::Io(std::io::Error::other(format!(
                "{} has no {BUNDLE_REF}",
                bundle.display()
            )))
        })
}

/// Captures the code of the repository at `folder`.
///
/// `scratch` is a folder this call may empty and use; `out` is where the bundle is written.
/// When `previous` holds the same code, nothing is bundled.
pub fn capture(
    folder: &Path,
    scratch: &Path,
    out: &Path,
    redactor: &Redactor,
    previous: Option<&CodeFacts>,
) -> Result<Captured, CaptureError> {
    let repo = Repo::discover(folder)?;
    let s = Scratch::new(&repo, scratch)?;
    let env = s.env();
    let base = repo.head()?;
    let branch = repo.branch();
    s.tree_of_folder()?;
    let empty = repo.empty_tree(&env)?;
    let from = base.clone().unwrap_or_else(|| empty.clone());

    let mut changed = diff(&repo, &env, &from)?;
    let left_out = leave_out(&repo, &env, base.as_deref(), &changed, redactor)?;
    if !left_out.is_empty() {
        changed = diff(&repo, &env, &from)?;
    }
    let tree = repo.text(&env, &["write-tree"])?;

    let tips = repo.remote_tips()?;
    let unpushed = match &base {
        Some(b) => {
            let mut args = vec!["log", "--format=%h %s", "--max-count=50", b.as_str()];
            let negs: Vec<String> = tips.iter().map(|t| format!("^{t}")).collect();
            args.extend(negs.iter().map(String::as_str));
            repo.text(&Env::default(), &args)?
                .lines()
                .map(str::to_owned)
                .collect()
        }
        None => Vec::new(),
    };

    let mut facts = CodeFacts {
        base: base.clone(),
        branch,
        tree: tree.clone(),
        commit: String::new(),
        prerequisites: Vec::new(),
        unpushed,
        changed,
        left_out,
        bundle_bytes: 0,
        bundle_sha256: String::new(),
        over_limit: false,
    };
    if let Some(prev) = previous
        && prev.same_code(&facts)
    {
        facts.commit = prev.commit.clone();
        facts.prerequisites = prev.prerequisites.clone();
        facts.bundle_bytes = prev.bundle_bytes;
        facts.bundle_sha256 = prev.bundle_sha256.clone();
        facts.over_limit = prev.over_limit;
        return Ok(Captured::Unchanged { facts });
    }

    // The temporary commit. Its own author, so it works with no git config.
    let mut commit_env = env.clone();
    for (k, v) in [
        ("GIT_AUTHOR_NAME", AUTHOR_NAME),
        ("GIT_AUTHOR_EMAIL", AUTHOR_EMAIL),
        ("GIT_COMMITTER_NAME", AUTHOR_NAME),
        ("GIT_COMMITTER_EMAIL", AUTHOR_EMAIL),
    ] {
        commit_env.extra.push((k.into(), v.into()));
    }
    // The message lists how each changed file's saved bytes come from its blob, so a restore
    // writes them back as they were (`crate::endings`). On standard input: the list can be
    // longer than a command line.
    let kept: Vec<&str> = facts
        .changed
        .iter()
        .filter(|c| c.status != "D")
        .map(|c| c.path.as_str())
        .collect();
    let message = format!(
        "rondun checkpoint\n\n{}",
        crate::endings::lines(&repo, &env, &kept)?
    );
    let mut args = vec!["commit-tree", tree.as_str(), "-F", "-"];
    if let Some(b) = &base {
        args.extend(["-p", b.as_str()]);
    }
    let commit =
        String::from_utf8_lossy(&repo.git_input(&commit_env, &args, message.as_bytes())?)
            .trim()
            .to_owned();

    // A scratch bare repository holds the one ref the bundle needs, so the person's refs don't
    // change.
    let bare = s.dir().join("bundle.git");
    std::fs::create_dir_all(bare.join("objects/info"))?;
    std::fs::create_dir_all(bare.join("refs"))?;
    std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n")?;
    let object_format = repo
        .text(&Env::default(), &["rev-parse", "--show-object-format"])
        .unwrap_or_else(|_| "sha1".into());
    let config = if object_format == "sha1" {
        "[core]\n\trepositoryformatversion = 0\n\tbare = true\n".to_owned()
    } else {
        format!(
            "[core]\n\trepositoryformatversion = 1\n\tbare = true\n[extensions]\n\tobjectformat = {object_format}\n"
        )
    };
    std::fs::write(bare.join("config"), config)?;
    let bare_env = Env {
        git_dir: Some(bare.clone()),
        index: Some(s.dir().join("bundle.index")),
        objects: Some(s.dir().join("objects")),
        alternates: vec![repo.objects()],
        extra: Vec::new(),
    };
    repo.git(&bare_env, &["update-ref", BUNDLE_REF, &commit])?;
    let prerequisites = if !tips.is_empty() {
        tips
    } else {
        base.iter().cloned().collect()
    };
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let out_text = out.to_string_lossy().into_owned();
    let mut bundle_args = vec!["bundle", "create", "-q", out_text.as_str(), BUNDLE_REF];
    let negs: Vec<String> = prerequisites.iter().map(|t| format!("^{t}")).collect();
    bundle_args.extend(negs.iter().map(String::as_str));
    repo.git(&bare_env, &bundle_args)?;

    let (bytes, sha) = file_sha256(out)?;
    facts.commit = commit;
    facts.prerequisites = prerequisites;
    facts.bundle_bytes = bytes;
    facts.bundle_sha256 = sha;
    facts.over_limit = bytes > CODE_LIMIT;
    Ok(Captured::New {
        facts,
        bundle: out.to_path_buf(),
    })
}

/// The changes from `from` to the scratch index, renames shown as delete and add, each with its
/// lines added and removed when git counts them.
fn diff(repo: &Repo, env: &Env, from: &str) -> Result<Vec<Changed>, GitError> {
    let args = |what: &'static str| ["diff", "--cached", what, "--no-renames", "-z", from];
    let out = repo.git(env, &args("--name-status"))?;
    // The counts are a help, not the checkpoint: when git can't give them, the files are kept
    // without counts.
    let counted = repo.git(env, &args("--numstat")).unwrap_or_default();
    let counts = numstat(&counted);
    let mut parts = out.split(|b| *b == 0).filter(|p| !p.is_empty());
    let mut changed = Vec::new();
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        let (added, removed) = counts.get(path).copied().unwrap_or((None, None));
        changed.push(Changed {
            status: String::from_utf8_lossy(status).into_owned(),
            path: String::from_utf8_lossy(path).into_owned(),
            added,
            removed,
        });
    }
    Ok(changed)
}

/// Reads `git diff --numstat --no-renames -z`: `added<TAB>removed<TAB>path<NUL>` per file, by
/// the path's own bytes, so a name that is not UTF-8 still finds its counts. A binary file has
/// `-` for both and gets none.
fn numstat(out: &[u8]) -> std::collections::HashMap<&[u8], (Option<u32>, Option<u32>)> {
    let number = |b: &[u8]| std::str::from_utf8(b).ok()?.parse::<u32>().ok();
    out.split(|b| *b == 0)
        .filter_map(|entry| {
            let mut fields = entry.splitn(3, |b| *b == b'\t');
            let (added, removed, path) = (fields.next()?, fields.next()?, fields.next()?);
            (!path.is_empty()).then(|| (path, (number(added), number(removed))))
        })
        .collect()
}

/// The build folder a path is in, if any.
fn build_folder(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    let last = parts.len().saturating_sub(1);
    parts[..last]
        .iter()
        .position(|p| BUILD_FOLDERS.contains(p))
        .map(|i| format!("{}/", parts[..=i].join("/")))
}

/// Takes secret files, build folders and very large files out of the scratch index and lists
/// them. Code is never changed: a file is in whole or out whole.
fn leave_out(
    repo: &Repo,
    env: &Env,
    base: Option<&str>,
    changed: &[Changed],
    redactor: &Redactor,
) -> Result<Vec<LeftOut>, CaptureError> {
    let mut out: Vec<LeftOut> = Vec::new();
    let mut remove: Vec<String> = Vec::new();
    let mut build: std::collections::BTreeMap<String, usize> = Default::default();
    let mut to_read: Vec<&str> = Vec::new();
    for c in changed.iter().filter(|c| c.status != "D") {
        if let Some(folder) = build_folder(&c.path) {
            *build.entry(folder).or_default() += 1;
            remove.push(c.path.clone());
        } else if let Some(why) = always_left_out(&c.path) {
            out.push(LeftOut {
                path: c.path.clone(),
                why: why.to_owned(),
            });
            remove.push(c.path.clone());
        } else {
            to_read.push(&c.path);
        }
    }
    for (folder, n) in build {
        out.push(LeftOut {
            path: folder,
            why: format!("build folder ({n} changed files)"),
        });
    }

    // Sizes first, then the content of the ones small enough to search.
    let names: String = to_read.iter().map(|p| format!(":{p}\n")).collect();
    let checks = repo.git_input(env, &["cat-file", "--batch-check"], names.as_bytes())?;
    let checks = String::from_utf8_lossy(&checks);
    let mut small: Vec<&str> = Vec::new();
    for (path, line) in to_read.iter().zip(checks.lines()) {
        let size: u64 = line
            .rsplit(' ')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if line.ends_with("missing") {
            continue;
        }
        if size > FILE_LIMIT {
            out.push(LeftOut {
                path: (*path).to_owned(),
                why: format!("too large ({} MiB)", size / (1024 * 1024)),
            });
            remove.push((*path).to_owned());
        } else if size <= SCAN_LIMIT {
            small.push(path);
        }
    }
    if !small.is_empty() {
        let names: String = small.iter().map(|p| format!(":{p}\n")).collect();
        let data = repo.git_input(env, &["cat-file", "--batch"], names.as_bytes())?;
        let mut cursor = std::io::Cursor::new(data);
        for path in small {
            let mut header = Vec::new();
            read_line(&mut cursor, &mut header)?;
            let header = String::from_utf8_lossy(&header);
            let size: usize = header
                .trim_end()
                .rsplit(' ')
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if header.trim_end().ends_with("missing") {
                continue;
            }
            let mut content = vec![0u8; size + 1];
            cursor.read_exact(&mut content)?;
            content.pop();
            let head = &content[..content.len().min(8000)];
            if head.contains(&0) {
                continue;
            }
            if let Some(kind) = redactor.holds_secret(&String::from_utf8_lossy(&content)) {
                out.push(LeftOut {
                    path: path.to_owned(),
                    why: format!("holds a {kind}"),
                });
                remove.push(path.to_owned());
            }
        }
    }

    if !remove.is_empty() {
        let list: Vec<u8> = remove
            .iter()
            .flat_map(|p| p.bytes().chain(std::iter::once(0)))
            .collect();
        match base {
            // Back to the base's version, or out of the index if the base doesn't have it.
            Some(b) => repo.git_input(
                env,
                &[
                    "reset",
                    "-q",
                    b,
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                &list,
            )?,
            None => repo.git_input(
                env,
                &[
                    "rm",
                    "--cached",
                    "-q",
                    "--ignore-unmatch",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                &list,
            )?,
        };
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn read_line(r: &mut impl Read, out: &mut Vec<u8>) -> std::io::Result<()> {
    let mut b = [0u8; 1];
    loop {
        if r.read(&mut b)? == 0 || b[0] == b'\n' {
            return Ok(());
        }
        out.push(b[0]);
    }
}

/// A file's size and SHA-256, in hexadecimal.
pub fn file_sha256(path: &Path) -> std::io::Result<(u64, String)> {
    use sha2::Digest;
    let mut f = std::fs::File::open(path)?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut n = 0u64;
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        h.update(&buf[..k]);
        n += k as u64;
    }
    Ok((n, hex(&h.finalize())))
}

/// Lower-case hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact::fake;
    use crate::testutil::{TempDir, clone_with_work, fingerprint, git, write};

    fn setup(root: &Path) -> PathBuf {
        let work = clone_with_work(root);
        write(&work, "README.md", "hello\nstaged\n");
        git(&work, &["add", "README.md"]);
        write(&work, "src/lib.rs", "pub fn a() { /* unstaged */ }\n");
        write(&work, "src/new.rs", "pub fn new() {}\n");
        write(&work, ".gitignore", ".env\n");
        write(&work, ".env", "TOKEN=abcdefghij\n");
        work
    }

    #[test]
    fn capture_leaves_the_persons_repository_as_it_was_and_restores_elsewhere() {
        let t = TempDir::new("capture");
        let work = setup(t.path());
        let before = fingerprint(&work);
        let bundle = t.path().join("out/code.bundle");
        let got = capture(
            &work,
            &t.path().join("scratch"),
            &bundle,
            &Redactor::new(),
            None,
        )
        .unwrap();
        assert_eq!(
            fingerprint(&work),
            before,
            "status, objects and refs unchanged"
        );
        assert!(!t.path().join("scratch").exists(), "scratch removed");
        let Captured::New { facts, bundle } = got else {
            panic!("new code")
        };
        let paths: Vec<&str> = facts.changed.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(
            paths,
            [".gitignore", "README.md", "src/lib.rs", "src/new.rs"],
            "ignored .env is not there"
        );
        assert_eq!(facts.unpushed.len(), 1);
        assert!(facts.unpushed[0].ends_with("unpushed"));

        // Restore into another clone of the origin: unpushed commit, edits and new file arrive.
        let other = t.path().join("other");
        git(
            t.path(),
            &[
                "clone",
                "-q",
                t.path().join("origin").to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        let heads = git(&other, &["bundle", "unbundle", bundle.to_str().unwrap()]);
        let commit = heads.split(' ').next().unwrap();
        assert_eq!(commit, facts.commit);
        git(&other, &["read-tree", "-u", "--reset", commit]);
        assert_eq!(
            std::fs::read_to_string(other.join("src/lib.rs")).unwrap(),
            "pub fn a() { /* unstaged */ }\n"
        );
        assert!(other.join("src/new.rs").exists());
        assert!(other.join("src/local.rs").exists());
        assert!(!other.join(".env").exists());
    }

    #[test]
    fn unchanged_code_points_to_the_previous_bundle() {
        let t = TempDir::new("unchanged");
        let work = setup(t.path());
        let r = Redactor::new();
        let first = capture(&work, &t.path().join("s"), &t.path().join("1"), &r, None).unwrap();
        let second = capture(
            &work,
            &t.path().join("s"),
            &t.path().join("2"),
            &r,
            Some(first.facts()),
        )
        .unwrap();
        assert!(matches!(second, Captured::Unchanged { .. }));
        assert!(!t.path().join("2").exists());
        write(&work, "src/new.rs", "pub fn new() { 1; }\n");
        let third = capture(
            &work,
            &t.path().join("s"),
            &t.path().join("3"),
            &r,
            Some(first.facts()),
        )
        .unwrap();
        assert!(matches!(third, Captured::New { .. }));
    }

    #[test]
    fn secret_files_and_build_folders_stay_behind_and_are_listed() {
        let t = TempDir::new("secrets");
        let work = clone_with_work(t.path());
        let (_, token) = &fake::secrets()[0];
        write(&work, "config/deploy.yaml", &format!("token: {token}\n"));
        write(&work, "src/lib.rs", "pub fn a() { 2 }\n");
        write(&work, ".env.local", "KEY=1\n");
        write(&work, "node_modules/x/index.js", "x\n");
        write(&work, "certs/dev.pem", "not really\n");
        let got = capture(
            &work,
            &t.path().join("s"),
            &t.path().join("b"),
            &Redactor::new(),
            None,
        )
        .unwrap();
        let facts = got.facts();
        let out: Vec<(&str, &str)> = facts
            .left_out
            .iter()
            .map(|l| (l.path.as_str(), l.why.as_str()))
            .collect();
        assert_eq!(
            out,
            [
                (".env.local", "environment file"),
                ("certs/dev.pem", "key file"),
                ("config/deploy.yaml", "holds a GitHub token"),
                ("node_modules/", "build folder (1 changed files)"),
            ]
        );
        let paths: Vec<&str> = facts.changed.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["src/lib.rs"]);
        // The bundle itself holds no trace of the token.
        let bytes = std::fs::read(t.path().join("b")).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(token.as_str()));
    }

    #[test]
    fn a_repository_with_no_commit_and_no_remote_is_captured() {
        let t = TempDir::new("fresh");
        let work = t.path().join("w");
        std::fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q"]);
        write(&work, "a.txt", "a\n");
        let got = capture(
            &work,
            &t.path().join("s"),
            &t.path().join("b"),
            &Redactor::new(),
            None,
        )
        .unwrap();
        assert_eq!(got.facts().base, None);
        assert_eq!(got.facts().changed.len(), 1);
        assert!(got.facts().prerequisites.is_empty());
    }

    #[test]
    fn each_changed_file_has_its_lines_added_and_removed() {
        let t = TempDir::new("counts");
        let work = clone_with_work(t.path());
        // src/lib.rs had one line: now three, the first one changed.
        write(
            &work,
            "src/lib.rs",
            "pub fn a() { 1 }\npub fn b() {}\npub fn c() {}\n",
        );
        write(&work, "docs/a note.md", "one\ntwo\n");
        std::fs::remove_file(work.join("README.md")).unwrap();
        std::fs::write(work.join("logo.png"), [0u8, 159, 146, 150, 0, 1, 2]).unwrap();
        let got = capture(
            &work,
            &t.path().join("s"),
            &t.path().join("b"),
            &Redactor::new(),
            None,
        )
        .unwrap();
        let counts: Vec<(&str, &str, Option<u32>, Option<u32>)> = got
            .facts()
            .changed
            .iter()
            .map(|c| (c.status.as_str(), c.path.as_str(), c.added, c.removed))
            .collect();
        assert_eq!(
            counts,
            [
                ("D", "README.md", Some(0), Some(1)),
                ("A", "docs/a note.md", Some(2), Some(0)),
                ("A", "logo.png", None, None),
                ("M", "src/lib.rs", Some(3), Some(1)),
            ]
        );
    }

    #[test]
    fn counts_are_found_by_the_paths_own_bytes() {
        // A name that is not UTF-8 (possible on Linux) and a name with a tab keep their counts;
        // a binary file has none.
        let out = b"3\t1\tsrc/caf\xe9.rs\x002\t0\ta\tb.txt\x00-\t-\tlogo.png\x00";
        let n = numstat(out);
        assert_eq!(n.get(&b"src/caf\xe9.rs"[..]), Some(&(Some(3), Some(1))));
        assert_eq!(n.get(&b"a\tb.txt"[..]), Some(&(Some(2), Some(0))));
        assert_eq!(n.get(&b"logo.png"[..]), Some(&(None, None)));
        assert!(numstat(b"").is_empty());
        assert!(numstat(b"nonsense").is_empty());
    }

    #[test]
    fn facts_saved_before_the_counts_still_read() {
        let old = r#"{"status":"M","path":"src/lib.rs"}"#;
        let c: Changed = serde_json::from_str(old).unwrap();
        assert_eq!((c.added, c.removed), (None, None));
        // And a file without counts is written as before.
        assert_eq!(serde_json::to_string(&c).unwrap(), old);
    }

    #[test]
    fn a_folder_that_is_not_a_repository_has_no_checkpoint() {
        let t = TempDir::new("plain");
        let folder = t.path().join("plain");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "a\n").unwrap();
        let got = capture(
            &folder,
            &t.path().join("s"),
            &t.path().join("b"),
            &Redactor::new(),
            None,
        );
        assert!(matches!(got, Err(CaptureError::Git(_))), "{got:?}");
        assert!(!t.path().join("b").exists());
    }

    #[test]
    fn git_variables_of_a_hook_do_not_mislead_the_capture() {
        // Inside a git hook, git sets GIT_DIR and GIT_INDEX_FILE for the hook's repository. The
        // capture clears them, so another repository's values change nothing.
        let t = TempDir::new("hookenv");
        let work = setup(t.path());
        let decoy = t.path().join("decoy");
        std::fs::create_dir_all(&decoy).unwrap();
        git(&decoy, &["init", "-q"]);
        let me = std::env::current_exe().unwrap();
        // Run this same test binary's capture through a child with the variables set.
        let out = std::process::Command::new(me)
            .args(["--exact", "capture::tests::child_capture", "--nocapture"])
            .env("CHILD_CAPTURE_WORK", &work)
            .env("CHILD_CAPTURE_OUT", t.path().join("b"))
            .env("GIT_DIR", decoy.join(".git"))
            .env("GIT_INDEX_FILE", decoy.join(".git/index"))
            .env("GIT_WORK_TREE", &decoy)
            .env("GIT_OBJECT_DIRECTORY", decoy.join(".git/objects"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(t.path().join("b").exists());
    }

    #[test]
    fn child_capture() {
        let (Ok(work), Ok(out)) = (
            std::env::var("CHILD_CAPTURE_WORK"),
            std::env::var("CHILD_CAPTURE_OUT"),
        ) else {
            return;
        };
        let got = capture(
            Path::new(&work),
            &PathBuf::from(&out).with_extension("scratch"),
            Path::new(&out),
            &Redactor::new(),
            None,
        )
        .unwrap();
        assert_eq!(got.facts().changed.len(), 4);
    }
}
