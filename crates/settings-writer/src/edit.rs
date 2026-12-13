//! Inserting our entries into a settings file as text, and taking them out again.
//!
//! Apply inserts each piece at one place and leaves every other byte. Undo first removes each
//! piece's exact text. If a tool rewrote the file with its own spacing since, the exact text is
//! gone; then undo finds our entries by their content and removes those, with the containers we
//! created, and the rest of the file stays as the tool wrote it.

use crate::jsonc::{self, Kind, Node, ParseError};

/// A JSON value we write. Objects keep their key order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum J {
    Obj(Vec<(String, J)>),
    Arr(Vec<J>),
    Str(String),
    Int(i64),
    Bool(bool),
}

impl J {
    pub fn obj<const N: usize>(members: [(&str, J); N]) -> J {
        J::Obj(
            members
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    }

    pub fn str(s: impl Into<String>) -> J {
        J::Str(s.into())
    }

    /// Whether the value read from the file is this one: the same keys with the same values in
    /// any order, the same items in the same order.
    pub fn same_as(&self, node: &Node) -> bool {
        match (self, &node.kind) {
            (J::Str(a), Kind::String(b)) => a == b,
            (J::Int(a), Kind::Number(b)) => b.parse::<i64>().ok() == Some(*a),
            (J::Bool(a), Kind::Bool(b)) => a == b,
            (J::Arr(a), Kind::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same_as(&b.value))
            }
            (J::Obj(a), Kind::Object(b)) => {
                a.len() == b.len()
                    && a.iter().all(|(k, v)| {
                        b.iter().filter(|m| &m.key == k).count() == 1
                            && node.get(k).is_some_and(|m| v.same_as(&m.value))
                    })
            }
            _ => false,
        }
    }
}

/// How a file writes JSON: its line ending, its indent, and whether it is all on one line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    pub newline: &'static str,
    pub unit: String,
    /// `": "` or `":"`, for values written on one line.
    pub colon: &'static str,
    /// `", "` or `","`, for values written on one line.
    pub comma: &'static str,
}

impl Style {
    /// The style of a new file: two spaces and `\n`, as the tools write their own.
    pub fn new_file() -> Style {
        Style {
            newline: "\n",
            unit: "  ".into(),
            colon: ": ",
            comma: ", ",
        }
    }

    /// The style `text` already uses.
    pub fn of(text: &str, root: Option<&Node>) -> Style {
        let newline = match text.find('\n') {
            Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => "\r\n",
            _ => "\n",
        };
        let mut unit = String::from("  ");
        if let Some(root) = root
            && let Some(first) = root.entries().first()
            && starts_line(text, first.start)
        {
            let inner = line_indent(text, first.start);
            let outer = line_indent(text, root.start);
            if inner.len() > outer.len() && inner.starts_with(outer) {
                unit = inner[outer.len()..].to_string();
            }
        }
        let spaced = text.contains("\": ");
        Style {
            newline,
            unit,
            colon: if spaced { ": " } else { ":" },
            // With no comma to copy, follow the colon.
            comma: if text.contains(", ") || (spaced && !text.contains(',')) {
                ", "
            } else {
                ","
            },
        }
    }
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `value` written over several lines, as `JSON.stringify(value, null, unit)` writes it, its
/// first line starting after `indent`.
pub fn pretty(value: &J, indent: &str, style: &Style) -> String {
    let inner = format!("{indent}{}", style.unit);
    match value {
        J::Str(s) => quote(s),
        J::Int(n) => n.to_string(),
        J::Bool(b) => b.to_string(),
        J::Arr(items) if items.is_empty() => "[]".into(),
        J::Obj(members) if members.is_empty() => "{}".into(),
        J::Arr(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|v| format!("{}{inner}{}", style.newline, pretty(v, &inner, style)))
                .collect();
            format!("[{}{}{indent}]", parts.join(","), style.newline)
        }
        J::Obj(members) => {
            let parts: Vec<String> = members
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{}{inner}{}: {}",
                        style.newline,
                        quote(k),
                        pretty(v, &inner, style)
                    )
                })
                .collect();
            format!("{{{}{}{indent}}}", parts.join(","), style.newline)
        }
    }
}

