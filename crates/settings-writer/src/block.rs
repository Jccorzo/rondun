//! A section of ours in a Markdown file a person keeps (`AGENTS.md`, `CLAUDE.md`), between two
//! marker comments. Pure functions of the file's text.
//!
//! The section has versions, oldest first. Adding it puts the newest after a blank line at the
//! end (or first, in a file that doesn't end with a line break), in the file's own line endings,
//! or replaces an older version's exact bytes with the newest. Removing it takes out exactly the
//! bytes a version added, so the file is what it was, byte for byte. A section whose bytes match
//! no version was edited by a person: it is left alone.

/// One marked section and its versions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marked {
    /// The first line, such as `<!-- rondun -->`.
    pub begin: String,
    /// The last line.
    pub end: String,
    /// Each version's text between the markers, oldest first, with `\n` line endings.
    pub versions: Vec<String>,
}

/// Where the section stands in a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// No begin marker.
    Absent,
    /// The newest version, exactly.
    Newest,
    /// An older version, exactly: adding replaces it.
    Older,
    /// A begin marker, but no version's exact bytes: a person edited it.
    Edited,
}

/// The line ending a text uses: `\r\n` if it has any, else `\n`.
pub fn line_ending(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

impl Marked {
    /// Version `i` with markers and `nl` line endings, ending with a line break.
    pub fn block_of(&self, i: usize, nl: &str) -> String {
        let body = self.versions[i].trim_end_matches('\n');
        format!("{}\n{body}\n{}\n", self.begin, self.end).replace('\n', nl)
    }

    /// The newest version's block.
    pub fn newest(&self, nl: &str) -> String {
        self.block_of(self.versions.len() - 1, nl)
    }

    /// Where the section stands in `text`.
    pub fn find(&self, text: &str) -> Found {
        if !text.contains(&self.begin) {
            return Found::Absent;
        }
        let nl = line_ending(text);
        if text.contains(&self.newest(nl)) {
            return Found::Newest;
        }
        let older =
            (0..self.versions.len() - 1).any(|i| text.matches(&self.block_of(i, nl)).count() == 1);
        if older { Found::Older } else { Found::Edited }
    }

    /// `text` with the newest block added, or an older version's block replaced by it. `None`
    /// if the newest is already there, or a block of ours was edited (the person's edit stays).
    pub fn with(&self, text: &str) -> Option<String> {
        let nl = line_ending(text);
        let block = self.newest(nl);
        if text.contains(&self.begin) {
            if text.contains(&block) {
                return None;
            }
            return (0..self.versions.len()).find_map(|i| {
                let old = self.block_of(i, nl);
                (text.matches(&old).count() == 1).then(|| text.replacen(&old, &block, 1))
            });
        }
        Some(if text.is_empty() {
            block
        } else if text.ends_with('\n') {
            format!("{text}{nl}{block}")
        } else {
            format!("{block}{nl}{text}")
        })
    }

    /// `text` without our block (of any version), exactly as it was before; `None` if no
    /// version's block is there once, unchanged. An empty answer: the file held only our block.
    pub fn without(&self, text: &str) -> Option<String> {
        let nl = line_ending(text);
        (0..self.versions.len())
            .rev()
            .find_map(|i| without_block_of(text, &self.block_of(i, nl), nl))
    }
}

fn without_block_of(text: &str, block: &str, nl: &str) -> Option<String> {
    // A file we created. (An empty file that was there before can't be told apart from none,
    // so it goes too.)
    if text == block {
        return Some(String::new());
    }
    let first = format!("{block}{nl}");
    if let Some(rest) = text.strip_prefix(&first)
        && !rest.contains(block)
    {
        return Some(rest.to_owned());
    }
    let appended = format!("{nl}{block}");
    if text.matches(&appended).count() == 1 {
        return Some(text.replacen(&appended, "", 1));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m() -> Marked {
        Marked {
            begin: "<!-- x -->".into(),
            end: "<!-- /x -->".into(),
            versions: vec!["one\n".into(), "two\n".into()],
        }
    }

    #[test]
    fn a_block_is_added_brought_up_to_date_and_removed_byte_for_byte() {
        let m = m();
        for nl in ["\n", "\r\n"] {
            let before = format!("# A{nl}{nl}text{nl}");
            assert_eq!(m.find(&before), Found::Absent);
            let added = m.with(&before).unwrap();
            assert_eq!(m.find(&added), Found::Newest);
            assert_eq!(m.with(&added), None);
            assert_eq!(m.without(&added).unwrap(), before);
            let old = format!("{before}{nl}{}", m.block_of(0, nl));
            assert_eq!(m.find(&old), Found::Older);
            assert_eq!(m.with(&old).unwrap(), added);
            assert_eq!(m.without(&old).unwrap(), before);
            let edited = added.replace("two", "zwei");
            assert_eq!(m.find(&edited), Found::Edited);
            assert_eq!(m.with(&edited), None);
            assert_eq!(m.without(&edited), None);
        }
        assert_eq!(m.without(&m.with("").unwrap()).unwrap(), "");
        let no_last_break = "# A";
        let first = m.with(no_last_break).unwrap();
        assert!(first.starts_with("<!-- x -->"));
        assert_eq!(m.without(&first).unwrap(), no_last_break);
    }
}
