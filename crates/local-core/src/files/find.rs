//! Finding project files for an agent (plan 07, 4.4 and 4.5): what the line at a session's start
//! names besides the folder (the saved plan of the session's work item, files that mention the
//! item, files changed lately), and the `sync_files_search` tool.
//!
//! Both read only, from the store and the blob folder, and only files an agent is pointed to:
//! on disk, not held back, and reachable by the session (`rules::project::agent_reach`). The
//! words and limits are `rules`'.

use super::FilesError;
use super::blobs::Blobs;
use api::project::{FileMatch, FilesSearch, FilesSearchInput};
use rules::project::{Found, Reach, agent_reach, item_label};
use rules::project_file::{self as pf, first_heading, mentions_item};
use rules::{Code, Millis, Refusal};
use std::io::Read as _;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use store::{FileRow, ProjectRow, Store};

/// How long the line waits for what is found before it goes without it.
pub const FIND_WAIT: Duration = Duration::from_millis(300);

/// How many of a project's newest files are looked at for a mention of the item.
pub const MENTION_SCAN: usize = 200;

/// How many are looked at when most of those are gone from the folder.
const GONE_SCAN: usize = 2_000;

/// The start of a file's content, as the blob folder keeps it: at most
/// [`pf::HEADING_READ_BYTES`], read without the rest.
fn start_of(blobs: &Blobs, sha256: &str) -> Option<String> {
    let path = blobs.path(sha256).ok()?;
    let mut buf = Vec::with_capacity(pf::HEADING_READ_BYTES);
    std::fs::File::open(path)
        .ok()?
        .take(pf::HEADING_READ_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    // A cut in the middle of a character loses only that character.
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Whether the file is in the project's folder now. The store knows it from the last scan, and has
/// the files that somebody removed for as long as a person is asked about them.
fn is_there(folder: &Path, f: &FileRow) -> bool {
    let path = platform::long_path(&folder.join(&f.path));
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// The project's files that are in its folder, changed last first, at most [`MENTION_SCAN`]: those of
/// its newest ones, or of [`GONE_SCAN`] when these are too few to name.
fn newest_there(
    store: &mut Store,
    folder: &Path,
    project: &str,
) -> Result<Vec<FileRow>, FilesError> {
    let mut there = Vec::new();
    for limit in [MENTION_SCAN, GONE_SCAN] {
        there = store.recent_files(project, limit)?;
        let is_all = there.len() < limit;
        there.retain(|f| is_there(folder, f));
        if is_all || there.len() > rules::project::FOUND_LIST_MAX {
            break;
        }
    }
    there.truncate(MENTION_SCAN);
    Ok(there)
}

/// What the line names besides the folder, for a session of `project` that holds `item` (the
/// store's id), or none. Every path is in `project`'s folder, and the file is there.
pub fn found(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    item: Option<&str>,
    now: Millis,
) -> Result<Found, FilesError> {
    let folder = super::folder_of(folders, &store.project(project)?);
    let files = newest_there(store, &folder, project)?;
    let recent = files
        .iter()
        .take(rules::project::FOUND_LIST_MAX + 1)
        .map(|f| f.path.clone())
        .collect();
    let Some(item) = item.and_then(|id| store.item(id, now).ok()) else {
        return Ok(Found {
            recent,
            ..Found::default()
        });
    };
    // A plan pulled or written since the last pass is read now, so it is found by its item
    // before that pass ends. Best effort: the pass reads it otherwise.
    let blobs = &Blobs::new(folders);
    let _ = read_plan_items(store, blobs, project);
    let plan = store
        .item_plans(project, &item.id)?
        .into_iter()
        .find(|f| is_there(&folder, f))
        .map(|f| f.path);
    let mut mentions = Vec::new();
    for f in &files {
        if mentions.len() > rules::project::FOUND_LIST_MAX {
            break;
        }
        let named = mentions_item(&f.path, None, item.number, &item.title);
        let said = named
            || f.disk_sha256.as_deref().is_some_and(|sha| {
                start_of(blobs, sha).is_some_and(|text| {
                    mentions_item(&f.path, first_heading(&text), item.number, &item.title)
                })
            });
        if said {
            mentions.push(f.path.clone());
        }
    }
    Ok(Found {
        item: Some(item_label(item.number, &item.title)),
        plan,
        mentions,
        recent,
    })
}

/// Reads the work item each saved plan of `project` names, from its content on disk, wherever
/// that content came from (the scan, a tool, a pull), and keeps it with that content
/// (`Store::note_plan_item`): from then on the plan is found by its item, on any machine that
/// has the file. A plan whose content isn't kept here is read at a later pass. How many were
/// read.
pub fn read_plan_items(
    store: &mut Store,
    blobs: &Blobs,
    project: &str,
) -> Result<usize, FilesError> {
    let mut read = 0;
    for f in store.plans_to_read(project)? {
        let Some(sha) = f.disk_sha256.as_deref() else {
            continue;
        };
        let Some(start) = start_of(blobs, sha) else {
            continue;
        };
        let item = pf::plan_item_of(&f.path, Some(&start));
        if store.note_plan_item(&f.id, sha, item.as_deref())? {
            read += 1;
        }
    }
    Ok(read)
}

/// `find`, given at most `wait`: run on a thread of its own, so a slow store or disk never holds
/// up the line. Nothing found when it isn't done in time, or fails.
pub fn found_within(
    find: impl FnOnce() -> Option<Found> + Send + 'static,
    wait: Duration,
) -> Found {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("files-found".into())
        .spawn(move || {
            let _ = tx.send(find());
        });
    if spawned.is_err() {
        return Found::default();
    }
    rx.recv_timeout(wait).ok().flatten().unwrap_or_default()
}

/// [`found`] with a store connection of its own, opened on the thread [`found_within`] makes.
pub fn found_in_time(
    folders: &platform::Folders,
    project: &str,
    item: Option<&str>,
    now: Millis,
    wait: Duration,
) -> Found {
    let folders = folders.clone();
    let project = project.to_owned();
    let item = item.map(str::to_owned);
    found_within(
        move || {
            let mut store = Store::open(&folders.data().join(store::FILE_NAME)).ok()?;
            found(&mut store, &folders, &project, item.as_deref(), now).ok()
        },
        wait,
    )
}

fn refused(code: Code, message: impl Into<String>) -> FilesError {
    FilesError::Refused(Refusal::with_message(code, message))
}

/// A piece of `line` of at most [`pf::SEARCH_CONTEXT_BYTES`], around byte `at`.
fn around(line: &str, at: usize) -> String {
    let line = line.trim_end_matches(['\r', '\n']);
    let max = pf::SEARCH_CONTEXT_BYTES;
    if line.len() <= max {
        return line.trim().to_owned();
    }
    let at = at.min(line.len());
    let mut start = at.saturating_sub(max / 3);
    let mut end = (start + max).min(line.len());
    start = end.saturating_sub(max);
    while !line.is_char_boundary(start) {
        start += 1;
    }
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[start..end].trim().to_owned()
}

/// `sync_files_search`: the lines that hold `input.text` (letter case ignored), in the files of
/// the repository's project and the places its shortcuts show, newest file first. Only files an
/// agent is pointed to: never another person's personal file (`agent_reach`), never a file held
/// back. The content is the one the store last recorded (the blob of `disk_sha256`).
pub fn search(
    store: &mut Store,
    folders: &platform::Folders,
    repository: &str,
    input: &FilesSearchInput,
    now: Millis,
) -> Result<FilesSearch, FilesError> {
    let text = input.text.trim();
    if text.is_empty() {
        return Err(refused(Code::BadInput, "Give the text to find."));
    }
    if text.len() > pf::SEARCH_TEXT_MAX_BYTES {
        return Err(refused(
            Code::BadInput,
            format!(
                "The text to find is at most {} bytes.",
                pf::SEARCH_TEXT_MAX_BYTES
            ),
        ));
    }
    let limit = match input.limit {
        None => pf::SEARCH_MATCHES,
        Some(n) if n >= 1 => (n as usize).min(pf::SEARCH_MATCHES),
        Some(_) => {
            return Err(refused(Code::BadInput, "The limit is at least 1."));
        }
    };
    let needle = text.to_lowercase();
    let own = super::project_of_repository(store, folders, repository, now)?;
    let scope = store.scope_of(repository)?;
    let mut places: Vec<(ProjectRow, bool)> = vec![(own.clone(), false)];
    for (source, _) in &scope.shortcuts {
        if let Ok(p) = store.project(source)
            && !places.iter().any(|(q, _)| q.id == p.id)
        {
            places.push((p, true));
        }
    }
    if let Some(wanted) = input.project.as_deref() {
        places.retain(|(p, _)| p.name == wanted || p.id == wanted);
        if places.is_empty() {
            return Err(refused(
                Code::NotFound,
                format!("No project {wanted} is reachable from this repository."),
            ));
        }
    }
    let blobs = Blobs::new(folders);
    let mut files: Vec<(FileRow, &ProjectRow, bool)> = Vec::new();
    for (p, read_only) in &places {
        for f in store.recent_files(&p.id, pf::MAX_FILES)? {
            if input.prefix.as_deref().is_some_and(|pre| {
                !rules::project::prefix_covers(pre, &f.path) && !f.path.starts_with(pre)
            }) {
                continue;
            }
            if agent_reach(&scope, &p.id, &f.path) == Reach::None {
                continue;
            }
            files.push((f, p, *read_only));
        }
    }
    let mut matches = Vec::new();
    let mut more = false;
    let mut read: u64 = 0;
    'files: for (f, p, read_only) in files {
        let Some(sha) = f.disk_sha256.as_deref() else {
            continue;
        };
        let size = f.disk_size.unwrap_or_default().max(0) as u64;
        if read + size > pf::SEARCH_READ_BYTES {
            more = true;
            break;
        }
        read += size;
        let Ok(bytes) = blobs.get(sha) else {
            continue;
        };
        let Ok(content) = String::from_utf8(bytes) else {
            continue;
        };
        let mut in_file = 0;
        for (n, line) in content.lines().enumerate() {
            let lower = line.to_lowercase();
            let Some(at) = lower.find(&needle) else {
                continue;
            };
            if matches.len() == limit {
                more = true;
                break 'files;
            }
            if in_file == pf::SEARCH_PER_FILE {
                more = true;
                break;
            }
            in_file += 1;
            matches.push(FileMatch {
                project: p.name.clone(),
                path: f.path.clone(),
                line: n as i64 + 1,
                text: around(line, at),
                read_only,
            });
        }
    }
    Ok(FilesSearch { matches, more })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_line_is_cut_around_the_match() {
        let line = format!("{}needle{}", "a".repeat(400), "b".repeat(400));
        let piece = around(&line, 400);
        assert!(piece.len() <= pf::SEARCH_CONTEXT_BYTES, "{}", piece.len());
        assert!(piece.contains("needle"), "{piece}");
        assert_eq!(around("  short line \n", 3), "short line");
        let wide = "é".repeat(200);
        assert!(around(&wide, 101).len() <= pf::SEARCH_CONTEXT_BYTES);
    }

    #[test]
    fn a_finder_that_is_late_or_fails_finds_nothing() {
        let started = std::time::Instant::now();
        let late = found_within(
            || {
                std::thread::sleep(Duration::from_secs(3));
                Some(Found {
                    plan: Some("personal/plans/p.md".into()),
                    ..Found::default()
                })
            },
            Duration::from_millis(100),
        );
        assert_eq!(late, Found::default());
        assert!(started.elapsed() < Duration::from_secs(1));
        let failed = found_within(|| panic!("a broken store"), Duration::from_secs(1));
        assert_eq!(failed, Found::default());
        let quick = found_within(
            || {
                Some(Found {
                    recent: vec!["a.md".into()],
                    ..Found::default()
                })
            },
            Duration::from_secs(1),
        );
        assert_eq!(quick.recent, ["a.md"]);
    }
}
