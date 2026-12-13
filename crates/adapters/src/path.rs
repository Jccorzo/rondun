//! Paths from a tool's event: text with a style, never `std::path::Path`, so the same code reads
//! a Windows tool's paths on any system (06, section 2.1). They become repository paths with `/`
//! before claims and the overlap check.

/// How a path is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStyle {
    /// `/` between folders; names compare with case.
    Posix,
    /// `\` or `/` between folders, a drive (`C:`) or a share (`\\server\share`); names compare
    /// without case, as NTFS does by default.
    Windows,
}

impl PathStyle {
    /// The style a path's text shows: a drive letter, a share or any `\` make it Windows.
    pub fn of(text: &str) -> PathStyle {
        let b = text.as_bytes();
        let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
        if drive || text.contains('\\') {
            PathStyle::Windows
        } else {
            PathStyle::Posix
        }
    }
}

/// A path as a tool wrote it, with its style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolPath {
    pub text: String,
    pub style: PathStyle,
}

impl ToolPath {
    /// The path, its style read from its text. A `file://` URL reads as its path.
    pub fn new(text: &str) -> ToolPath {
        let text = text
            .strip_prefix("file://localhost")
            .or_else(|| text.strip_prefix("file://"))
            .unwrap_or(text);
        // `file:///C:/x` gives `/C:/x`.
        let text = match text.as_bytes() {
            [b'/', d, b':', ..] if d.is_ascii_alphabetic() => &text[1..],
            _ => text,
        };
        ToolPath {
            text: text.to_string(),
            style: PathStyle::of(text),
        }
    }

    /// The same text read in a given style, for a relative path joined to a folder of that style.
    pub fn with_style(text: &str, style: PathStyle) -> ToolPath {
        ToolPath {
            text: text.to_string(),
            style,
        }
    }

    /// Where the path starts (`/`, `c:` or `//server/share`) and its names, with `.` dropped and
    /// `..` folded as text: no link is followed. `None` for a relative path.
    fn absolute_parts(&self) -> Option<(String, Vec<&str>)> {
        let t = self.text.as_str();
        match self.style {
            PathStyle::Posix => Some((String::from("/"), fold(t.strip_prefix('/')?.split('/')))),
            PathStyle::Windows => {
                let b = t.as_bytes();
                // `\` and `/` both part names.
                if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
                    // `C:x` is relative to the drive's current folder: not absolute.
                    if !matches!(b.get(2), Some(b'\\' | b'/')) {
                        return None;
                    }
                    let drive = format!("{}:", (b[0] as char).to_ascii_lowercase());
                    Some((drive, fold(t[3..].split(['\\', '/']))))
                } else if t.starts_with("\\\\") || t.starts_with("//") {
                    let mut all = t[2..].split(['\\', '/']).filter(|n| !n.is_empty());
                    let server = all.next()?;
                    let share = all.next()?;
                    Some((format!("//{server}/{share}").to_lowercase(), fold(all)))
                } else {
                    None
                }
            }
        }
    }

    /// Whether the path is absolute in its style.
    pub fn is_absolute(&self) -> bool {
        self.absolute_parts().is_some()
    }

    /// `rel` joined to this folder; an absolute `rel` stays as it is.
    pub fn join(&self, rel: &ToolPath) -> ToolPath {
        if rel.is_absolute() {
            return rel.clone();
        }
        let sep = match self.style {
            PathStyle::Posix => '/',
            PathStyle::Windows => '\\',
        };
        let base = self.text.trim_end_matches(['/', '\\']);
        ToolPath::with_style(&format!("{base}{sep}{}", rel.text), self.style)
    }

    /// The path inside the repository whose top folder is `root`, with `/` between names, such
    /// as `src/main.rs`. A relative path is read from `root`. `None` when the path is outside
    /// the repository, is the root itself, or `~` would need the person's home folder.
    pub fn in_repo(&self, root: &ToolPath) -> Option<String> {
        let b = self.text.as_bytes();
        let drive_relative =
            b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && !self.is_absolute();
        if self.text.starts_with('~') || drive_relative {
            return None;
        }
        let full = root.join(self);
        let (path_start, path) = full.absolute_parts()?;
        let (root_start, top) = root.absolute_parts()?;
        let windows = full.style == PathStyle::Windows || root.style == PathStyle::Windows;
        let same = |a: &str, b: &str| {
            if windows {
                a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
            } else {
                a == b
            }
        };
        if !same(&path_start, &root_start) || path.len() <= top.len() {
            return None;
        }
        if !top.iter().zip(&path).all(|(a, b)| same(a, b)) {
            return None;
        }
        Some(path[top.len()..].join("/"))
    }
}

/// `names` with `.` and empty names dropped and `..` taking away the name before it.
fn fold<'a>(names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    for name in names {
        match name {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            _ => out.push(name),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_repo(path: &str, root: &str) -> Option<String> {
        ToolPath::new(path).in_repo(&ToolPath::new(root))
    }

    #[test]
    fn posix_paths_become_repository_paths() {
        let root = "/Users/someone/work/shop";
        assert_eq!(
            in_repo("/Users/someone/work/shop/src/main.rs", root).as_deref(),
            Some("src/main.rs")
        );
        assert_eq!(
            in_repo("/Users/someone/work/shop/./src/../lib.rs", root).as_deref(),
            Some("lib.rs")
        );
        assert_eq!(in_repo("src/main.rs", root).as_deref(), Some("src/main.rs"));
        assert_eq!(in_repo("./a//b", "/r/").as_deref(), Some("a/b"));
        assert_eq!(
            in_repo("file:///Users/someone/work/shop/a.rs", root).as_deref(),
            Some("a.rs")
        );
        // Outside, the root itself, a sibling with a longer name, or `..` out of it.
        assert_eq!(in_repo("/Users/someone/work/other/a.rs", root), None);
        assert_eq!(in_repo("/Users/someone/work/shop", root), None);
        assert_eq!(in_repo("/Users/someone/work/shopping/a.rs", root), None);
        assert_eq!(in_repo("../other/a.rs", root), None);
        assert_eq!(in_repo("~/x", root), None);
        // Case counts outside Windows.
        assert_eq!(in_repo("/Users/someone/work/Shop/a.rs", root), None);
    }

    #[test]
    fn windows_paths_become_repository_paths_with_slashes() {
        let root = "C:\\Users\\someone\\work\\shop";
        assert_eq!(PathStyle::of(root), PathStyle::Windows);
        assert_eq!(
            in_repo("C:\\Users\\someone\\work\\shop\\src\\Main.rs", root).as_deref(),
            Some("src/Main.rs")
        );
        // Drive letter and names compare without case; the name keeps the case written.
        assert_eq!(
            in_repo("c:/users/SOMEONE/work/shop/src/Main.rs", root).as_deref(),
            Some("src/Main.rs")
        );
        assert_eq!(in_repo("src\\a.rs", root).as_deref(), Some("src/a.rs"));
        assert_eq!(in_repo("src/a.rs", root).as_deref(), Some("src/a.rs"));
        assert_eq!(in_repo("D:\\Users\\someone\\work\\shop\\a.rs", root), None);
        assert_eq!(in_repo("C:a.rs", root).as_deref(), None);
        assert_eq!(
            in_repo("\\\\server\\share\\shop\\a.rs", "\\\\SERVER\\share\\shop").as_deref(),
            Some("a.rs")
        );
        assert_eq!(
            in_repo("file:///C:/Users/someone/work/shop/a.rs", root).as_deref(),
            Some("a.rs")
        );
    }
}
