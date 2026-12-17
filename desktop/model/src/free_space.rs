//! Freeing a project's space from the app: deleting files from the folder (several at once, or
//! a folder), and, for a team project, the deleted files and old versions the team server still
//! keeps (07-project-files.md, 5.9). The words are the web app's.
//!
//! Who writes what:
//!
//! - deleting live files is this machine's: the core removes them from the folder and records
//!   each as a person's delete (`local_project_files_delete`), and its sending loop sends them,
//!   the one writer of the team's files from here. An edit on disk the person didn't see stays;
//! - "Delete permanently", "Delete old versions" and "Empty deleted files" are the team
//!   server's: the core forwards them, and takes the answer in (the quota stop ends, what was
//!   deleted for good is forgotten here too).
//!
//! One thing at a time is asked: [`Step`] is the one place that says what waits for the
//! person's yes, what is on its way, and what is said after. Busy lasts until the core answered
//! **and** the list read after that answer is on screen, so nothing is said that the screen
//! doesn't show.

use std::collections::BTreeSet;

use api::error::Current;
use api::project::{
    LocalFileView, LocalFilesDeleted, ProjectEmptied, ProjectFilePurged, ProjectFileVersions,
    ProjectFileView, ProjectView,
};
use api::views::ActionView;
use api::{ProjectFileId, ProjectId};
use hot_ui::HotValue;
use rules::ClosedList;
use rules::actions::Action as Do;
use rules::project_file::{FileStatus, HeldBack};

use crate::load::{Failure, Load};
use crate::style::Tone;

/// The deleted files of a team project, as the team server lists them for this person.
#[derive(Clone, Debug, PartialEq)]
pub struct DeletedFiles {
    pub project: ProjectView,
    pub files: Vec<ProjectFileView>,
}

/// What a person asked, waiting for their yes or on its way.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// "Delete permanently" on a deleted file: the version seen is its delete.
    Purge {
        file: ProjectFileId,
        path: String,
        seen_version: i64,
    },
    /// "Empty deleted files": how many were listed, and the project's change number seen.
    Empty { files: usize, seen_seq: i64 },
    /// "Delete old versions": every version but `version`, the newest seen.
    PurgeVersions {
        file: ProjectFileId,
        path: String,
        version: i64,
    },
    /// Files deleted from the folder: what they are ("2 selected files", "the folder plans"),
    /// and each one's id, path and the content seen on disk.
    Delete {
        what: String,
        files: Vec<(ProjectFileId, String, Option<String>)>,
    },
}

/// What is said after an ask: a sentence, and the files not deleted with why.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub tone: Tone,
    pub text: String,
    pub refused: Vec<String>,
}

/// Where freeing space is.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Step {
    #[default]
    Idle,
    /// Waits for the person's yes.
    Asking(Ask),
    /// Sent; busy.
    Sent { ask: Ask, generation: u64 },
    /// Answered; still busy until the read `read` made after the answer is on screen.
    Showing { read: u64, said: Said },
    /// Said; nothing is busy.
    Said(Said),
}

/// Freeing space in the opened project.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Space {
    /// The project this is about: anything else is dropped when another opens.
    pub project: Option<ProjectId>,
    /// The deleted files, read from the team server through the core.
    pub deleted: Load<DeletedFiles>,
    /// The pages read so far for the deleted files' read in flight.
    pub pages: Option<DeletedFiles>,
    /// Files ticked in the tree.
    pub selected: BTreeSet<ProjectFileId>,
    pub step: Step,
    /// The open file as the team server has it, with its versions: what "Delete old versions"
    /// stands on.
    pub versions: Option<(ProjectFileId, Load<ProjectFileVersions>)>,
}

impl Space {
    /// For a newly opened project: nothing of the last one stays.
    pub fn of(project: ProjectId) -> Space {
        Space {
            project: Some(project),
            ..Space::default()
        }
    }

    /// Whether something was sent and isn't on screen yet.
    pub fn busy(&self) -> bool {
        matches!(self.step, Step::Sent { .. } | Step::Showing { .. })
    }