/// `value` on one line.
pub fn compact(value: &J, style: &Style) -> String {
    match value {
        J::Str(s) => quote(s),
        J::Int(n) => n.to_string(),
        J::Bool(b) => b.to_string(),
        J::Arr(items) => {
            let parts: Vec<String> = items.iter().map(|v| compact(v, style)).collect();
            format!("[{}]", parts.join(style.comma))
        }
        J::Obj(members) => {
            let parts: Vec<String> = members
                .iter()
                .map(|(k, v)| format!("{}{}{}", quote(k), style.colon, compact(v, style)))
                .collect();
            format!("{{{}}}", parts.join(style.comma))
        }
    }
}

/// Where the line holding byte `at` starts.
fn line_start(text: &str, at: usize) -> usize {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    if start == 0 && text.starts_with(jsonc::BOM) {
        jsonc::BOM.len()
    } else {
        start
    }
}

/// The spaces and tabs that start the line holding byte `at`.
fn line_indent(text: &str, at: usize) -> &str {
    let start = line_start(text, at);
    let rest = &text[start..];
    let n = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    &rest[..n]
}

/// Whether only spaces and tabs come before byte `at` on its line.
fn starts_line(text: &str, at: usize) -> bool {
    text[line_start(text, at)..at]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

/// One entry to add to a container: a member (with its key) of an object, or an item of an array.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEntry {
    pub key: Option<String>,
    pub value: J,
}

/// Text to insert at a byte offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Insertion {
    pub at: usize,
    pub text: String,
}

/// The text that adds `entries` at the end of `container`, in the file's own style.
pub fn insert_entries(
    text: &str,
    container: &Node,
    entries: &[NewEntry],
    style: &Style,
) -> Insertion {
    let open = container.start;
    let close = container.end - 1;
    let existing = container.entries();
    // On one line when the container is, unless it is an empty one that is the whole file
    // (`{}`): that one opens up like a new file.
    let whole_file = text.trim().trim_start_matches(jsonc::BOM).len() == container.end - open;
    let one_line = !text[open..container.end].contains('\n')
        && (!existing.is_empty() || (!text.trim_end().contains('\n') && !whole_file));
    let render_one = |e: &NewEntry, indent: &str| -> String {
        let v = if one_line {
            compact(&e.value, style)
        } else {
            pretty(&e.value, indent, style)
        };
        match &e.key {
            Some(k) if one_line => format!("{}{}{v}", quote(k), style.colon),
            Some(k) => format!("{}: {v}", quote(k)),
            None => v,
        }
    };
    let Some(last) = existing.last() else {
        if one_line {
            let parts: Vec<String> = entries.iter().map(|e| render_one(e, "")).collect();
            return Insertion {
                at: open + 1,
                text: parts.join(style.comma),
            };
        }
        let outer = line_indent(text, open);
        let inner = format!("{outer}{}", style.unit);
        let parts: Vec<String> = entries
            .iter()
            .map(|e| format!("{}{inner}{}", style.newline, render_one(e, &inner)))
            .collect();
        let mut body = parts.join(",");
        if !text[open + 1..close].contains('\n') {
            body.push_str(style.newline);
            body.push_str(outer);
        }
        return Insertion {
            at: open + 1,
            text: body,
        };
    };
    if one_line {
        let parts: Vec<String> = entries.iter().map(|e| render_one(e, "")).collect();
        let joined = parts.join(style.comma);
        let space = style.comma.trim_start_matches(',');
        return match last.comma {
            Some(c) => Insertion {
                at: c + 1,
                text: format!("{space}{joined},"),
            },
            None => Insertion {
                at: last.value.end,
                text: format!("{}{joined}", style.comma),
            },
        };
    }
    let indent = if starts_line(text, last.start) {
        line_indent(text, last.start).to_string()
    } else {
        format!("{}{}", line_indent(text, open), style.unit)
    };
    match last.comma {
        Some(c) => {
            // A trailing comma stays a trailing comma: ours go after it, and after a comment
            // that ends its line.
            let mut at = c + 1;
            let rest = &text[at..close];
            let spaces = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            if rest[spaces..].starts_with("//") {
                let line_end = rest.find('\n').map_or(close, |i| at + i);
                at = if text[..line_end].ends_with('\r') {
                    line_end - 1
                } else {
                    line_end
                };
            }
            let parts: String = entries
                .iter()
                .map(|e| format!("{}{indent}{},", style.newline, render_one(e, &indent)))
                .collect();
            Insertion { at, text: parts }
        }
        None => {
            let parts: String = entries
                .iter()
                .map(|e| format!(",{}{indent}{}", style.newline, render_one(e, &indent)))
                .collect();
            Insertion {
                at: last.value.end,
                text: parts,
            }
        }
    }
}

