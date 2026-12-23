//! Runs the `git` command with an environment this crate sets itself.
//!
//! Every call clears the `GIT_*` variables the caller passed in (a git hook sets `GIT_DIR`,
//! `GIT_INDEX_FILE` and others) and sets `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`,
//! `GIT_OBJECT_DIRECTORY` and `GIT_ALTERNATE_OBJECT_DIRECTORIES` to the values of the call, so a
//! checkpoint taken from inside a hook or a sandbox reads the repository it means to.
//! `GIT_OPTIONAL_LOCKS=0` keeps `git status` from rewriting the person's index.

use std::ffi::OsString;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The author and committer of the temporary commit, so a checkpoint works with no git config.
pub const AUTHOR_NAME: &str = "rondun";
/// The author's address. Not a real mailbox.
pub const AUTHOR_EMAIL: &str = "checkpoint@rondun.invalid";

/// A git call that failed.
#[derive(Debug)]
pub struct GitError {
    pub args: String,
    pub status: Option<i32>,
    pub stderr: String,
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            Some(code) => write!(f, "git {} exited {code}: {}", self.args, self.stderr.trim()),
            None => write!(f, "git {} could not run: {}", self.args, self.stderr.trim()),
        }
    }
}

impl std::error::Error for GitError {}

/// A repository on disk: its work tree, its own git folder (per worktree) and the common one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The top of the work tree.
    pub top: PathBuf,
    /// The git folder of this work tree (`.git`, or `.git/worktrees/<name>` for a worktree).
    pub git_dir: PathBuf,
    /// The folder that holds objects and refs, shared by every worktree.
    pub common_dir: PathBuf,
}

/// Where one call reads and writes. `Default` is the repository's own index and objects.
#[derive(Clone, Debug, Default)]
pub struct Env {
    /// A git folder other than the repository's (a temporary bare repository).
    pub git_dir: Option<PathBuf>,
    pub index: Option<PathBuf>,
    pub objects: Option<PathBuf>,
    pub alternates: Vec<PathBuf>,
    /// Extra variables, such as dates of the temporary commit.
    pub extra: Vec<(String, String)>,
}

/// A checkout's own git folder and the one all its worktrees share, from its `.git`: a folder, or
/// the file a worktree or a submodule has. Read from files, without starting git.
pub fn git_dirs(dot_git: &Path) -> Option<(PathBuf, PathBuf)> {
    if dot_git.is_dir() {
        return Some((dot_git.to_path_buf(), dot_git.to_path_buf()));
    }
    let text = std::fs::read_to_string(dot_git).ok()?;
    let git_dir = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let git_dir = dot_git.parent()?.join(git_dir);
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(common) => platform::canonical_path(&git_dir.join(common.trim())).ok()?,
        Err(_) => git_dir.clone(),
    };
    Some((git_dir, common))
}

impl Repo {
    /// The repository that holds `folder`, read from its files, without starting git: for a hook,
    /// which lives a few milliseconds. `None`: no folder up from there has a `.git` that git would
    /// open.
    pub fn at(folder: &Path) -> Option<Repo> {
        let top = folder.ancestors().find(|dir| dir.join(".git").exists())?;
        let (git_dir, common_dir) = git_dirs(&top.join(".git"))?;
        (git_dir.join("HEAD").exists() && common_dir.join("objects").is_dir()).then(|| Repo {
            top: top.to_path_buf(),
            git_dir,
            common_dir,
        })
    }