    /// The person pressed a button that asks first. A busy step takes no new ask.
    pub fn ask(&mut self, ask: Ask) {
        if !self.busy() {
            self.step = Step::Asking(ask);
        }
    }

    /// "Cancel" on the question.
    pub fn cancel(&mut self) {
        if matches!(self.step, Step::Asking(_)) {
            self.step = Step::Idle;
        }
    }

    /// The question's yes was sent as request `generation`.
    pub fn sent(&mut self, generation: u64) {
        if let Step::Asking(ask) = std::mem::take(&mut self.step) {
            self.step = Step::Sent { ask, generation };
        }
    }

    /// The answer to request `generation`, and the read `read` made after it (0: none can be
    /// made, say it now). Returns the ask it answered, or `None` for an answer nobody waits
    /// for.
    pub fn answered(
        &mut self,
        generation: u64,
        result: Result<serde_json::Value, (Failure, Option<Current>)>,
        read: u64,
    ) -> Option<Ask> {
        let Step::Sent { ask, generation: g } = &self.step else {
            return None;
        };
        if *g != generation {
            return None;
        }
        let ask = ask.clone();
        let said = said(&ask, result);
        if let Ask::Delete { files, .. } = &ask {
            // What was deleted leaves the selection; what wasn't stays ticked to try again.
            let kept: BTreeSet<&str> = said_kept(&said, files);
            self.selected.retain(|id| kept.contains(id.as_str()));
        }
        self.step = if read == 0 {
            Step::Said(said)
        } else {
            Step::Showing { read, said }
        };
        Some(ask)
    }

    /// A read up to `generation` is on screen (or failed): what was answered is said now.
    pub fn read(&mut self, generation: u64) {
        if let Step::Showing { read, .. } = &self.step
            && generation >= *read
            && let Step::Showing { said, .. } = std::mem::take(&mut self.step)
        {
            self.step = Step::Said(said);
        }
    }

    /// What was said waits for the read `read` made after the answer (0: none was made).
    pub fn reading(&mut self, read: u64) {
        if read != 0
            && let Step::Said(said) = &self.step
        {
            self.step = Step::Showing {
                read,
                said: said.clone(),
            };
        }
    }

    /// The deleted files' next page was asked as `generation`: the pages read so far wait for
    /// it, and the list on screen stays what it was until all have come.
    pub fn next_page(&mut self, generation: u64, now: rules::Millis) {
        self.deleted = std::mem::take(&mut self.deleted).request(generation, now);
    }

    /// A page of the deleted files for the read `generation`: `None` when it was the last, else
    /// the path to read after.
    pub fn page(
        &mut self,
        generation: u64,
        page: DeletedFiles,
        more: bool,
        now: rules::Millis,
    ) -> Option<String> {
        if self.deleted.generation() != generation {
            return None;
        }
        let mut all = match self.pages.take() {
            Some(mut got) => {
                got.files.extend(page.files);
                got.project = page.project;
                got
            }
            None => page,
        };
        let after = all.files.last().map(|f| f.path.clone());
        if more && let Some(after) = after {
            self.pages = Some(all);
            return Some(after);
        }
        all.files.sort_by(|a, b| a.path.cmp(&b.path));
        self.deleted = std::mem::take(&mut self.deleted).answer(generation, Ok(all), now);
        None
    }
}

/// A query value, percent-encoded but for what a query takes as it is.
pub fn query_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The ids of the files an outcome left undeleted.
fn said_kept<'a>(
    said: &Said,
    files: &'a [(ProjectFileId, String, Option<String>)],
) -> BTreeSet<&'a str> {
    files
        .iter()
        .filter(|(_, path, _)| {
            said.refused
                .iter()
                .any(|r| r.starts_with(&format!("{path}: ")))
        })
        .map(|(id, _, _)| id.as_str())
        .collect()
}

/// "1 file", "2,000 files" (the web's `plural`).
pub fn plural(n: usize, one: &str) -> String {
    let digits = n.to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{grouped} {one}{}", if n == 1 { "" } else { "s" })
}

