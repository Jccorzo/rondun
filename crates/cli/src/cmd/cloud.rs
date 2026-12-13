//! `agent-sync connect --cloud <tool>` and `agent-sync disconnect --cloud <tool>`: the
//! repository files that let a cloud sandbox report (plan 05, 4.4 and 7). What goes in each file
//! is `settings_writer::cloud`; this module reads the repository, shows the change, and writes
//! it. Owner: the settings-writer area (`connect.rs` calls in here); written with the release
//! work.
//!
//! The files are a change the person reviews and commits: nothing is committed or pushed here.
//! Each write is guarded the way every settings change is (`rules::setup::setup_step`): the file
//! must still be what the preview showed, or nothing more is written.

use super::Exit;
use release::ReleasePlaces;
use rules::session::Agent;
use rules::setup::{SetupMove, SetupState, setup_step};
use settings_writer::cloud::{self, Options, Pin, Step};
use std::path::{Path, PathBuf};
use std::process::Command;

/// What `connect --cloud` was given besides the tool.
#[derive(Default)]
pub struct ConnectArgs {
    pub preview: bool,
    pub server: Option<String>,
    pub sha256sums: Option<PathBuf>,
}

pub fn connect(tool: &str, args: ConnectArgs) -> Exit {
    let Some(agent) = cloud::cloud_named(tool) else {
        eprintln!(
            "agent-sync connect --cloud: no cloud called `{tool}`; use claude-code, cursor, codex or antigravity"
        );
        return Exit::WrongUse;
    };
    let Some(root) = repository_root() else {
        eprintln!("agent-sync connect --cloud: run it inside the repository's git checkout");
        return Exit::WrongUse;
    };
    let places = ReleasePlaces::get();
    let pin = match &args.sha256sums {
        Some(file) => match std::fs::read_to_string(file) {
            Ok(sums) => match Pin::from_sums(api::THIS_VERSION, &sums) {
                Some(pin) => Some(pin),
                None => {
                    eprintln!(
                        "agent-sync connect --cloud: {} has no SHA-256 for both Linux builds",
                        file.display()
                    );
                    return Exit::WrongUse;
                }
            },
            Err(e) => {
                eprintln!(
                    "agent-sync connect --cloud: can't read {}: {e}",
                    file.display()
                );
                return Exit::WrongUse;
            }
        },
        None => fetch_pin(&places),
    };
    if pin.is_none() {
        println!(
            "No release {} was found, so nothing is pinned: the sandbox installs the newest \
             release and checks it against every download place that answers.",
            api::THIS_VERSION
        );
    }
    let opts = Options {
        pin,
        server_url: args.server,
    };
    connect_in(&root, agent, &opts, &places, args.preview)
}

pub fn disconnect(tool: &str) -> Exit {
    let Some(agent) = cloud::cloud_named(tool) else {
        eprintln!("agent-sync disconnect --cloud: no cloud called `{tool}`");
        return Exit::WrongUse;
    };
    let Some(root) = repository_root() else {
        eprintln!("agent-sync disconnect --cloud: run it inside the repository's git checkout");
        return Exit::WrongUse;
    };
    disconnect_in(&root, agent)
}

/// Reads repository files as text, and keeps what it first saw of each: the plan is made from
/// that, and each write checks the file is still the same. A file that isn't UTF-8 is never
/// changed: it stops the command before anything is written.
struct Reader<'a> {
    root: &'a Path,
    seen: std::cell::RefCell<std::collections::BTreeMap<String, Option<String>>>,
    not_text: std::cell::RefCell<Vec<String>>,
}

