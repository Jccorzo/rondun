//! The section `rondun connect` writes on a laptop into the repository's agent instruction file:
//! where the agent saves plans and documents. Pure functions of the files' text, as in
//! [`crate::cloud`]; the command reads and writes the files.
//!
//! Which file each tool reads:
//!
//! - Codex, Antigravity and Grok Build read `AGENTS.md`.
//! - Claude Code reads `CLAUDE.md`. When that file already brings in `AGENTS.md` with a line
//!   `@AGENTS.md`, the section goes to `AGENTS.md` only, so the agent doesn't read it twice.
//!
//! The section is marked and versioned like the cloud one ([`crate::block`]): connect replaces
//! an older version, disconnect removes any version byte for byte, and a section a person edited
//! is left to them. It has its own markers, so it lives beside a cloud section in `AGENTS.md`.

use crate::block::{Found, Marked, line_ending};
use crate::cloud::Step;
use rules::session::Agent;

pub const AGENTS_MD: &str = "AGENTS.md";
pub const CLAUDE_MD: &str = "CLAUDE.md";

/// Every file the section may be in.
pub const FILES: [&str; 2] = [AGENTS_MD, CLAUDE_MD];

const BEGIN: &str = "<!-- rondun: project files -->";
const END: &str = "<!-- /rondun: project files -->";

/// The versions of the section, oldest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Version {
    /// Where to save plans and documents.
    SaveDocuments,
}

impl Version {
    const ALL: [Version; 1] = [Version::SaveDocuments];
}

fn section(v: Version) -> String {
    match v {
        Version::SaveDocuments => "## rondun\n\
            \n\
            rondun keeps plans and documents outside git, in this repository's project. Save\n\
            anything you write for a person that does not belong in git (a plan, a proposal,\n\
            notes, a report) as a project file with the sync_file_write tool before you say you\n\
            are done, not as a file in this repository. Put plans in personal/plans/<name>.md; a\n\
            Markdown checklist in a plan (- [ ] to do, - [x] done) is read as its steps. The line\n\
            rondun prints when a session starts names the project's folder.\n"
            .to_owned(),
    }
}

/// The section, every version.
pub fn marked() -> Marked {
    Marked {
        begin: BEGIN.into(),
        end: END.into(),
        versions: Version::ALL.iter().map(|&v| section(v)).collect(),
    }
}

/// Whether a `CLAUDE.md` brings in `AGENTS.md`: a line that is `@AGENTS.md`.
fn imports_agents_md(claude_md: &str) -> bool {
    claude_md
        .lines()
        .any(|l| l.trim() == "@AGENTS.md" || l.trim() == "@./AGENTS.md")
}

/// The files the section goes into for these tools, in [`FILES`] order.
pub fn files_for(agents: &[Agent], claude_md: Option<&str>) -> Vec<&'static str> {
    let mut agents_md = agents
        .iter()
        .any(|a| matches!(a, Agent::Codex | Agent::Antigravity | Agent::Cursor));
    let mut claude = false;
    if agents.contains(&Agent::ClaudeCode) {
        if claude_md.is_some_and(imports_agents_md) {
            agents_md = true;
        } else {
            claude = true;
        }
    }
    let mut out = Vec::new();
    if agents_md {
        out.push(AGENTS_MD);
    }
    if claude {
        out.push(CLAUDE_MD);
    }
    out
}

fn step_with(path: &str, now: Option<&str>) -> Step {
    let path = path.to_owned();
    let m = marked();
    let text = now.unwrap_or("");
    match m.find(text) {
        Found::Edited => Step::ByHand {
            path,
            why: "our section was edited; update it by hand".into(),
            piece: m.newest(line_ending(text)),
        },
        _ => match m.with(text) {
            Some(text) => Step::Write { path, text },
            None => Step::Keep { path },
        },
    }
}

fn step_without(path: &str, now: Option<&str>) -> Step {
    let path = path.to_owned();
    let Some(now) = now else {
        return Step::Keep { path };
    };
    let m = marked();
    if m.find(now) == Found::Absent {
        return Step::Keep { path };
    }
    match m.without(now) {
        Some(rest) if rest.is_empty() => Step::Delete { path },
        Some(rest) => Step::Write { path, text: rest },
        None => Step::ByHand {
            path,
            why: "our section was edited; remove it by hand".into(),
            piece: m.newest(line_ending(now)),
        },
    }
}

/// The steps that put the section where these tools read it, in a repository whose files
/// `read` returns. Connecting twice gives only `Keep` steps the second time.
pub fn connect(agents: &[Agent], read: &dyn Fn(&str) -> Option<String>) -> Vec<Step> {
    let claude_md = read(CLAUDE_MD);
    files_for(agents, claude_md.as_deref())
        .into_iter()
        .map(|path| step_with(path, read(path).as_deref()))
        .collect()
}

/// The steps that remove the section from every file it is in.
pub fn disconnect(read: &dyn Fn(&str) -> Option<String>) -> Vec<Step> {
    FILES
        .iter()
        .map(|path| step_without(path, read(path).as_deref()))
        .collect()
}