/// "12 bytes", "4.2 KiB", "38 MiB" (the web's `size`).
pub fn size(bytes: i64) -> String {
    if bytes < 1024 {
        return format!("{bytes} byte{}", if bytes == 1 { "" } else { "s" });
    }
    let mut n = bytes as f64 / 1024.0;
    for unit in ["KiB", "MiB", "GiB"] {
        if n < 1024.0 || unit == "GiB" {
            return if n < 10.0 {
                format!("{n:.1} {unit}")
            } else {
                format!("{} {unit}", n.round() as i64)
            };
        }
        n /= 1024.0;
    }
    unreachable!("GiB returns")
}

impl Ask {
    /// The question asked before anything is done.
    pub fn question(&self) -> String {
        match self {
            Ask::Purge { path, .. } => {
                format!("Delete {path} permanently? It can't be restored after this.")
            }
            Ask::Empty { files, .. } => format!(
                "Delete all {} permanently? Nobody can restore them after this. Their space is freed now. Files deleted after you opened this list stay, and so do other people's personal files.",
                plural(*files, "deleted file")
            ),
            Ask::PurgeVersions { path, version, .. } => format!(
                "Delete every version of {path} but the newest (version {version})? They can't be shown or restored after this. Their space is freed now."
            ),
            Ask::Delete { what, files } => format!(
                "Delete {what}? That is {}. They can be restored for 30 days. Deleting gives back their places among the {} files; their space is freed only once they are deleted permanently, from Deleted.",
                plural(files.len(), "file"),
                plural(rules::project_file::MAX_FILES, "")
                    .trim_end_matches('s')
                    .trim_end()
            ),
        }
    }

    /// The yes button's label.
    pub fn yes(&self) -> String {
        match self {
            Ask::Purge { .. } => Do::PurgeFile.label().to_owned(),
            Ask::Empty { .. } => Do::EmptyDeleted.label().to_owned(),
            Ask::PurgeVersions { .. } => Do::PurgeVersions.label().to_owned(),
            Ask::Delete { files, .. } => format!("Delete {}", plural(files.len(), "file")),
        }
    }
}