impl<'a> Reader<'a> {
    fn new(root: &'a Path) -> Reader<'a> {
        Reader {
            root,
            seen: Default::default(),
            not_text: Default::default(),
        }
    }

    /// The file as the plan saw it.
    fn read(&self, rel: &str) -> Option<String> {
        if let Some(t) = self.seen.borrow().get(rel) {
            return t.clone();
        }
        let t = self.read_now(rel);
        self.seen.borrow_mut().insert(rel.to_owned(), t.clone());
        t
    }

    /// The file as it is now.
    fn read_now(&self, rel: &str) -> Option<String> {
        let bytes = std::fs::read(self.root.join(rel)).ok()?;
        match String::from_utf8(bytes) {
            Ok(t) => Some(t),
            Err(_) => {
                self.not_text.borrow_mut().push(rel.to_owned());
                Some(String::new())
            }
        }
    }
}

fn connect_in(
    root: &Path,
    agent: Agent,
    opts: &Options,
    places: &ReleasePlaces,
    preview: bool,
) -> Exit {
    let reader = Reader::new(root);
    let steps = cloud::connect(agent, opts, places, &|p| reader.read(p));
    if let Some(e) = refuse_not_text(&reader) {
        return e;
    }
    show(&steps, preview);
    if preview {
        return Exit::Done;
    }
    let exit = apply(root, &steps, &reader);
    if exit == Exit::Done {
        let changed: Vec<&str> = steps
            .iter()
            .filter(|s| s.changes())
            .map(Step::path)
            .collect();
        if !changed.is_empty() {
            println!("\nReview and commit: git add {}", changed.join(" "));
        }
        println!("\n{}", cloud::setup_guide(agent, places));
    }
    exit
}

fn disconnect_in(root: &Path, agent: Agent) -> Exit {
    let reader = Reader::new(root);
    let steps = cloud::disconnect(agent, &|p| reader.read(p));
    if let Some(e) = refuse_not_text(&reader) {
        return e;
    }
    show(&steps, false);
    let exit = apply(root, &steps, &reader);
    if exit == Exit::Done {
        let changed: Vec<&str> = steps
            .iter()
            .filter(|s| s.changes())
            .map(Step::path)
            .collect();
        if !changed.is_empty() {
            println!("\nReview and commit: git add -A {}", changed.join(" "));
        }
        println!(
            "Also delete the cloud key's secret in the cloud's settings, and revoke the key in agent-sync."
        );
    }
    exit
}

fn refuse_not_text(reader: &Reader<'_>) -> Option<Exit> {
    let bad = reader.not_text.borrow();
    if bad.is_empty() {
        return None;
    }
    eprintln!(
        "agent-sync: not changed, because these aren't UTF-8 text: {}",
        bad.join(", ")
    );
    Some(Exit::WrongUse)
}

fn show(steps: &[Step], full: bool) {
    for s in steps {
        match s {
            Step::Write { path, text } => {
                println!("write   {path}");
                if full {
                    for line in text.lines() {
                        println!("        | {line}");
                    }
                }
            }
            Step::Delete { path } => println!("delete  {path}"),
            Step::Keep { path } => println!("keep    {path}"),
            Step::ByHand { path, why, piece } => {
                println!("by hand {path}: {why}");
                for line in piece.lines() {
                    println!("        | {line}");
                }
            }
        }
    }
}

/// Writes the steps. Before each, the file is read again: if it is no longer what the plan saw,
/// the change is dropped and nothing more is written (exit 3, run again).
fn apply(root: &Path, steps: &[Step], reader: &Reader<'_>) -> Exit {
    // What the plan saw, per file, updated as earlier steps change a file.
    let mut seen: std::collections::BTreeMap<&str, Option<String>> = Default::default();
    for s in steps {
        if !s.changes() {
            continue;
        }
        let path = s.path();
        let expected = seen
            .entry(path)
            .or_insert_with(|| reader.read(path))
            .clone();
        let planned = setup_step(
            None,
            SetupMove::Plan {
                live_change_exists: false,
            },
        );
        let now = reader.read_now(path);
        let state = planned.and_then(|p| {
            setup_step(
                Some(p),
                SetupMove::Write {
                    file_unchanged: now == expected,
                },
            )
        });
        match state {
            Ok(SetupState::Applied) => {}
            _ => {
                eprintln!(
                    "agent-sync: {path} changed while this ran; nothing more was written. Run it again."
                );
                return Exit::Conflict;
            }
        }
        let full = root.join(path);
        let result = match s {
            Step::Write { text, .. } => replace_whole(&full, text.as_bytes()),
            Step::Delete { .. } => {
                std::fs::remove_file(&full).map(|()| remove_empty_dirs(root, &full))
            }
            _ => Ok(()),
        };
        if let Err(e) = result {
            eprintln!("agent-sync: couldn't write {path}: {e}");
            return Exit::Unexpected;
        }
        seen.insert(
            path,
            match s {
                Step::Write { text, .. } => Some(text.clone()),
                _ => None,
            },
        );
    }
    Exit::Done
}

/// Writes a file whole: a temporary file beside it, then a rename, so a reader never sees half
/// of it. The same contract as `platform::replace_file`, which this becomes once `platform` has
/// it (docs/open-questions.md).
fn replace_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(".{name}.agent-sync-{}.tmp", std::process::id()));
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Removes the folders of ours that a delete left empty: `.agent-sync/cloud` and `.agent-sync`,
/// and a tool's folder (`.claude`, `.cursor`, `.agents`) when nothing is left in it.
fn remove_empty_dirs(root: &Path, file: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) {
            break;
        }
        // Fails, and stops, at the first folder that isn't empty.
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

fn repository_root() -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    Some(PathBuf::from(text.trim_end_matches(['\r', '\n'])))
}

