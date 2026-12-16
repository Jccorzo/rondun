//! The section about project files in the agent instruction files of the repository `connect`
//! runs in (`settings_writer::instructions`): shown in the same review as the tools' settings,
//! written with them, removed by `disconnect` and `uninstall`, and checked by `doctor`.
//!
//! Before a write the file is read again: if it is no longer what the review showed, nothing is
//! written. Files are replaced whole through `platform::replace_file`.

use rules::session::Agent;
use settings_writer::block::Found;
use settings_writer::cloud::Step;
use settings_writer::diff;
use settings_writer::instructions as ins;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The steps for one repository, with the files' text as the steps saw it.
pub struct Plan {
    pub root: PathBuf,
    pub steps: Vec<Step>,
    seen: Vec<(String, Option<String>)>,
}

/// The repository the command runs in: `git rev-parse --show-toplevel`.
pub fn repository_root() -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let root = PathBuf::from(text.trim_end_matches(['\r', '\n']));
    root.is_dir().then_some(root)
}

/// A file's text; `None` when it isn't there. A file that isn't UTF-8 reads as `Err`.
fn read_file(root: &Path, rel: &str) -> Result<Option<String>, ()> {
    match std::fs::read(root.join(rel)) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| ()),
        Err(_) => Ok(None),
    }
}

fn plan(root: &Path, make: impl Fn(&dyn Fn(&str) -> Option<String>) -> Vec<Step>) -> Option<Plan> {
    let mut seen = Vec::new();
    for f in ins::FILES {
        // A file that isn't text is never changed.
        seen.push((f.to_owned(), read_file(root, f).ok()?));
    }
    let read = |p: &str| {
        seen.iter()
            .find(|(f, _)| f == p)
            .and_then(|(_, t)| t.clone())
    };
    let steps = make(&read);
    Some(Plan {
        root: root.to_path_buf(),
        steps,
        seen,
    })
}

/// What `connect` would change for these tools, in the repository it runs in.
pub fn connect_plan(agents: &[Agent]) -> Option<Plan> {
    let root = repository_root()?;
    plan(&root, |read| ins::connect(agents, read))
}

/// What `disconnect` would remove, in the repository it runs in.
pub fn disconnect_plan() -> Option<Plan> {
    let root = repository_root()?;
    plan(&root, ins::disconnect)
}

impl Plan {
    fn before(&self, path: &str) -> Option<&str> {
        self.seen
            .iter()
            .find(|(f, _)| f == path)
            .and_then(|(_, t)| t.as_deref())
    }

    /// Whether any step writes or deletes.
    pub fn changes(&self) -> bool {
        self.steps.iter().any(Step::changes)
    }

    /// Prints the review: each change as a diff, and what the person does by hand.
    pub fn show(&self) {
        if !self.steps.iter().any(|s| !matches!(s, Step::Keep { .. })) {
            return;
        }
        println!("This repository's agent instructions (where agents save plans and documents):");
        for s in &self.steps {
            let file = self.root.join(s.path());
            match s {
                Step::Write { path, text } => {
                    let before = self.before(path).unwrap_or("");
                    let new = if self.before(path).is_none() {
                        " (a new file)"
                    } else {
                        ""
                    };
                    println!("  {}{new}", file.display());
                    let shown = diff::render(&diff::diff(before, text, 2));
                    print!("{}", super::indent(&shown));
                }
                Step::Delete { .. } => {
                    println!("  {} (it holds only our section: deleted)", file.display())
                }
                Step::ByHand { why, piece, .. } => {
                    println!("  {}: {why}", file.display());
                    print!("{}", super::indent(piece));
                }
                Step::Keep { .. } => {}
            }
        }
    }

    /// Makes the changes. A file that changed since the review is not written.
    pub fn apply(&self) -> Result<(), String> {
        for s in &self.steps {
            if !s.changes() {
                continue;
            }
            let path = s.path();
            let full = self.root.join(path);
            let now = read_file(&self.root, path).map_err(|()| format!("{path} isn't text"))?;
            if now.as_deref() != self.before(path) {
                return Err(format!(
                    "{} changed since it was shown; nothing more was written. Run it again.",
                    full.display()
                ));
            }
            let done = match s {
                Step::Write { text, .. } => platform::replace_file(&full, text.as_bytes()),
                Step::Delete { .. } => std::fs::remove_file(&full),
                _ => Ok(()),
            };
            done.map_err(|e| format!("couldn't write {}: {e}", full.display()))?;
            match s {
                Step::Write { .. } => println!("Wrote {}.", full.display()),
                _ => println!("Deleted {}.", full.display()),
            }
        }
        Ok(())
    }
}

/// `doctor`'s lines for the repository it runs in; `None` outside a repository. The count is
/// of problems: a section a person edited.
pub fn doctor() -> Option<(Vec<String>, usize)> {
    let root = repository_root()?;
    let mut lines = Vec::new();
    let mut problems = 0;
    for f in ins::FILES {
        let found = match read_file(&root, f) {
            Ok(text) => text.map_or(Found::Absent, |t| ins::marked().find(&t)),
            Err(()) => {
                lines.push(format!("{f}: not text; not read"));
                continue;
            }
        };
        let word = match found {
            Found::Absent => continue,
            Found::Newest => "has the section".to_owned(),
            Found::Older => {
                "has an older version of the section; `rondun connect` updates it".into()
            }
            Found::Edited => {
                problems += 1;
                "the section was edited; run `rondun disconnect` and connect again, or repair it by hand".into()
            }
        };
        lines.push(format!("{f}: {word}"));
    }
    if lines.is_empty() {
        lines.push("no section; `rondun connect` here adds it".into());
    }
    Some((lines, problems))
}
