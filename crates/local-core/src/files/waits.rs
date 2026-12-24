//! What waits for a person's yes (`rules::project_file::HeldBack::NotShared`), in the files beside
//! it.
//!
//! What waits is a content, and the store knows each one that a look at the folder found in a file
//! that waits. But the core looks every few seconds. When such a file changes twice between two
//! looks, none sees what it held in between, and a copy of that, or the file itself under a new
//! name, would be a file nobody knows. So a file that is new or changed at the look in which one
//! that waits is no longer as it was is compared with that one's text ([`one_text`]). Only then: a
//! file that shares its text with one that lies still is somebody's work, and goes on.

use super::FilesError;
use super::blobs::Blobs;
use super::scan::{Finding, OnDisk, Scanned};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use store::{FileRow, Store};

/// Told what a look at the folder of `project` found, before it is written down: what the files
/// that wait (`waiting`, of `rows`) hold now waits, also in one still being written, and so does
/// their text in another file.
pub(super) fn beside(
    store: &mut Store,
    project: &str,
    rows: &[FileRow],
    waiting: &HashSet<String>,
    blobs: &Blobs,
    found: &Scanned,
) -> Result<(), FilesError> {
    struct Now<'a> {
        path: &'a str,
        seen: Option<&'a str>,
        disk: &'a OnDisk,
        bytes: Option<&'a [u8]>,
    }
    let settled = found.findings.iter().filter_map(|finding| match finding {
        Finding::Changed { path, seen, disk } => Some(Now {
            path,
            seen: seen.as_deref(),
            disk,
            bytes: None,
        }),
        Finding::Gone { .. } | Finding::FinishPull { .. } => None,
    });
    let early = found.early.iter().map(|e| Now {
        path: &e.path,
        seen: e.seen.as_deref(),
        disk: &e.disk,
        bytes: Some(&e.bytes),
    });
    let changed = settled.chain(early);
    let waits = |path: &str| {
        let row = rows.iter().find(|r| r.on_disk && r.path == path);
        row.filter(|r| waiting.contains(&r.id))
    };
    let (waiting_now, others): (Vec<Now>, Vec<Now>) =
        changed.partition(|f| waits(f.path).is_some());

    let kept = |sha256: Option<&str>| blobs.get(sha256?).ok().map(|bytes| Text::of(&bytes));
    let text = |f: &Now<'_>| match f.bytes {
        Some(bytes) => Some(Text::of(bytes)),
        None => kept(f.disk.sha256.as_deref()),
    };
    // The files that wait and are no longer as the last look found them: their texts then and now.
    let mut moved: Vec<(&str, Vec<Text>)> = Vec::new();
    for f in &waiting_now {
        let texts = [kept(f.seen), text(f)];
        moved.push((f.path, texts.into_iter().flatten().collect()));
        let content = (f.disk.size, f.disk.sha256.as_deref());
        store.wait_along(project, f.path, None, &[content])?;
    }
    for path in &found.gone_paths {
        if let Some(was) = waits(path) {
            let then = kept(was.disk_sha256.as_deref());
            moved.push((path, then.into_iter().collect()));
        }
    }
    if moved.is_empty() {
        return Ok(());
    }
    for f in &others {
        let Some(now) = text(f) else { continue };
        let from = moved
            .iter()
            .find(|(_, texts)| texts.iter().any(|t| one_text(&now, t)));
        let Some((from, _)) = from else { continue };
        // An edit of a file that was much like it before.
        if kept(f.seen).is_some_and(|before| one_text(&now, &before)) {
            continue;
        }
        let content = (f.disk.size, f.disk.sha256.as_deref());
        store.wait_along(project, from, None, &[content])?;
    }
    Ok(())
}

/// A content as its words, and every two and every three of them that follow each other. Each is
/// its hash.
struct Text {
    words: Vec<u64>,
    twos: HashSet<u64>,
    threes: HashSet<u64>,
}

fn hash(value: &(impl Hash + ?Sized)) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

impl Text {
    fn of(bytes: &[u8]) -> Text {
        // A mark of the format alone (`-`, `##`, `|`) is no word.
        let word = |w: &&[u8]| w.iter().any(|c| c.is_ascii_alphanumeric() || !c.is_ascii());
        let words = bytes.split(u8::is_ascii_whitespace).filter(word);
        let words: Vec<u64> = words.map(hash).collect();
        Text {
            twos: words.windows(2).map(hash).collect(),
            threes: words.windows(3).map(hash).collect(),
            words,
        }
    }

    /// Whether at least half of its words stand in `other` too, `run` or more of them in a row.
    fn mostly_in(&self, other: &Text, run: usize) -> bool {
        let there = if run == 2 { &other.twos } else { &other.threes };
        let mut shared = vec![false; self.words.len()];
        for (at, words) in self.words.windows(run).enumerate() {
            if there.contains(&hash(words)) {
                shared[at..at + run].fill(true);
            }
        }
        2 * shared.iter().filter(|s| **s).count() >= self.words.len()
    }
}

/// Whether two contents are one text with changes, or one is a part of the other: at least half of
/// the words of one stand in the other too, in runs of three. In runs of two when both have only a
/// few words. Two texts of one writer about one thing share a quarter that way; a text before and
/// after an edit nearly all.
fn one_text(a: &Text, b: &Text) -> bool {
    let (few, many) = (
        a.words.len().min(b.words.len()),
        a.words.len().max(b.words.len()),
    );
    let run = if many < 12 { 2 } else { 3 };
    few >= 3 && (a.mostly_in(b, run) || b.mostly_in(a, run))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_told_from_another_one() {
        let plan = "# Plan\n\n- Move the parser out of the server.\n- Try it on last week's logs.\n\
                    - Then delete the old one, and its two flags.\n";
        let edited = plan.replace("last week's", "today's") + "- Tell the team.\n";
        let other = "# Plan\n\n- Give the list of people a search box.\n- Try it with the names of \
                     a big team.\n- Then show it to Ben, and to the new people.\n";
        let long = format!("{other}\n{plan}\n{other}");
        for (a, b, one) in [
            (plan, plan, true),
            (plan, &*edited, true),
            // A part of it, and more than it.
            (plan, &plan[..70], true),
            (plan, &*long, true),
            (plan, other, false),
            ("waits for it", "waits for it and more", true),
            ("waits for it", "a new file", false),
            // Too little to say anything.
            ("draft", "draft", false),
            ("", "", false),
        ] {
            let (a_text, b_text) = (Text::of(a.as_bytes()), Text::of(b.as_bytes()));
            assert_eq!(one_text(&a_text, &b_text), one, "{a:?} {b:?}");
            assert_eq!(one_text(&b_text, &a_text), one, "{b:?} {a:?}");
        }
    }
}