/// The pin for this version, from the first download place whose `SHA256SUMS` answers. `curl`
/// uses the system's certificates and proxy settings, as the sandboxes will.
fn fetch_pin(places: &ReleasePlaces) -> Option<Pin> {
    for url in places.sums_urls(api::THIS_VERSION) {
        let Ok(out) = Command::new("curl")
            .args(["--proto", "=https", "-fsSL", "--max-time", "15", &url])
            .output()
        else {
            return None;
        };
        if out.status.success()
            && let Some(pin) = String::from_utf8(out.stdout)
                .ok()
                .and_then(|s| Pin::from_sums(api::THIS_VERSION, &s))
        {
            return Some(pin);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::ClosedList;

    /// A new empty folder under the system's temporary folder, removed when dropped.
    struct TempRepo(PathBuf);

    impl TempRepo {
        fn new(name: &str) -> TempRepo {
            let p = std::env::temp_dir()
                .join(format!("agent-sync-cloud-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TempRepo(p)
        }

        /// Every file under the folder, with its bytes.
        fn files(&self) -> std::collections::BTreeMap<String, Vec<u8>> {
            fn walk(base: &Path, d: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
                for e in std::fs::read_dir(d).unwrap() {
                    let p = e.unwrap().path();
                    if p.is_dir() {
                        walk(base, &p, out);
                    } else {
                        let rel = p
                            .strip_prefix(base)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/");
                        out.insert(rel, std::fs::read(&p).unwrap());
                    }
                }
            }
            let mut out = Default::default();
            walk(&self.0, &self.0, &mut out);
            out
        }

        /// Every folder under it.
        fn dirs(&self) -> Vec<PathBuf> {
            let mut out = Vec::new();
            let mut todo = vec![self.0.clone()];
            while let Some(d) = todo.pop() {
                for e in std::fs::read_dir(&d).unwrap() {
                    let p = e.unwrap().path();
                    if p.is_dir() {
                        out.push(p.clone());
                        todo.push(p);
                    }
                }
            }
            out
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn opts() -> Options {
        Options {
            pin: Some(Pin {
                version: "1.2.3".into(),
                sha256_x86_64: "a".repeat(64),
                sha256_aarch64: "b".repeat(64),
            }),
            server_url: None,
        }
    }

    #[test]
    fn connect_writes_valid_json_twice_the_same_and_disconnect_restores_every_byte() {
        for &agent in Agent::ALL {
            let repo = TempRepo::new(agent.as_str());
            std::fs::write(
                repo.0.join("AGENTS.md"),
                "# Agents\r\n\r\nRun the tests.\r\n",
            )
            .unwrap();
            let before = repo.files();
            let places = ReleasePlaces::get();

            assert_eq!(
                connect_in(&repo.0, agent, &opts(), &places, false),
                Exit::Done
            );
            let first = repo.files();
            assert_ne!(first, before);
            for (path, bytes) in &first {
                if path.ends_with(".json") {
                    let v: serde_json::Value = serde_json::from_slice(bytes)
                        .unwrap_or_else(|e| panic!("{path} isn't JSON: {e}"));
                    assert!(v.is_object(), "{path}");
                }
            }

            assert_eq!(
                connect_in(&repo.0, agent, &opts(), &places, false),
                Exit::Done
            );
            assert_eq!(
                repo.files(),
                first,
                "{agent:?}: connecting again changed a byte"
            );

            assert_eq!(disconnect_in(&repo.0, agent), Exit::Done);
            assert_eq!(repo.files(), before, "{agent:?}");
            assert!(repo.dirs().is_empty(), "{agent:?}: {:?}", repo.dirs());
        }
    }

    #[test]
    fn a_file_changed_after_the_preview_is_not_overwritten() {
        let repo = TempRepo::new("race");
        std::fs::write(repo.0.join("AGENTS.md"), "# A\n").unwrap();
        let reader = Reader::new(&repo.0);
        let steps = cloud::connect(Agent::Codex, &opts(), &ReleasePlaces::get(), &|p| {
            reader.read(p)
        });
        // The person edits AGENTS.md before the write.
        std::fs::write(repo.0.join("AGENTS.md"), "# A\nmore\n").unwrap();
        assert_eq!(apply(&repo.0, &steps, &reader), Exit::Conflict);
        assert_eq!(
            std::fs::read_to_string(repo.0.join("AGENTS.md")).unwrap(),
            "# A\nmore\n"
        );
    }

    #[test]
    fn preview_writes_nothing() {
        let repo = TempRepo::new("preview");
        let places = ReleasePlaces::get();
        assert_eq!(
            connect_in(&repo.0, Agent::ClaudeCode, &opts(), &places, true),
            Exit::Done
        );
        assert!(repo.files().is_empty());
    }

    #[test]
    fn the_claude_hooks_name_each_event_once() {
        let repo = TempRepo::new("claude-json");
        let places = ReleasePlaces::get();
        connect_in(&repo.0, Agent::ClaudeCode, &opts(), &places, false);
        let text = std::fs::read(repo.0.join(".claude/settings.json")).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&text).unwrap();
        let hooks = v["hooks"].as_object().unwrap();
        assert!(hooks.contains_key("SessionStart") && hooks.contains_key("Stop"));
        let cmd = v["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert_eq!(
            cmd,
            "sh \"$CLAUDE_PROJECT_DIR/.agent-sync/cloud/hook.sh\" hook Stop --agent claude-code"
        );
    }
}
