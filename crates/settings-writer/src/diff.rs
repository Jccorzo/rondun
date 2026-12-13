//! The lines a change adds and removes, with a little context, for the preview.

/// One line of a diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Same(usize, String),
    Added(usize, String),
    Removed(usize, String),
    /// Lines left out between two changes.
    Gap,
}

fn lines(text: &str) -> Vec<&str> {
    let text = text.strip_prefix(crate::jsonc::BOM).unwrap_or(text);
    if text.is_empty() {
        return Vec::new();
    }
    text.split_inclusive('\n')
        .map(|l| l.trim_end_matches(['\n', '\r']))
        .collect()
}

/// The diff from `before` to `after`, with `context` unchanged lines around each change. Line
/// numbers are those of `after` for added and same lines, of `before` for removed ones.
pub fn diff(before: &str, after: &str, context: usize) -> Vec<Line> {
    let a = lines(before);
    let b = lines(after);
    // Common start and end first, so the table below covers only the changed middle.
    let mut start = 0;
    while start < a.len() && start < b.len() && a[start] == b[start] {
        start += 1;
    }
    let mut end = 0;
    while end < a.len() - start
        && end < b.len() - start
        && a[a.len() - 1 - end] == b[b.len() - 1 - end]
    {
        end += 1;
    }
    let am = &a[start..a.len() - end];
    let bm = &b[start..b.len() - end];
    let mut all: Vec<Line> = Vec::new();
    for (i, l) in a[..start].iter().enumerate() {
        all.push(Line::Same(i + 1, l.to_string()));
    }
    if am.len() * bm.len() > 4_000_000 {
        // Too large to align: show the middle as removed, then added.
        for (i, l) in am.iter().enumerate() {
            all.push(Line::Removed(start + i + 1, l.to_string()));
        }
        for (i, l) in bm.iter().enumerate() {
            all.push(Line::Added(start + i + 1, l.to_string()));
        }
    } else {
        // Longest common subsequence of the middle.
        let (n, m) = (am.len(), bm.len());
        let mut t = vec![0u32; (n + 1) * (m + 1)];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                t[i * (m + 1) + j] = if am[i] == bm[j] {
                    t[(i + 1) * (m + 1) + j + 1] + 1
                } else {
                    t[(i + 1) * (m + 1) + j].max(t[i * (m + 1) + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && am[i] == bm[j] {
                all.push(Line::Same(start + j + 1, bm[j].to_string()));
                i += 1;
                j += 1;
            } else if i < n && (j == m || t[(i + 1) * (m + 1) + j] >= t[i * (m + 1) + j + 1]) {
                all.push(Line::Removed(start + i + 1, am[i].to_string()));
                i += 1;
            } else {
                all.push(Line::Added(start + j + 1, bm[j].to_string()));
                j += 1;
            }
        }
    }
    for k in 0..end {
        let j = b.len() - end + k;
        all.push(Line::Same(j + 1, b[j].to_string()));
    }
    // Keep only the context around changes.
    let changed: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, l)| !matches!(l, Line::Same(..)))
        .map(|(i, _)| i)
        .collect();
    let near = |i: usize| changed.iter().any(|c| c.abs_diff(i) <= context);
    let mut out = Vec::new();
    let mut skipped = false;
    for (i, l) in all.into_iter().enumerate() {
        if near(i) {
            if skipped && !out.is_empty() {
                out.push(Line::Gap);
            }
            skipped = false;
            out.push(l);
        } else {
            skipped = true;
        }
    }
    out
}

/// The diff as text: `+` added, `-` removed, two spaces for context, `…` for a gap.
pub fn render(lines: &[Line]) -> String {
    let mut out = String::new();
    for l in lines {
        match l {
            Line::Same(n, t) => out.push_str(&format!("{n:>5}   {t}\n")),
            Line::Added(n, t) => out.push_str(&format!("{n:>5} + {t}\n")),
            Line::Removed(n, t) => out.push_str(&format!("{n:>5} - {t}\n")),
            Line::Gap => out.push_str("      …\n"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_what_changed_with_context() {
        let before = "{\n  \"a\": 1\n}\n";
        let after = "{\n  \"a\": 1,\n  \"b\": 2\n}\n";
        assert_eq!(
            diff(before, after, 1),
            vec![
                Line::Same(1, "{".into()),
                Line::Removed(2, "  \"a\": 1".into()),
                Line::Added(2, "  \"a\": 1,".into()),
                Line::Added(3, "  \"b\": 2".into()),
                Line::Same(4, "}".into()),
            ]
        );
        assert_eq!(diff("", "{}\n", 0), vec![Line::Added(1, "{}".into())]);
    }
}
