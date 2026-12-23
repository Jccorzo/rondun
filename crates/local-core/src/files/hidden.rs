//! Whether git ignores the project files rondun keeps beside a checkout (`.rondun/files/`).
//!
//! These files are private: nothing is written there while git could pick it up. [`of`] is the one
//! answer, for the hooks, the core and a sandbox. It is asked right before each write, so it has to
//! be cheap: git's "hidden" is kept in one file per checkout, with the size, the time and the
//! number of the files it rests on, and holds while those are the same. The other answers are never
//! taken from there.
//!
//! ```text
//! (nothing kept) ── git hides them ──▶ Hidden ── git shows them ──▶ Seen { told: false }
//!                                        ▲                          the person │  ▲ git shows them
//!                                        │                            is told  ▼  │ for another reason
//!                                        └───── git hides them ───── Seen { told: true }
//! ```
//!
//! Each reason has a remedy of its own, so the person is told once of each. Git can track files
//! that a `.gitignore` brought back too: "tracked" is said first, as those are already on their way
//! to be pushed.
//!
//! What "hidden" rests on: `info/exclude` in the folder all worktrees share (a line goes missing),
//! every `.gitignore` from the repository's top down to the checkout (`!/.rondun/` wins over
//! `info/exclude`), and the worktree's own index (`git add -f`, or a commit that brings such
//! files). A `.gitignore` inside `.rondun/` and the global excludes file can't bring back a folder
//! that `info/exclude` leaves out. A change that keeps the size, the time and the number of a file
//! isn't seen; git writes its index as a new file each time, so its number changes too.

use super::cloud::{EXCLUDE_LINE, FILES_DIR, files_dir};
use super::mirror::STATE_DIR;
use super::scan::mtime_ns;
use checkpoint::git::{Env, Repo};
use platform::{FileLock, Folders};
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long to wait for another process that asks git, or changes `info/exclude`.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// Git's answer about one checkout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hidden {
    Yes,
    /// Git would pick the files up.
    No(Because),
    /// Git didn't say: no repository here, no git, or git failed. Nothing may be written.
    Unknown,
}

/// Why git sees the files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Because {
    /// A `.gitignore` brings `.rondun/` back.
    NotIgnored,
    /// Git tracks files in there.
    Tracked,
}

/// What is kept for a checkout.
#[derive(Debug, Serialize, Deserialize)]
struct Kept {
    checkout: PathBuf,
    #[serde(flatten)]
    state: State,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum State {
    Hidden {
        rests_on: Vec<Stamp>,
    },
    /// Git sees files rondun put there while they were hidden. Kept only to tell the person once.
    Seen {
        because: Because,
        told: bool,
    },
}

/// One file the answer rests on, as it was.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    path: PathBuf,
    was: Was,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Was {
    /// Not there: a file that appears later is a change.
    Missing,
    File {
        size: u64,
        mtime_ns: i64,
        /// Where the system has one ([`platform::file_number`]).
        number: Option<u64>,
    },
}

/// Whether git ignores `<checkout>/.rondun/files/` now, so files may be written there. Asks git
/// only when nothing is kept or something changed, after giving `info/exclude` its line.
///
/// Ask right before writing. Between the answer and the write a small gap stays: a `git add -f` or
/// a new `.gitignore` in that moment is seen at the next write.
pub fn of(folders: &Folders, checkout: &Path) -> Hidden {
    let Some(repo) = Repo::at(checkout) else {
        return Hidden::Unknown;
    };
    let files = Files::of(folders, checkout);
    if files.still_hidden(&repo, checkout) {
        return Hidden::Yes;
    }
    // One process at a time asks and keeps, so an older answer never replaces a newer one.
    let Ok(_lock) = FileLock::acquire(&files.lock, LOCK_WAIT) else {
        return Hidden::Unknown;
    };
    if files.still_hidden(&repo, checkout) {
        return Hidden::Yes;
    }
    let Some(prefix) = prefix(&repo, checkout) else {
        return Hidden::Unknown;
    };
    let exclude = repo.common_dir.join("info").join("exclude");
    if add_exclude_line(&exclude, &files.exclude_lock, &exclude_line(&prefix)).is_err() {
        return Hidden::Unknown;
    }
    // Read before git is asked: a change while it answers makes the next look ask again.
    let rests_on = rests_on(&repo, &prefix);
    let answer = ask(&repo, &prefix);
    let state = match (answer, files.load().map(|k| k.state)) {
        (Hidden::Unknown, _) => return answer,
        (Hidden::Yes, _) => match rests_on {
            Some(rests_on) => State::Hidden { rests_on },
            // One of the files can't be looked at: git is asked every time.
            None => return answer,
        },
        (Hidden::No(because), Some(State::Seen { because: was, told })) => State::Seen {
            because,
            told: told && because == was,
        },
        (Hidden::No(because), Some(State::Hidden { .. })) => State::Seen {
            because,
            told: false,
        },
        // Before anything was kept, rondun may have put files there: its own folder says so.
        (Hidden::No(because), None) if files_dir(checkout).join(STATE_DIR).is_dir() => {
            State::Seen {
                because,
                told: false,
            }
        }
        (Hidden::No(_), None) => return answer,
    };
    files.save(checkout, state);
    answer
}

/// What the person hasn't heard yet about files git began to see ([`untold`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Untold {
    pub text: String,
    because: Because,
}