/// What is said once `ask` is answered: the server's or the core's answer, never more.
pub fn said(ask: &Ask, result: Result<serde_json::Value, (Failure, Option<Current>)>) -> Said {
    let ok = |text: String| Said {
        tone: Tone::Ok,
        text,
        refused: Vec::new(),
    };
    let warn = |text: String| Said {
        tone: Tone::Warn,
        text,
        refused: Vec::new(),
    };
    let stop = |text: String| Said {
        tone: Tone::Stop,
        text,
        refused: Vec::new(),
    };
    let unreadable = "The server's answer couldn't be read.";
    match (ask, result) {
        (Ask::Purge { path, .. }, Ok(body)) => match serde_json::from_value::<ProjectFilePurged>(body)
        {
            Ok(p) => ok(format!(
                "Deleted {path} permanently. {} freed.",
                size(p.freed_bytes)
            )),
            Err(_) => warn(format!("{unreadable} Reading it again.")),
        },
        (Ask::Purge { path, .. }, Err((f, current))) => {
            let live = matches!(
                &current,
                Some(Current::ProjectFile(now)) if now.file.status.known() == Some(FileStatus::Live)
            );
            if live {
                warn(format!("{path} isn't deleted any more. Nothing was deleted."))
            } else if f.status == 409 && f.code.as_deref() == Some("stale") {
                warn(format!("{path} changed since you read it. Nothing was deleted."))
            } else if no_answer(&f) {
                warn(
                    "The server didn't answer, so this may or may not have been deleted. Reading it again."
                        .into(),
                )
            } else {
                warn(format!("{} Nothing was deleted.", f.message))
            }
        }
        (Ask::Empty { .. }, Ok(body)) => match serde_json::from_value::<ProjectEmptied>(body) {
            Ok(e) if e.files > 0 => ok(format!(
                "Deleted {} permanently. {} freed.",
                plural(e.files.max(0) as usize, "file"),
                size(e.freed_bytes)
            )),
            Ok(_) => ok("No deleted file was left to delete. Nothing was freed.".into()),
            Err(_) => warn(format!("{unreadable} Reading them again.")),
        },
        (Ask::Empty { .. }, Err((f, _))) if no_answer(&f) => warn(
            "The server didn't answer, so the deleted files may or may not be gone. Reading them again."
                .into(),
        ),
        (Ask::Empty { .. }, Err((f, _))) => stop(format!("{} Nothing was deleted.", f.message)),
        (Ask::PurgeVersions { .. }, Ok(body)) => {
            match serde_json::from_value::<ProjectFilePurged>(body) {
                Ok(p) if p.freed_bytes > 0 => ok(format!(
                    "Deleted the old versions. {} freed.",
                    size(p.freed_bytes)
                )),
                Ok(_) => ok("No old version held anything. Nothing was freed.".into()),
                Err(_) => warn(format!("{unreadable} Reading it again.")),
            }
        }
        (Ask::PurgeVersions { path, .. }, Err((f, _))) => {
            if f.status == 409 && f.code.as_deref() == Some("stale") {
                warn(format!("{path} changed since you read it. No version was deleted."))
            } else if no_answer(&f) {
                warn(
                    "The server didn't answer, so the old versions may or may not be gone. Reading them again."
                        .into(),
                )
            } else {
                warn(format!("{} No version was deleted.", f.message))
            }
        }
        (Ask::Delete { files, .. }, Ok(body)) => {
            match serde_json::from_value::<LocalFilesDeleted>(body) {
                Ok(d) => {
                    let path_of = |id: &ProjectFileId| {
                        files
                            .iter()
                            .find(|(f, _, _)| f == id)
                            .map_or_else(|| id.as_str().to_owned(), |(_, p, _)| p.clone())
                    };
                    let deleted = d.results.iter().filter(|r| r.error.is_none()).count();
                    let refused: Vec<String> = d
                        .results
                        .iter()
                        .filter_map(|r| {
                            r.error.as_ref().map(|e| {
                                format!(
                                    "{}: {}.",
                                    path_of(&r.id),
                                    e.error.message.trim_end_matches('.')
                                )
                            })
                        })
                        .collect();
                    let mut text = if deleted > 0 {
                        format!(
                            "Deleted {} from the folder. They are sent to the team, and can be restored from Deleted for 30 days.",
                            plural(deleted, "file")
                        )
                    } else {
                        "No file was deleted.".to_owned()
                    };
                    if !refused.is_empty() {
                        text.push_str(&format!(
                            " {} not deleted:",
                            plural(refused.len(), "file")
                        ));
                    }
                    Said {
                        tone: if refused.is_empty() {
                            Tone::Ok
                        } else {
                            Tone::Warn
                        },
                        text,
                        refused,
                    }
                }
                Err(_) => warn(format!("{unreadable} Reading the files again.")),
            }
        }
        (Ask::Delete { .. }, Err((f, _))) if no_answer(&f) => warn(
            "rondun didn't answer, so the files may or may not be deleted. Delete them again: none is deleted twice."
                .into(),
        ),
        (Ask::Delete { .. }, Err((f, _))) => stop(format!("{} No file was deleted.", f.message)),
    }
}

/// The request got no answer: the core went away, or the team server didn't answer it.
fn no_answer(f: &Failure) -> bool {
    f.status == 0 || f.code.as_deref() == Some("no_answer")
}

/// A file of the opened project's list that may be deleted from the app: on disk, and not a
/// shortcut's read-only file. The core decides again for each.
pub fn deletable(f: &LocalFileView) -> bool {
    f.size.is_some() && f.held.as_ref().and_then(|h| h.known()) != Some(HeldBack::ReadOnly)
}