/// The bytes to delete to take entry `index` out of `container`, with its comma.
pub fn entry_range(container: &Node, index: usize) -> (usize, usize) {
    let entries = container.entries();
    let e = entries[index];
    if entries.len() == 1 {
        return (container.start + 1, container.end - 1);
    }
    if index + 1 < entries.len() {
        return (e.start, entries[index + 1].start);
    }
    let prev = entries[index - 1];
    match (e.comma, prev.comma) {
        (Some(c), Some(p)) => (p + 1, c + 1),
        _ => (prev.value.end, e.value.end),
    }
}

/// Applies insertions made against the same text, from the last offset to the first.
pub fn apply(text: &str, insertions: &[Insertion]) -> String {
    let mut order: Vec<&Insertion> = insertions.iter().collect();
    order.sort_by_key(|i| std::cmp::Reverse(i.at));
    let mut out = text.to_string();
    for i in order {
        out.insert_str(i.at, &i.text);
    }
    out
}

/// Parses a file's text, or `None` for a file with nothing in it but whitespace.
pub fn read(text: &str) -> Result<Option<Node>, ParseError> {
    let body = text.strip_prefix(jsonc::BOM).unwrap_or(text);
    if body.trim().is_empty() {
        return Ok(None);
    }
    jsonc::parse(text).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: &str, value: J) -> NewEntry {
        NewEntry {
            key: Some(key.into()),
            value,
        }
    }

    fn add(text: &str, value: J) -> String {
        let root = jsonc::parse(text).unwrap();
        let style = Style::of(text, Some(&root));
        let ins = insert_entries(text, &root, &[entry("k", value)], &style);
        let out = apply(text, &[ins]);
        jsonc::parse(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
        out
    }

    #[test]
    fn inserts_in_the_files_own_style() {
        assert_eq!(add("{}\n", J::Int(1)), "{\n  \"k\": 1\n}\n");
        assert_eq!(add("{\"a\":1}", J::Int(1)), "{\"a\":1,\"k\":1}");
        assert_eq!(add("{\"a\": 1, }", J::Int(1)), "{\"a\": 1, \"k\": 1, }");
        assert_eq!(
            add("{\r\n\t\"a\": 1\r\n}\r\n", J::Arr(vec![J::Int(2)])),
            "{\r\n\t\"a\": 1,\r\n\t\"k\": [\r\n\t\t2\r\n\t]\r\n}\r\n"
        );
        assert_eq!(
            add("{\n    \"a\": 1, // one\n}\n", J::Int(2)),
            "{\n    \"a\": 1, // one\n    \"k\": 2,\n}\n"
        );
        assert_eq!(add("{\n}\n", J::Int(1)), "{\n  \"k\": 1\n}\n");
    }

    #[test]
    fn removing_an_entry_keeps_the_rest_valid() {
        for (text, index, want) in [
            ("[1, 2, 3]", 1, "[1, 3]"),
            ("[1, 2, 3]", 2, "[1, 2]"),
            ("[1, 2, 3,]", 2, "[1, 2,]"),
            ("[1]", 0, "[]"),
            ("[1, 2]", 0, "[2]"),
        ] {
            let root = jsonc::parse(text).unwrap();
            let (a, b) = entry_range(&root, index);
            let out = format!("{}{}", &text[..a], &text[b..]);
            assert_eq!(out, want);
        }
    }

    #[test]
    fn written_values_read_back_the_same() {
        let v = J::obj([
            ("command", J::str("C:\\Users\\a b\\agent-sync.exe \"q\"")),
            ("args", J::Arr(vec![J::str("hook"), J::str("é")])),
            ("timeout", J::Int(5)),
            ("on", J::Bool(true)),
            ("empty", J::Obj(vec![])),
        ]);
        let style = Style::new_file();
        for text in [pretty(&v, "", &style), compact(&v, &style)] {
            assert!(v.same_as(&jsonc::parse(&text).unwrap()), "{text}");
        }
    }
}