/// What to tell the person about files git began to see in `checkout`, until [`told`] says they
/// were told. `None`: nothing to tell, or no file is left there.
pub fn untold(folders: &Folders, checkout: &Path) -> Option<Untold> {
    match Files::of(folders, checkout).load()?.state {
        State::Seen {
            because,
            told: false,
        } if has_files(checkout) => Some(Untold {
            text: format!(
                "Tell your person this once: {}",
                warning(folders, checkout, because)
            ),
            because,
        }),
        _ => None,
    }
}

/// The person was told `what`. When git began to see the files for another reason in the meantime,
/// that one is still to be told.
pub fn told(folders: &Folders, checkout: &Path, what: &Untold) {
    let files = Files::of(folders, checkout);
    let Ok(_lock) = FileLock::acquire(&files.lock, LOCK_WAIT) else {
        return;
    };
    if let Some(Kept {
        state: State::Seen { because, .. },
        ..
    }) = files.load()
        && because == what.because
    {
        files.save(
            checkout,
            State::Seen {
                because,
                told: true,
            },
        );
    }
}

/// Every checkout where git sees files rondun put there, with what to do: for
/// `rondun files status`, which says it as long as it is so.
pub fn seen(folders: &Folders) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(kept_dir(folders)) else {
        return Vec::new();
    };
    let mut all: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(KEPT))
        .filter_map(|e| serde_json::from_slice::<Kept>(&std::fs::read(e.path()).ok()?).ok())
        .filter(|k| matches!(k.state, State::Seen { .. }) && has_files(&k.checkout))
        .filter_map(|k| match of(folders, &k.checkout) {
            Hidden::No(because) => Some(warning(folders, &k.checkout, because)),
            Hidden::Yes | Hidden::Unknown => None,
        })
        .collect();
    all.sort();
    all
}

fn warning(folders: &Folders, checkout: &Path, because: Because) -> String {
    let there = files_dir(checkout);
    let (what, fix) = match because {
        Because::NotIgnored => (
            "git no longer ignores",
            format!("Take the line that brings {EXCLUDE_LINE} back out of .gitignore"),
        ),
        Because::Tracked => (
            "git now tracks files in",
            format!("Run `git rm -r --cached {FILES_DIR}` in that checkout and commit"),
        ),
    };
    format!(
        "{what} {}. The project files that are already there may be private, and can now be \
         committed and pushed. rondun writes nothing more there and deleted nothing. {fix}, or \
         delete that folder: the originals are in {}.",
        there.display(),
        folders.projects().display()
    )
}

/// Whether a project file is left beside the checkout.
fn has_files(checkout: &Path) -> bool {
    std::fs::read_dir(files_dir(checkout)).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| e.file_name() != STATE_DIR && e.path().is_dir())
    })
}

/// The checkout's folder below the repository's top, with `/` after each name; empty at the top.
fn prefix(repo: &Repo, checkout: &Path) -> Option<String> {
    let real = |p: &Path| platform::canonical_path(p).ok();
    let below = real(checkout)?;
    let below = below.strip_prefix(real(&repo.top)?).ok()?;
    let mut prefix = String::new();
    for name in below.components() {
        prefix.push_str(name.as_os_str().to_str()?);
        prefix.push('/');
    }
    Some(prefix)
}

/// The line that hides `.rondun/` of the checkout at `prefix`: [`EXCLUDE_LINE`] at the top.
fn exclude_line(prefix: &str) -> String {
    let mut line = String::from("/");
    for c in prefix.chars() {
        if matches!(c, '\\' | '*' | '?' | '[') {
            line.push('\\');
        }
        line.push(c);
    }
    line + EXCLUDE_LINE.trim_start_matches('/')
}