/// The files of `folder` (`"plans"`) that may be deleted.
pub fn in_folder<'a>(files: &'a [LocalFileView], folder: &str) -> Vec<&'a LocalFileView> {
    let prefix = format!("{}/", folder.trim_end_matches('/'));
    files
        .iter()
        .filter(|f| f.path.starts_with(&prefix) && deletable(f))
        .collect()
}

/// The ask for deleting `files` ("2 selected files" or "the folder plans").
pub fn delete_ask(what: String, files: &[&LocalFileView]) -> Option<Ask> {
    if files.is_empty() {
        return None;
    }
    Some(Ask::Delete {
        what,
        files: files
            .iter()
            .map(|f| (f.id.clone(), f.path.clone(), f.seen.clone()))
            .collect(),
    })
}

/// An action of a view, if the server listed it.
pub fn action(actions: &[ActionView], a: Do) -> Option<&ActionView> {
    actions.iter().find(|v| v.action.known() == Some(a))
}

// ---- What the screen shows ----

/// A button that may be disabled, with why.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct GatedProps {
    pub label: String,
    pub enabled: bool,
    pub reason: Option<String>,
}

/// One deleted file.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct DeletedRowProps {
    pub id: String,
    pub path: String,
    /// "Can be restored until 12 Jan" or empty.
    pub meta: String,
    /// "Delete permanently", when the server allows it.
    pub purge: bool,
}

/// The question waiting for a yes.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct ConfirmProps {
    pub text: String,
    pub yes: String,
    pub busy: bool,
}

/// What was said after an ask.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct SaidProps {
    pub tone: Tone,
    pub text: String,
    pub refused: Vec<String>,
}

/// Freeing space in the opened project, as shown.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct SpaceProps {
    /// A team project: the deleted files and old versions are the team server's.
    pub team: bool,
    /// The deleted files' list: loading, failed, or its rows.
    pub deleted_loading: bool,
    pub deleted_failed: Option<String>,
    pub deleted_note: String,
    pub deleted_empty: Option<String>,
    pub deleted: Vec<DeletedRowProps>,
    /// "Empty deleted files", when the server lists the action (disabled with its reason).
    pub empty_button: Option<GatedProps>,
    /// How many ticked files may be deleted; "Delete selected (n)" shows past 0.
    pub selected: u32,
    pub busy: bool,
    pub confirm: Option<ConfirmProps>,
    pub said: Option<SaidProps>,
    /// "Delete old versions" for the open file, when the server allows it.
    pub purge_versions: Option<GatedProps>,
}

/// The note above the deleted files.
pub const DELETED_NOTE: &str = "A deleted file can be restored for 30 days, and its space stays taken until then. Delete it permanently to free the space now.";
/// The deleted files' list with none.
pub const NO_DELETED: &str = "No deleted files. A deleted file can be restored for 30 days.";

