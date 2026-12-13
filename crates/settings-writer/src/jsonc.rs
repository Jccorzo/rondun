//! A JSON reader that keeps where everything is, so the writer can insert and remove text without
//! touching any other byte.
//!
//! It reads what the tools accept in their settings files: JSON, plus `//` and `/* */` comments
//! and trailing commas, and an optional UTF-8 byte order mark. It never writes comments or
//! trailing commas of its own. Offsets are byte offsets into the whole file, the mark included.

use std::fmt;

/// A value and the bytes it spans: `start` is its first byte, `end` one past its last.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Object(Vec<Member>),
    Array(Vec<Item>),
    String(String),
    /// The number's text, as written.
    Number(String),
    Bool(bool),
    Null,
}

/// One `"key": value` of an object.
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub key: String,
    /// Where the key's opening quote is.
    pub key_start: usize,
    pub value: Node,
    /// Where the comma after the value is, if there is one.
    pub comma: Option<usize>,
}

/// One value of an array.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub value: Node,
    pub comma: Option<usize>,
}

/// The start of an object's member or an array's item, and the value inside it.
#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    pub start: usize,
    pub value: &'a Node,
    pub comma: Option<usize>,
}

impl Node {
    pub fn as_object(&self) -> Option<&[Member]> {
        match &self.kind {
            Kind::Object(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Item]> {
        match &self.kind {
            Kind::Array(i) => Some(i),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match &self.kind {
            Kind::String(s) => Some(s),
            _ => None,
        }
    }

    /// The member called `key`. With the key twice, the last one, as JavaScript reads it.
    pub fn get(&self, key: &str) -> Option<&Member> {
        self.as_object()?.iter().rev().find(|m| m.key == key)
    }

    /// The entries of an object or an array, in order; nothing for other values.
    pub fn entries(&self) -> Vec<Entry<'_>> {
        match &self.kind {
            Kind::Object(m) => m
                .iter()
                .map(|m| Entry {
                    start: m.key_start,
                    value: &m.value,
                    comma: m.comma,
                })
                .collect(),
            Kind::Array(i) => i
                .iter()
                .map(|i| Entry {
                    start: i.value.start,
                    value: &i.value,
                    comma: i.comma,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Whether `self` holds any string value that contains `text`.
    pub fn mentions(&self, text: &str) -> bool {
        match &self.kind {
            Kind::String(s) => s.contains(text),
            Kind::Object(m) => m
                .iter()
                .any(|m| m.key.contains(text) || m.value.mentions(text)),
            Kind::Array(i) => i.iter().any(|i| i.value.mentions(text)),
            _ => false,
        }
    }
}

/// Why a file couldn't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub at: usize,
    pub what: &'static str,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.what, self.at)
    }
}

impl std::error::Error for ParseError {}

/// The UTF-8 byte order mark.
pub const BOM: &str = "\u{feff}";

/// Reads a whole file: one value, with only whitespace and comments around it.
pub fn parse(text: &str) -> Result<Node, ParseError> {
    let mut p = Parser {
        b: text.as_bytes(),
        text,
        i: if text.starts_with(BOM) { BOM.len() } else { 0 },
        depth: 0,
    };
    p.skip()?;
    let node = p.value()?;
    p.skip()?;
    if p.i != p.b.len() {
        return Err(p.err("text after the value"));
    }
    Ok(node)
}

/// Whether the text from `at` up to `end` holds only whitespace and comments.
pub fn only_space(text: &str, at: usize, end: usize) -> bool {
    let mut p = Parser {
        b: &text.as_bytes()[..end],
        text: &text[..end],
        i: at,
        depth: 0,
    };
    p.skip().is_ok() && p.i == end
}

/// Where the whitespace and comments after `at` end.
pub fn skip_space(text: &str, at: usize) -> usize {
    let mut p = Parser {
        b: text.as_bytes(),
        text,
        i: at,
        depth: 0,
    };
    let _ = p.skip();
    p.i
}

const MAX_DEPTH: usize = 256;

struct Parser<'a> {
    b: &'a [u8],
    text: &'a str,
    i: usize,
    depth: usize,
}

impl Parser<'_> {
    fn err(&self, what: &'static str) -> ParseError {
        ParseError { at: self.i, what }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    /// Skips whitespace and comments.
    fn skip(&mut self) -> Result<(), ParseError> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.i += 1,
                Some(b'/') if self.b.get(self.i + 1) == Some(&b'/') => {
                    while let Some(c) = self.peek() {
                        if c == b'\n' {
                            break;
                        }
                        self.i += 1;
                    }
                }
                Some(b'/') if self.b.get(self.i + 1) == Some(&b'*') => {
                    let start = self.i;
                    self.i += 2;
                    loop {
                        match self.peek() {
                            None => {
                                self.i = start;
                                return Err(self.err("a comment that never ends"));
                            }
                            Some(b'*') if self.b.get(self.i + 1) == Some(&b'/') => {
                                self.i += 2;
                                break;
                            }
                            Some(_) => self.i += 1,
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self) -> Result<Node, ParseError> {
        let start = self.i;
        let kind = match self.peek() {
            Some(b'{') => self.object()?,
            Some(b'[') => self.array()?,
            Some(b'"') => Kind::String(self.string()?),
            Some(b't') => self.word("true", Kind::Bool(true))?,
            Some(b'f') => self.word("false", Kind::Bool(false))?,
            Some(b'n') => self.word("null", Kind::Null)?,
            Some(b'-' | b'0'..=b'9') => self.number()?,
            None => return Err(self.err("the file ends where a value should be")),
            Some(_) => return Err(self.err("not a JSON value")),
        };
        Ok(Node {
            start,
            end: self.i,
            kind,
        })
    }

    fn word(&mut self, w: &str, kind: Kind) -> Result<Kind, ParseError> {
        if self.b[self.i..].starts_with(w.as_bytes()) {
            self.i += w.len();
            Ok(kind)
        } else {
            Err(self.err("not a JSON value"))
        }
    }

    fn number(&mut self) -> Result<Kind, ParseError> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        let digits = |p: &mut Self| {
            let s = p.i;
            while matches!(p.peek(), Some(b'0'..=b'9')) {
                p.i += 1;
            }
            p.i > s
        };
        if !digits(self) {
            return Err(self.err("a number without digits"));
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if !digits(self) {
                return Err(self.err("a number without digits after its point"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !digits(self) {
                return Err(self.err("a number without digits in its exponent"));
            }
        }
        Ok(Kind::Number(self.text[start..self.i].to_string()))
    }

    fn string(&mut self) -> Result<String, ParseError> {
        let start = self.i;
        self.i += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                self.i = start;
                return Err(self.err("a string that never ends"));
            };
            match c {
                b'"' => {
                    self.i += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.i += 1;
                    let e = self
                        .peek()
                        .ok_or_else(|| self.err("a string that never ends"))?;
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&hi)
                                && self.b[self.i..].starts_with(b"\\u")
                            {
                                self.i += 2;
                                let lo = self.hex4()?;
                                0x10000 + ((hi - 0xD800) << 10) + (lo.wrapping_sub(0xDC00) & 0x3FF)
                            } else {
                                hi
                            };
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        _ => return Err(self.err("an unknown escape in a string")),
                    }
                }
                0..0x20 => return Err(self.err("a control character in a string")),
                _ => {
                    // Copy one whole UTF-8 character.
                    let ch = self.text[self.i..].chars().next().unwrap_or('\u{fffd}');
                    out.push(ch);
                    self.i += ch.len_utf8();
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, ParseError> {
        let h = self
            .text
            .get(self.i..self.i + 4)
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .ok_or_else(|| self.err("a bad \\u escape"))?;
        self.i += 4;
        Ok(h)
    }

    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.err("values nested too deep"));
        }
        Ok(())
    }

    fn object(&mut self) -> Result<Kind, ParseError> {
        self.enter()?;
        self.i += 1;
        let mut members: Vec<Member> = Vec::new();
        loop {
            self.skip()?;
            match self.peek() {
                Some(b'}') => {
                    self.i += 1;
                    break;
                }
                Some(b'"') => {
                    if members.last().is_some_and(|m| m.comma.is_none()) {
                        return Err(self.err("a missing comma between members"));
                    }
                    let key_start = self.i;
                    let key = self.string()?;
                    self.skip()?;
                    if self.peek() != Some(b':') {
                        return Err(self.err("a missing colon after a key"));
                    }
                    self.i += 1;
                    self.skip()?;
                    let value = self.value()?;
                    self.skip()?;
                    let comma = if self.peek() == Some(b',') {
                        self.i += 1;
                        Some(self.i - 1)
                    } else {
                        None
                    };
                    members.push(Member {
                        key,
                        key_start,
                        value,
                        comma,
                    });
                }
                None => return Err(self.err("an object that never ends")),
                Some(_) => return Err(self.err("not a key")),
            }
        }
        self.depth -= 1;
        Ok(Kind::Object(members))
    }

    fn array(&mut self) -> Result<Kind, ParseError> {
        self.enter()?;
        self.i += 1;
        let mut items: Vec<Item> = Vec::new();
        loop {
            self.skip()?;
            match self.peek() {
                Some(b']') => {
                    self.i += 1;
                    break;
                }
                None => return Err(self.err("an array that never ends")),
                Some(_) => {
                    if items.last().is_some_and(|i| i.comma.is_none()) {
                        return Err(self.err("a missing comma between items"));
                    }
                    let value = self.value()?;
                    self.skip()?;
                    let comma = if self.peek() == Some(b',') {
                        self.i += 1;
                        Some(self.i - 1)
                    } else {
                        None
                    };
                    items.push(Item { value, comma });
                }
            }
        }
        self.depth -= 1;
        Ok(Kind::Array(items))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_comments_trailing_commas_and_the_mark() {
        let text =
            "\u{feff}{ // a\n \"a\": [1, 2,], /* b */ \"b\": {\"c\": \"x\\\"y\\u00e9\"},\n}\n";
        let v = parse(text).unwrap();
        assert_eq!(v.start, 3);
        let a = v.get("a").unwrap();
        assert_eq!(a.value.as_array().unwrap().len(), 2);
        assert!(a.value.as_array().unwrap()[1].comma.is_some());
        let c = v.get("b").unwrap().value.get("c").unwrap();
        assert_eq!(c.value.as_str(), Some("x\"yé"));
        assert_eq!(&text[v.start..v.end], text[3..].trim_end());
    }

    #[test]
    fn refuses_what_isnt_json() {
        for bad in [
            "",
            "{",
            "{\"a\" 1}",
            "{\"a\": 1 \"b\": 2}",
            "[1 2]",
            "{} {}",
            "/* open",
            "{'a': 1}",
            "\"\u{1}\"",
            "-",
            "1.",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn last_key_wins() {
        let v = parse("{\"a\": 1, \"a\": 2}").unwrap();
        assert_eq!(v.get("a").unwrap().value.kind, Kind::Number("2".into()));
    }
}