/// Adds `line` to the exclude file once, written whole under `lock`.
fn add_exclude_line(exclude: &Path, lock: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = exclude.parent() {
        std::fs::create_dir_all(dir)?;
    }
    platform::edit_file(exclude, lock, LOCK_WAIT, |old| {
        let text = String::from_utf8_lossy(old.unwrap_or_default()).into_owned();
        if text.lines().any(|l| l.trim() == line) {
            return Ok::<_, std::io::Error>((None, ()));
        }
        let mut new = text;
        if !new.is_empty() && !new.ends_with('\n') {
            new.push('\n');
        }
        new.push_str("# rondun's project files and handover, never committed\n");
        new.push_str(line);
        new.push('\n');
        Ok((Some(new.into_bytes()), ()))
    })
}

/// The files git's answer rests on, as they are now. `None`: one can't be looked at.
fn rests_on(repo: &Repo, prefix: &str) -> Option<Vec<Stamp>> {
    let mut paths = vec![
        repo.git_dir.join("index"),
        repo.common_dir.join("info").join("exclude"),
        repo.top.join(".gitignore"),
    ];
    let mut dir = repo.top.clone();
    for name in prefix.split_terminator('/') {
        dir.push(name);
        paths.push(dir.join(".gitignore"));
    }
    paths
        .into_iter()
        .map(|path| {
            let was = match std::fs::metadata(platform::long_path(&path)) {
                Ok(m) => Was::File {
                    size: m.len(),
                    mtime_ns: mtime_ns(&m),
                    number: platform::file_number(&m),
                },
                Err(e) if e.kind() == ErrorKind::NotFound => Was::Missing,
                Err(_) => return None,
            };
            Some(Stamp { path, was })
        })
        .collect()
}

/// Asks git: it must track no file in the folder, and ignore one there.
fn ask(repo: &Repo, prefix: &str) -> Hidden {
    let env = Env::default();
    let below = format!("{prefix}{FILES_DIR}");
    match repo.git(
        &env,
        &["--literal-pathspecs", "ls-files", "-z", "--", &below],
    ) {
        Ok(tracked) if tracked.is_empty() => {}
        Ok(_) => return Hidden::No(Because::Tracked),
        Err(_) => return Hidden::Unknown,
    }
    let probe = format!("{below}/x");
    match repo.git(&env, &["check-ignore", "-q", "--", &probe]) {
        Ok(_) => Hidden::Yes,
        // `check-ignore` ends with 1 when the path isn't ignored, and with 128 when it fails.
        Err(e) if e.status == Some(1) => Hidden::No(Because::NotIgnored),
        Err(_) => Hidden::Unknown,
    }
}

const KEPT: &str = "hidden-";

fn kept_dir(folders: &Folders) -> PathBuf {
    folders.data().join("files")
}

/// Where one checkout's answer is kept, and the locks.
struct Files {
    kept: PathBuf,
    lock: PathBuf,
    exclude_lock: PathBuf,
}

impl Files {
    fn of(folders: &Folders, checkout: &Path) -> Files {
        let real = platform::canonical_path(checkout).unwrap_or_else(|_| checkout.to_path_buf());
        let key = super::blobs::sha256_hex(real.to_string_lossy().as_bytes());
        let key = &key[..16];
        Files {
            kept: kept_dir(folders).join(format!("{KEPT}{key}.json")),
            lock: folders.locks().join(format!("{KEPT}{key}.lock")),
            exclude_lock: folders.locks().join("git-exclude.lock"),
        }
    }

    fn load(&self) -> Option<Kept> {
        serde_json::from_slice(&std::fs::read(&self.kept).ok()?).ok()
    }

    fn still_hidden(&self, repo: &Repo, checkout: &Path) -> bool {
        let Some(Kept {
            state: State::Hidden { rests_on: kept },
            ..
        }) = self.load()
        else {
            return false;
        };
        prefix(repo, checkout)
            .and_then(|p| rests_on(repo, &p))
            .is_some_and(|now| now == kept)
    }

    /// Not kept is fine: git is asked again.
    fn save(&self, checkout: &Path, state: State) {
        let kept = Kept {
            checkout: checkout.to_path_buf(),
            state,
        };
        if let Some(dir) = self.kept.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(bytes) = serde_json::to_vec(&kept) {
            let _ = platform::replace_private_file(&self.kept, &bytes);
        }
    }
}