impl Space {
    /// What the screen shows. `team`: the open project is a team's; `files`: its list here;
    /// `open_file`: the file in the inspector; `enabled`: the core takes writes.
    pub fn props(
        &self,
        team: bool,
        files: &[LocalFileView],
        open_file: Option<&ProjectFileId>,
        enabled: bool,
        restorable: impl Fn(&api::Time) -> String,
    ) -> SpaceProps {
        let deleted = self.deleted.data();
        let rows = deleted
            .map(|d| {
                d.files
                    .iter()
                    .map(|f| DeletedRowProps {
                        id: f.id.as_str().to_owned(),
                        path: f.path.clone(),
                        meta: f
                            .restorable_until
                            .as_ref()
                            .map(|t| format!("Can be restored until {}", restorable(t)))
                            .unwrap_or_default(),
                        purge: action(&f.actions, Do::PurgeFile).is_some_and(|a| a.allowed),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let empty_button = deleted.and_then(|d| {
            action(&d.project.actions, Do::EmptyDeleted).map(|a| GatedProps {
                label: Do::EmptyDeleted.label().to_owned(),
                enabled: enabled && a.allowed && !d.files.is_empty() && !self.busy(),
                reason: (!a.allowed).then(|| a.reason.clone()).flatten(),
            })
        });
        let purge_versions = self
            .versions
            .as_ref()
            .filter(|(id, _)| Some(id) == open_file)
            .and_then(|(_, l)| l.data())
            .and_then(|v| action(&v.file.actions, Do::PurgeVersions))
            .filter(|a| a.allowed)
            .map(|_| GatedProps {
                label: Do::PurgeVersions.label().to_owned(),
                enabled: enabled && !self.busy(),
                reason: None,
            });
        let selected = files
            .iter()
            .filter(|f| self.selected.contains(&f.id) && deletable(f))
            .count() as u32;
        let (confirm, said) = match &self.step {
            Step::Idle => (None, None),
            Step::Asking(ask) => (
                Some(ConfirmProps {
                    text: ask.question(),
                    yes: ask.yes(),
                    busy: false,
                }),
                None,
            ),
            Step::Sent { ask, .. } => (
                Some(ConfirmProps {
                    text: ask.question(),
                    yes: ask.yes(),
                    busy: true,
                }),
                None,
            ),
            Step::Showing { .. } => (None, None),
            Step::Said(s) => (
                None,
                Some(SaidProps {
                    tone: s.tone,
                    text: s.text.clone(),
                    refused: s.refused.clone(),
                }),
            ),
        };
        SpaceProps {
            team,
            deleted_loading: self.deleted.is_waiting() && deleted.is_none(),
            deleted_failed: self
                .deleted
                .failure()
                .map(|f| format!("{} Nothing was changed.", f.message)),
            deleted_note: DELETED_NOTE.into(),
            deleted_empty: deleted
                .filter(|d| d.files.is_empty())
                .map(|_| NO_DELETED.into()),
            deleted: rows,
            empty_button,
            selected,
            busy: self.busy(),
            confirm,
            said,
            purge_versions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(status: u16, code: &str, message: &str) -> Failure {
        Failure {
            message: message.into(),
            code: Some(code.into()),
            status,
        }
    }

    #[test]
    fn words_are_the_web_apps() {
        assert_eq!(plural(1, "file"), "1 file");
        assert_eq!(plural(2000, "file"), "2,000 files");
        assert_eq!(size(12), "12 bytes");
        assert_eq!(size(1), "1 byte");
        assert_eq!(size(4300), "4.2 KiB");
        assert_eq!(size(40 * 1024 * 1024), "40 MiB");
        let delete = Ask::Delete {
            what: "the folder plans".into(),
            files: vec![
                (ProjectFileId::new("a"), "plans/a.md".into(), None),
                (ProjectFileId::new("b"), "plans/b.md".into(), None),
            ],
        };
        assert_eq!(
            delete.question(),
            "Delete the folder plans? That is 2 files. They can be restored for 30 days. Deleting gives back their places among the 2,000 files; their space is freed only once they are deleted permanently, from Deleted."
        );
        assert_eq!(delete.yes(), "Delete 2 files");
        let empty = Ask::Empty {
            files: 3,
            seen_seq: 9,
        };
        assert_eq!(
            empty.question(),
            "Delete all 3 deleted files permanently? Nobody can restore them after this. Their space is freed now. Files deleted after you opened this list stay, and so do other people's personal files."
        );
        assert_eq!(empty.yes(), "Empty deleted files");
        let versions = Ask::PurgeVersions {
            file: ProjectFileId::new("a"),
            path: "plans/a.md".into(),
            version: 7,
        };
        assert_eq!(
            versions.question(),
            "Delete every version of plans/a.md but the newest (version 7)? They can't be shown or restored after this. Their space is freed now."
        );
        assert_eq!(versions.yes(), "Delete old versions");
    }

    #[test]
    fn each_answer_says_only_what_happened() {
        let purge = Ask::Purge {
            file: ProjectFileId::new("a"),
            path: "old.png".into(),
            seen_version: 2,
        };
        let mut body = testkit::example("project_file_purged");
        body["freed_bytes"] = 4300.into();
        assert_eq!(
            said(&purge, Ok(body)).text,
            "Deleted old.png permanently. 4.2 KiB freed."
        );
        assert_eq!(
            said(&purge, Err((failure(409, "stale", "x"), None))).text,
            "old.png changed since you read it. Nothing was deleted."
        );
        assert_eq!(
            said(&purge, Err((Failure::lost(), None))).text,
            "The server didn't answer, so this may or may not have been deleted. Reading it again."
        );
        assert_eq!(
            said(&purge, Err((failure(403, "not_allowed", "No."), None))).text,
            "No. Nothing was deleted."
        );
        let empty = Ask::Empty {
            files: 2,
            seen_seq: 9,
        };
        let mut body = testkit::example("project_emptied");
        body["files"] = 0.into();
        assert_eq!(
            said(&empty, Ok(body)).text,
            "No deleted file was left to delete. Nothing was freed."
        );
        let s = said(
            &empty,
            Err((
                failure(
                    403,
                    "not_allowed",
                    "Only an admin empties a project's deleted files.",
                ),
                None,
            )),
        );
        assert_eq!(
            (s.tone, s.text.as_str()),
            (
                Tone::Stop,
                "Only an admin empties a project's deleted files. Nothing was deleted."
            )
        );
    }

    #[test]
    fn a_files_delete_says_each_file_and_keeps_the_refused_ones_ticked() {
        let files = vec![
            (
                ProjectFileId::new("a"),
                "plans/a.md".into(),
                Some("s".into()),
            ),
            (
                ProjectFileId::new("b"),
                "plans/b.md".into(),
                Some("t".into()),
            ),
        ];
        let mut sp = Space::of(ProjectId::new("p"));
        sp.selected = files.iter().map(|(id, _, _)| id.clone()).collect();
        sp.ask(Ask::Delete {
            what: "2 selected files".into(),
            files: files.clone(),
        });
        sp.sent(5);
        assert!(sp.busy());
        let body = serde_json::json!({"results": [
            {"id": "a", "file": testkit::example("local.project_files")["files"][0], "error": null},
            {"id": "b", "file": null, "error": {"error": {"code": "stale", "message": "This file changed since you saw it. It was not deleted."}}},
        ]});
        // An answer to another request is not this one's.
        assert_eq!(sp.answered(4, Ok(body.clone()), 9), None);
        assert!(sp.answered(5, Ok(body), 9).is_some());
        assert!(sp.busy(), "busy until the list read after it is shown");
        sp.read(8);
        assert!(sp.busy());
        sp.read(9);
        let Step::Said(s) = &sp.step else {
            panic!("said: {:?}", sp.step)
        };
        assert_eq!(
            s.text,
            "Deleted 1 file from the folder. They are sent to the team, and can be restored from Deleted for 30 days. 1 file not deleted:"
        );
        assert_eq!(
            s.refused,
            ["plans/b.md: This file changed since you saw it. It was not deleted."]
        );
        assert_eq!(s.tone, Tone::Warn);
        assert_eq!(
            sp.selected,
            BTreeSet::from([ProjectFileId::new("b")]),
            "the deleted one leaves the selection"
        );
    }

    #[test]
    fn a_busy_ask_takes_no_other_and_a_lost_core_says_it_may_have_happened() {
        let mut sp = Space::of(ProjectId::new("p"));
        sp.ask(Ask::Empty {
            files: 1,
            seen_seq: 3,
        });
        sp.sent(2);
        sp.ask(Ask::Empty {
            files: 9,
            seen_seq: 9,
        });
        assert!(matches!(sp.step, Step::Sent { generation: 2, .. }));
        sp.cancel();
        assert!(sp.busy(), "a sent ask isn't cancelled");
        // The core went away before answering: nothing to read, said at once.
        sp.answered(2, Err((Failure::lost(), None)), 0);
        let Step::Said(s) = &sp.step else {
            panic!("said")
        };
        assert_eq!(
            s.text,
            "The server didn't answer, so the deleted files may or may not be gone. Reading them again."
        );
    }
}