    /// Finds the repository that holds `folder`.
    pub fn discover(folder: &Path) -> Result<Repo, GitError> {
        let mut cmd = bare_command();
        cmd.arg("-C").arg(folder).args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ]);
        let out = run(cmd, "rev-parse --show-toplevel", None)?;
        let text = String::from_utf8_lossy(&out);
        let mut lines = text.lines();
        let mut next = || lines.next().map(PathBuf::from).unwrap_or_default();
        let (top, git_dir, common_dir) = (next(), next(), next());
        if top.as_os_str().is_empty() {
            return Err(GitError {
                args: "rev-parse".into(),
                status: None,
                stderr: format!("{} is not inside a git work tree", folder.display()),
            });
        }
        Ok(Repo {
            top,
            git_dir,
            common_dir,
        })
    }

    /// The repository's object folder.
    pub fn objects(&self) -> PathBuf {
        self.common_dir.join("objects")
    }

    /// A command with the environment set for this repository and `env`.
    pub fn command(&self, env: &Env) -> Command {
        let mut cmd = bare_command();
        cmd.current_dir(&self.top);
        let git_dir = env.git_dir.clone().unwrap_or_else(|| self.git_dir.clone());
        cmd.env("GIT_DIR", &git_dir);
        cmd.env("GIT_WORK_TREE", &self.top);
        cmd.env(
            "GIT_INDEX_FILE",
            env.index.clone().unwrap_or_else(|| git_dir.join("index")),
        );
        let objects = env.objects.clone().unwrap_or_else(|| match &env.git_dir {
            Some(other) => other.join("objects"),
            None => self.objects(),
        });
        cmd.env("GIT_OBJECT_DIRECTORY", objects);
        cmd.env(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            join_paths(&env.alternates),
        );
        for (k, v) in &env.extra {
            cmd.env(k, v);
        }
        cmd
    }

    /// Runs git and returns its standard output.
    pub fn git(&self, env: &Env, args: &[&str]) -> Result<Vec<u8>, GitError> {
        let mut cmd = self.command(env);
        cmd.args(args);
        run(cmd, &args.join(" "), None)
    }

    /// Runs git with `input` on its standard input.
    pub fn git_input(&self, env: &Env, args: &[&str], input: &[u8]) -> Result<Vec<u8>, GitError> {
        let mut cmd = self.command(env);
        cmd.args(args);
        run(cmd, &args.join(" "), Some(input))
    }

    /// Runs git and returns its output as trimmed text.
    pub fn text(&self, env: &Env, args: &[&str]) -> Result<String, GitError> {
        let out = self.git(env, args)?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// `HEAD`'s commit, or `None` in a repository with no commit yet.
    pub fn head(&self) -> Result<Option<String>, GitError> {
        match self.text(
            &Env::default(),
            &["rev-parse", "-q", "--verify", "HEAD^{commit}"],
        ) {
            Ok(sha) if !sha.is_empty() => Ok(Some(sha)),
            Ok(_) => Ok(None),
            Err(e) if e.status == Some(1) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The branch `HEAD` is on, or `None` when it is detached.
    pub fn branch(&self) -> Option<String> {
        self.text(&Env::default(), &["symbolic-ref", "-q", "--short", "HEAD"])
            .ok()
            .filter(|b| !b.is_empty())
    }

    /// The commits of every remote-tracking branch, without repeats.
    pub fn remote_tips(&self) -> Result<Vec<String>, GitError> {
        let text = self.text(
            &Env::default(),
            &["for-each-ref", "--format=%(objectname)", "refs/remotes"],
        )?;
        let mut tips: Vec<String> = text.lines().map(str::to_owned).collect();
        tips.sort();
        tips.dedup();
        Ok(tips)
    }

    /// The id of the empty tree in this repository's hash.
    pub fn empty_tree(&self, env: &Env) -> Result<String, GitError> {
        let out = self.git_input(env, &["hash-object", "-t", "tree", "-w", "--stdin"], b"")?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }
}

/// A `git` command with every `GIT_*` variable of the caller removed.
pub fn bare_command() -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&key);
        }
    }
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.env("LC_ALL", "C");
    cmd.stdin(Stdio::null());
    cmd
}

fn join_paths(paths: &[PathBuf]) -> OsString {
    // Git splits this variable on `:` (`;` on Windows), like PATH; std knows the separator.
    std::env::join_paths(paths).unwrap_or_default()
}

fn run(mut cmd: Command, what: &str, input: Option<&[u8]>) -> Result<Vec<u8>, GitError> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(|e| GitError {
        args: what.to_owned(),
        status: None,
        stderr: e.to_string(),
    })?;
    if let Some(input) = input
        && let Some(mut stdin) = child.stdin.take()
    {
        // A write error shows up as git's own failure below.
        let _ = stdin.write_all(input);
    }
    let out = child.wait_with_output().map_err(|e| GitError {
        args: what.to_owned(),
        status: None,
        stderr: e.to_string(),
    })?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(GitError {
            args: what.to_owned(),
            status: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}