/// Where the section stands in each file, for `doctor`. A file that isn't there is `Absent`.
pub fn status(read: &dyn Fn(&str) -> Option<String>) -> Vec<(&'static str, Found)> {
    let m = marked();
    FILES
        .iter()
        .map(|path| (*path, read(path).map_or(Found::Absent, |t| m.find(&t))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Repo(RefCell<BTreeMap<String, String>>);

    impl Repo {
        fn with(files: &[(&str, &str)]) -> Repo {
            let r = Repo::default();
            for (p, t) in files {
                r.0.borrow_mut().insert((*p).into(), (*t).into());
            }
            r
        }
        fn read(&self) -> impl Fn(&str) -> Option<String> + '_ {
            |p| self.0.borrow().get(p).cloned()
        }
        fn apply(&self, steps: &[Step]) {
            for s in steps {
                match s {
                    Step::Write { path, text } => {
                        self.0.borrow_mut().insert(path.clone(), text.clone());
                    }
                    Step::Delete { path } => {
                        self.0.borrow_mut().remove(path);
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn each_tool_gets_the_file_it_reads() {
        use Agent::*;
        assert_eq!(files_for(&[Codex], None), [AGENTS_MD]);
        assert_eq!(files_for(&[Antigravity, Cursor], None), [AGENTS_MD]);
        assert_eq!(files_for(&[ClaudeCode], None), [CLAUDE_MD]);
        assert_eq!(files_for(&[ClaudeCode], Some("# Notes\n")), [CLAUDE_MD]);
        assert_eq!(files_for(&[ClaudeCode], Some("@AGENTS.md\n")), [AGENTS_MD]);
        assert_eq!(
            files_for(&[ClaudeCode, Codex], None),
            [AGENTS_MD, CLAUDE_MD]
        );
        assert!(files_for(&[], None).is_empty());
    }

    #[test]
    fn the_section_says_when_where_and_with_which_tool() {
        let text = section(Version::SaveDocuments);
        assert!(text.contains("this repository's project"), "{text}");
        assert!(
            text.contains("sync_file_write tool before you say you"),
            "{text}"
        );
        assert!(text.contains("personal/plans/<name>.md"), "{text}");
    }

    #[test]
    fn connect_twice_keeps_and_disconnect_restores_every_byte() {
        for nl in ["\n", "\r\n"] {
            let before = format!("# Agents{nl}{nl}Run the tests.{nl}");
            let repo = Repo::with(&[(AGENTS_MD, &before)]);
            let steps = connect(&[Agent::Codex, Agent::ClaudeCode], &repo.read());
            assert!(matches!(&steps[0], Step::Write { path, .. } if path == AGENTS_MD));
            assert!(matches!(&steps[1], Step::Write { path, .. } if path == CLAUDE_MD));
            repo.apply(&steps);
            let agents = repo.read()(AGENTS_MD).unwrap();
            assert!(agents.starts_with(&before), "{agents}");
            assert!(agents.contains(&format!("{BEGIN}{nl}")), "{agents:?}");
            let again = connect(&[Agent::Codex, Agent::ClaudeCode], &repo.read());
            assert!(again.iter().all(|s| matches!(s, Step::Keep { .. })));
            assert_eq!(
                status(&repo.read()),
                [(AGENTS_MD, Found::Newest), (CLAUDE_MD, Found::Newest)]
            );
            repo.apply(&disconnect(&repo.read()));
            assert_eq!(repo.read()(AGENTS_MD).unwrap(), before);
            // The CLAUDE.md we created is gone.
            assert_eq!(repo.read()(CLAUDE_MD), None);
            assert!(
                disconnect(&repo.read())
                    .iter()
                    .all(|s| matches!(s, Step::Keep { .. }))
            );
        }
    }

    #[test]
    fn it_lives_beside_a_cloud_section_and_an_edited_one_is_left_to_the_person() {
        let cloud = "# A\n\n<!-- rondun cloud: codex -->\nx\n<!-- /rondun cloud: codex -->\n";
        let repo = Repo::with(&[(AGENTS_MD, cloud)]);
        repo.apply(&connect(&[Agent::Codex], &repo.read()));
        let both = repo.read()(AGENTS_MD).unwrap();
        assert!(both.contains("rondun cloud: codex") && both.contains(BEGIN));
        let edited = both.replace("Save\nanything", "Keep\nanything");
        let repo = Repo::with(&[(AGENTS_MD, &edited)]);
        assert_eq!(status(&repo.read())[0], (AGENTS_MD, Found::Edited));
        assert!(matches!(
            &connect(&[Agent::Codex], &repo.read())[0],
            Step::ByHand { .. }
        ));
        assert!(matches!(&disconnect(&repo.read())[0], Step::ByHand { .. }));
        assert_eq!(
            marked().without(&both).unwrap(),
            cloud,
            "removing ours leaves the cloud section"
        );
    }
}
