//! The lines about order in a plan's own file: `Waits for:`, `Part of:` and `Done:`, under its
//! title and before the next heading. The text is the only place they are kept; a store or an
//! answer never holds what they mean, only the lines.
//!
//! What they mean beside the other plans is [`crate::plan_order`]'s.

use core::ops::Range;
use std::collections::HashSet;

use crate::project_file::path_key;
use crate::stop::days_from_civil;

/// What a plan waits for, as one item of a `Waits for:` line says it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Waited {
    /// A plan's file, by a path from the project's top or by its name alone. Without the `./`,
    /// the `#…` and the folders before the project that the file may write.
    Path(String),
    /// `the owner: …`: what the person whose plan it is does.
    Owner(String),
    /// `@ana: …`: what somebody does. `who` is as in the file, with its `@`.
    Named { who: String, what: String },
    /// Any other words, also a person without what they do. Empty when nothing stands behind the
    /// colon.
    Words(String),
}

/// One item of a `Waits for:` line.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Wait {
    /// The item as in the file, with its backticks or as the link it is.
    pub written: String,
    pub what: Waited,
}

/// A line of the order that says nothing rondun can use, by its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ignored {
    /// A `Part of:` without a path.
    PartOf(String),
    /// A `Done:` without a day.
    Done(String),
}

/// What the lines of one plan say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanLines {
    pub waits: Vec<Wait>,
    /// It has `Waits for: nothing`. Beside a wait the wait counts.
    pub nothing: bool,
    /// What a person did last: the note of `Waits for: nothing (done: …)`.
    pub did: Option<String>,
    /// The path of `Part of:`.
    pub part_of: Option<String>,
    /// The day of `Done:`, as `2026-12-24`.
    pub done: Option<String>,
    pub ignored: Vec<Ignored>,
}

/// One change of a plan's lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineChange<'a> {
    /// Adds a wait.
    Wait(&'a Waited),
    /// Takes away every item with one of these texts ([`Wait::written`]).
    NoWait(&'a [String]),
    /// The same, and keeps what was done when nothing else is left to wait for.
    DidIt(&'a [String]),
    PartOf(&'a str),
    NotPartOf,
    /// The day, as `2026-12-24`.
    Done(&'a str),
    NotDone,
}

/// The lines about order in a plan's text, as they stand in it, without their line endings.
pub fn lines(text: &str) -> Vec<String> {
    let head = Head::of(text);
    let lines = head.lines.iter().map(|l| text[l.at.clone()].to_owned());
    lines.collect()
}

/// What such lines say.
pub fn read(lines: &[String]) -> PlanLines {
    say(lines.iter().filter_map(|l| order_line(l)))
}

/// The text with one change. `None`: it says so already.
///
/// Only lines of the order change; every other byte stays. A path or words that can't stand in
/// such a line are read back as something else, so ask [`read`] before the text is saved.
pub fn change(text: &str, c: LineChange<'_>) -> Option<String> {
    let head = Head::of(text);
    let now = say(head.lines.iter().map(|l| (l.key, l.value)));
    match c {
        LineChange::Wait(what) => {
            if now.waits.iter().any(|w| same(&w.what, what)) {
                return None;
            }
            // Where nothing waits, each `Waits for:` says `nothing`, and that is over.
            let over = |l: &Line<'_>| l.key == Key::WaitsFor && now.waits.is_empty();
            Some(head.put(over, &Key::WaitsFor.line(&wait_as_written(what))))
        }
        LineChange::NoWait(written) => head.without(written, false),
        LineChange::DidIt(written) => head.without(written, true),
        LineChange::PartOf(path) => {
            let there = now.part_of.map(|p| path_key(&p)) == Some(path_key(path));
            let new = Key::PartOf.line(&path_as_written(path));
            (!there).then(|| head.put(names_a_whole, &new))
        }
        LineChange::NotPartOf => now.part_of.map(|_| head.leave_out(names_a_whole)),
        LineChange::Done(day) => {
            let there = now.done.as_deref() == Some(day);
            (!there).then(|| head.put(names_a_day, &Key::Done.line(day)))
        }
        LineChange::NotDone => now.done.map(|_| head.leave_out(names_a_day)),
    }
}

/// Whether two waits are for the same thing. Capital letters make no other file.
fn same(a: &Waited, b: &Waited) -> bool {
    match (a, b) {
        (Waited::Path(a), Waited::Path(b)) => path_key(a) == path_key(b),
        _ => a == b,
    }
}

/// A `Part of:` or a `Done:` that says nothing rondun can use is somebody's words: it stays.
fn names_a_whole(line: &Line<'_>) -> bool {
    line.key == Key::PartOf && whole_of(line.value).is_some()
}

fn names_a_day(line: &Line<'_>) -> bool {
    line.key == Key::Done && day_of(line.value).is_some()
}

// ---- The lines in a text ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    WaitsFor,
    PartOf,
    Done,
}

impl Key {
    const ALL: [Key; 3] = [Key::WaitsFor, Key::PartOf, Key::Done];

    fn word(self) -> &'static str {
        match self {
            Key::WaitsFor => "Waits for",
            Key::PartOf => "Part of",
            Key::Done => "Done",
        }
    }

    /// The line as rondun writes it.
    fn line(self, value: &str) -> String {
        format!("{}: {value}", self.word())
    }
}

/// One line of the order.
struct Line<'a> {
    /// Its bytes in the text, without its line ending.
    at: Range<usize>,
    /// Where its line ending ends.
    end: usize,
    key: Key,
    value: &'a str,
}

/// The part of a text where its order stands: from its first line to the first heading after
/// its title. Without a title, to the first heading. Front matter and code don't count.
struct Head<'a> {
    text: &'a str,
    lines: Vec<Line<'a>>,
    /// Where the text begins, behind a byte order mark and front matter.
    top: usize,
    /// Where the line of its title ends.
    title: Option<usize>,
}

impl<'a> Head<'a> {
    fn of(text: &'a str) -> Head<'a> {
        let mut head = Head {
            text,
            lines: Vec::new(),
            top: top(text),
            title: None,
        };
        let mut end = head.top;
        let mut code: Option<(char, usize)> = None;
        // Nothing came yet but empty lines and code, so a heading is the title.
        let mut first = true;
        for whole in text[head.top..].split_inclusive('\n') {
            let start = end;
            end += whole.len();
            let line = whole.trim_end_matches(['\r', '\n']);
            match (code, fence(line)) {
                (Some((mark, long)), found) => {
                    if found.is_some_and(|(m, n, rest)| {
                        m == mark && n >= long && rest.trim().is_empty()
                    }) {
                        code = None;
                    }
                    continue;
                }
                (None, Some((mark, long, _))) => {
                    code = Some((mark, long));
                    continue;
                }
                (None, None) => {}
            }
            if is_heading(line) {
                if head.title.is_some() || !first {
                    break;
                }
                head.title = Some(end);
                continue;
            }
            first &= line.trim().is_empty();
            if let Some((key, value)) = order_line(line) {
                head.lines.push(Line {
                    at: start..start + line.len(),
                    end,
                    key,
                    value,
                });
            }
        }
        head
    }

    /// The text with `new` in the place of the first of these lines, and without the others.
    /// Where there is none, `new` is added.
    fn put(&self, which: impl Fn(&Line<'_>) -> bool, new: &str) -> String {
        let mut left = Some(new);
        let mut edits = Vec::new();
        for line in self.lines.iter().filter(|l| which(l)) {
            edits.push(match left.take() {
                Some(new) => (line.at.clone(), new.to_owned()),
                None => (line.at.start..line.end, String::new()),
            });
        }
        match left {
            Some(new) => self.add(new),
            None => self.edited(&edits),
        }
    }

    fn leave_out(&self, which: impl Fn(&Line<'_>) -> bool) -> String {
        let gone = self.lines.iter().filter(|l| which(l));
        let edits: Vec<_> = gone.map(|l| (l.at.start..l.end, String::new())).collect();
        self.edited(&edits)
    }

    /// Adds a line below the last one of the order. The first one goes under the title, or to
    /// the top, with an empty line around it.
    fn add(&self, new: &str) -> String {
        let nl = self.line_ending();
        let line_at = |at: usize| self.text[at..].split_inclusive('\n').next();
        let first = self.lines.is_empty();
        let last = self.lines.last().map(|l| l.end);
        let mut at = last.or(self.title).unwrap_or(self.top);
        let mut space = first && self.title.is_some();
        if space && let Some(empty) = line_at(at).filter(|l| l.trim().is_empty()) {
            at += empty.len();
            space = false;
        }
        let mut add = String::new();
        let before = self.text[..at].trim_start_matches(BYTE_ORDER_MARK);
        if !before.is_empty() && !before.ends_with('\n') {
            add.push_str(nl);
        }
        if space {
            add.push_str(nl);
        }
        add.push_str(new);
        add.push_str(nl);
        if first && line_at(at).is_some_and(|l| !l.trim().is_empty()) {
            add.push_str(nl);
        }
        self.edited(&[(at..at, add)])
    }

    /// The text without the waits written so. Once no wait is left it says `nothing`, and what
    /// the person did when they ended the last one.
    fn without(&self, written: &[String], did: bool) -> Option<String> {
        let mut gone = Vec::new();
        let mut open = false;
        let mut edits = Vec::new();
        for line in self.lines.iter().filter(|l| l.key == Key::WaitsFor) {
            let Value::Waits(all) = Value::of(line.value) else {
                continue;
            };
            let (out, stay): (Vec<Wait>, Vec<Wait>) =
                all.into_iter().partition(|w| written.contains(&w.written));
            open |= !stay.is_empty();
            if !out.is_empty() {
                edits.push(match stay.as_slice() {
                    [] => (line.at.start..line.end, String::new()),
                    stay => (line.at.clone(), self.written_again(stay)),
                });
                gone.extend(out);
            }
        }
        if gone.is_empty() {
            return None;
        }
        if open {
            return Some(self.edited(&edits));
        }
        let what = gone.into_iter().find_map(|w| match w.what {
            Waited::Owner(what) | Waited::Named { what, .. } | Waited::Words(what) => {
                Some(what).filter(|what| !what.is_empty())
            }
            Waited::Path(_) => None,
        });
        let new = match what.filter(|_| did) {
            Some(what) => Key::WaitsFor.line(&format!("nothing (done: {what})")),
            None => Key::WaitsFor.line("nothing"),
        };
        Some(self.put(|l| l.key == Key::WaitsFor, &new))
    }

    /// What is left of a line with several waits. Two that would read as one on the same line
    /// get a line each.
    fn written_again(&self, waits: &[Wait]) -> String {
        let all: Vec<&str> = waits.iter().map(|w| w.written.as_str()).collect();
        let one = all.join(", ");
        if Value::of(&one) == Value::Waits(waits.to_vec()) {
            return Key::WaitsFor.line(&one);
        }
        let each: Vec<String> = all.iter().map(|w| Key::WaitsFor.line(w)).collect();
        each.join(self.line_ending())
    }

    /// How the first line of the text ends.
    fn line_ending(&self) -> &'static str {
        match self.text.split_inclusive('\n').next() {
            Some(line) if line.ends_with("\r\n") => "\r\n",
            _ => "\n",
        }
    }

    /// The text with each range, in their order, replaced by its text.
    fn edited(&self, edits: &[(Range<usize>, String)]) -> String {
        let mut out = String::with_capacity(self.text.len() + 256);
        let mut from = 0;
        for (at, new) in edits {
            out.push_str(&self.text[from..at.start]);
            out.push_str(new);
            from = at.end;
        }
        out.push_str(&self.text[from..]);
        out
    }
}

const BYTE_ORDER_MARK: char = '\u{feff}';

/// Where a text begins: behind a byte order mark, and behind front matter (`---` in the first
/// line, up to the next `---`).
fn top(text: &str) -> usize {
    let start = text.len() - text.trim_start_matches(BYTE_ORDER_MARK).len();
    let mut end = start;
    for (n, line) in text[start..].split_inclusive('\n').enumerate() {
        end += line.len();
        match (n, line.trim_end() == "---") {
            (0, false) => return start,
            (0, true) | (_, false) => {}
            (_, true) => return end,
        }
    }
    start
}

/// A line without its spaces at the front. Four or more make it code.
fn unindented(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    (line.len() - rest.len() <= 3).then_some(rest)
}

fn is_heading(line: &str) -> bool {
    let line = unindented(line).unwrap_or_default();
    let rest = line.trim_start_matches('#');
    (1..=6).contains(&(line.len() - rest.len()))
        && (rest.is_empty() || rest.starts_with([' ', '\t']))
}

/// The three or more signs that begin or end a block of code, how many there are, and what
/// stands behind them.
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let line = unindented(line)?;
    let mark = line.chars().next().filter(|c| ['`', '~'].contains(c))?;
    let rest = line.trim_start_matches(mark);
    let long = line.len() - rest.len();
    // Three backticks and one more further on are code inside a line.
    (long >= 3 && !(mark == '`' && rest.contains('`'))).then_some((mark, long, rest))
}

/// Which line of the order this is, and what stands behind its colon. It can be an item of a
/// list or a quote. The key or the whole line can stand in stars, underscores or backticks.
fn order_line(line: &str) -> Option<(Key, &str)> {
    let item = unmarked(unindented(line.trim_end())?);
    let Some(mark) = ["**", "__", "*", "_", "`"]
        .into_iter()
        .find(|m| item.starts_with(m))
    else {
        return keyed(item, "");
    };
    let rest = &item[mark.len()..];
    keyed(rest, mark).or_else(|| {
        let whole = rest.strip_suffix(mark);
        // `Waits for: …` in backticks with more behind them is a sentence about such a line.
        if mark == "`" && whole.is_none_or(|w| w.contains('`')) {
            return None;
        }
        keyed(unmarked(whole.unwrap_or(rest)), "")
    })
}

/// A line without the sign of a list or a quote in front of it.
fn unmarked(line: &str) -> &str {
    match line.strip_prefix(['-', '*', '+', '>']) {
        Some(rest) if rest.starts_with(' ') => rest.trim_start_matches(' '),
        _ => line,
    }
}

/// The key, its colon with `mark` before or behind it, and the value.
fn keyed<'a>(line: &'a str, mark: &str) -> Option<(Key, &'a str)> {
    let (key, rest) = Key::ALL
        .into_iter()
        .find_map(|k| Some((k, behind(line, k.word())?)))?;
    let value = match rest.strip_prefix(mark) {
        Some(rest) => rest.trim_start().strip_prefix(':')?,
        None => rest.trim_start().strip_prefix(':')?.strip_prefix(mark)?,
    };
    Some((key, value.trim()))
}

/// What stands behind `word`, in any letter case, at the front of `text`.
fn behind<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let (front, rest) = text.split_at_checked(word.len())?;
    front.eq_ignore_ascii_case(word).then_some(rest)
}

// ---- What a value says ----

fn say<'a>(lines: impl Iterator<Item = (Key, &'a str)>) -> PlanLines {
    let mut out = PlanLines::default();
    let mut seen = HashSet::new();
    for (key, value) in lines {
        match key {
            Key::WaitsFor => match Value::of(value) {
                Value::Nothing(did) => {
                    out.nothing = true;
                    out.did = out.did.or(did);
                }
                Value::Waits(waits) => {
                    let new = waits.into_iter().filter(|w| seen.insert(w.clone()));
                    out.waits.extend(new);
                }
            },
            Key::PartOf => match whole_of(value) {
                Some(path) => out.part_of = out.part_of.or(Some(path)),
                None => out.ignored.push(Ignored::PartOf(value.to_owned())),
            },
            Key::Done => match day_of(value) {
                Some(day) => out.done = out.done.or(Some(day)),
                None => out.ignored.push(Ignored::Done(value.to_owned())),
            },
        }
    }
    out
}

/// What stands behind `Waits for:`.
#[derive(Debug, PartialEq, Eq)]
enum Value {
    /// `nothing`, and what a person did last, when its note says so.
    Nothing(Option<String>),
    /// One wait or more.
    Waits(Vec<Wait>),
}

/// Signs around a word that say nothing about it.
const QUOTES: [char; 5] = ['`', '*', '_', '"', '“'];

impl Value {
    /// The first rule that fits: `nothing`, a person, one path, several paths, words.
    fn of(value: &str) -> Value {
        if let Some(note) = nothing(value) {
            return Value::Nothing(did(note));
        }
        let plain = unquoted(value);
        let one = person(plain).or_else(|| {
            let quoted = plain != value;
            let path = if quoted {
                path_in(plain)
            } else {
                only_path(plain)
            };
            Some(Waited::Path(from_the_top(path?)))
        });
        let waits = match one {
            Some(what) => vec![wait(value, what)],
            None => several(value),
        };
        if waits.is_empty() {
            return Value::Waits(vec![wait(value, words(plain))]);
        }
        Value::Waits(waits)
    }
}

fn wait(written: &str, what: Waited) -> Wait {
    Wait {
        written: written.to_owned(),
        what,
    }
}

/// Words that name neither a plan nor a person's thing. A colon with nothing behind it goes.
fn words(text: &str) -> Waited {
    Waited::Words(text.trim_end_matches(':').trim_end().to_owned())
}

/// The note behind `nothing` or `none`, when that is the first word and no file's name.
fn nothing(value: &str) -> Option<&str> {
    let value = value.trim_start_matches(QUOTES);
    if path_of_word(word(value)).is_some() {
        return None;
    }
    let note = behind(value, "nothing").or_else(|| behind(value, "none"))?;
    (!note.starts_with(char::is_alphanumeric)).then_some(note)
}

/// `(done: order the paper bags)`, with or without its brackets: what a person did last.
fn did(note: &str) -> Option<String> {
    let note = note.trim_start_matches(QUOTES).trim();
    let (open, note) = match note.strip_prefix('(') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, note),
    };
    let what = behind(note, "done:")?;
    let what = what.strip_suffix(')').filter(|_| open).unwrap_or(what);
    Some(what.trim().to_owned()).filter(|w| !w.is_empty())
}

/// `the owner: …` or `@ana: …`. The rest of the line is what they do, whatever stands in it.
fn person(text: &str) -> Option<Waited> {
    const OWNER: [&str; 5] = ["the owner", "the user", "your person", "you", "me"];
    let (who, rest) = match text.strip_prefix('@') {
        Some(name) => {
            let end = name.find(|c: char| c.is_whitespace() || [':', '@', ','].contains(&c))?;
            (Some(&text[..=end]), &name[end..])
        }
        None => (None, OWNER.iter().find_map(|o| behind(text, o))?),
    };
    let what = rest.trim_start().strip_prefix(':')?.trim().to_owned();
    match who {
        _ if what.is_empty() => None,
        Some("@") => None,
        Some(who) => Some(Waited::Named {
            who: who.to_owned(),
            what,
        }),
        None => Some(Waited::Owner(what)),
    }
}

/// Each path in the value, in a link, in backticks or as a word. The rest is a note, but a
/// person's thing beside a path, or words with something behind a colon, are one more wait.
/// None when there is no path.
fn several(value: &str) -> Vec<Wait> {
    let mut out = Vec::new();
    let mut paths = false;
    let mut brackets = 0_usize;
    // Where words outside brackets began, whether the last one ended in a colon, and whether
    // one more came behind that.
    let (mut from, mut colon, mut more) = (None, false, false);
    let mut at = 0;
    while at < value.len() {
        let rest = &value[at..];
        if let Some((long, path)) = path_at(rest) {
            out.extend(from.filter(|_| more).map(|f| beside(&value[f..at])));
            (from, colon, more) = (None, false, false);
            out.push(wait(&rest[..long], Waited::Path(path)));
            paths = true;
            at += long;
            continue;
        }
        let token = match word(rest) {
            "" => &rest[..rest.chars().next().map_or(0, char::len_utf8)],
            word => word,
        };
        at += token.len();
        let says = token.contains(char::is_alphanumeric) && !token.eq_ignore_ascii_case("and");
        match token {
            "(" => brackets += 1,
            ")" => brackets = brackets.saturating_sub(1),
            _ if brackets > 0 || token.trim().is_empty() => {}
            // What came before was a note.
            "," | ";" if !more => (from, colon) = (None, false),
            _ if !says && (from.is_none() || token != ":") => {}
            _ => {
                if from.is_none() {
                    // Both take the rest of the line.
                    if nothing(rest).is_some() {
                        break;
                    }
                    if let Some(what) = person(rest) {
                        out.push(wait(rest, what));
                        break;
                    }
                    from = Some(at - token.len());
                }
                more |= colon;
                colon = token.ends_with(':') && value[at..].starts_with(char::is_whitespace);
            }
        }
    }
    out.extend(from.filter(|_| more).map(|f| beside(&value[f..])));
    if paths { out } else { Vec::new() }
}

/// Words beside a path, without what joins them to the next one.
fn beside(text: &str) -> Wait {
    let joins = |c: char| c.is_whitespace() || [',', ';', '.'].contains(&c);
    let text = text.trim_end_matches(joins);
    let text = match text.rsplit_once(joins) {
        Some((before, last)) if last.eq_ignore_ascii_case("and") => before.trim_end_matches(joins),
        _ => text,
    };
    wait(text, words(text))
}

/// The day at the front of `Done:`, if there is such a day.
fn day_of(value: &str) -> Option<String> {
    let (day, rest) = value.trim_start_matches(QUOTES).split_at_checked(10)?;
    let shape = day.bytes().enumerate().all(|(n, b)| match n {
        4 | 7 => b == b'-',
        _ => b.is_ascii_digit(),
    });
    if !shape || rest.starts_with(char::is_alphanumeric) {
        return None;
    }
    let [year, month, date] = [&day[..4], &day[5..7], &day[8..]].map(str::parse::<u32>);
    days_from_civil(year.ok()?.into(), month.ok()?, date.ok()?).map(|_| day.to_owned())
}

/// The path of `Part of:`: the first one it names.
fn whole_of(value: &str) -> Option<String> {
    let Value::Waits(waits) = Value::of(value) else {
        return None;
    };
    waits.into_iter().find_map(|w| match w.what {
        Waited::Path(path) => Some(path),
        _ => None,
    })
}

// ---- Paths ----

/// The signs that end a word in a value.
const ENDS_WORD: [char; 14] = [
    ',', ';', '(', ')', '`', '<', '>', '[', ']', '"', '“', '”', '*', '|',
];

/// The word at the front of `text`, empty when a sign or a space stands there.
fn word(text: &str) -> &str {
    let end = text.find(|c: char| c.is_whitespace() || ENDS_WORD.contains(&c));
    &text[..end.unwrap_or(text.len())]
}

/// Where each `.md` in `text` ends, in any letter case, that has something in front of it.
fn md_ends(text: &str) -> impl Iterator<Item = usize> {
    let found = text.as_bytes().windows(3).enumerate().skip(1);
    found.filter_map(|(at, w)| w.eq_ignore_ascii_case(b".md").then_some(at + 3))
}

/// The text without one pair of quotes, backticks or stars around it.
fn unquoted(text: &str) -> &str {
    const PAIRS: [(&str, &str); 5] = [
        ("`", "`"),
        ("\"", "\""),
        ("“", "”"),
        ("<", ">"),
        ("**", "**"),
    ];
    let inside = PAIRS.iter().find_map(|(open, close)| {
        let inside = text.strip_prefix(open)?.strip_suffix(close)?;
        (!inside.contains(open) && !inside.contains(close)).then_some(inside.trim())
    });
    inside.unwrap_or(text)
}

/// The path that is all of `text`, spaces and commas included, without `#…` behind it. For a
/// text that stands in quotes or backticks or in a link.
fn path_in(text: &str) -> Option<&str> {
    for end in md_ends(text) {
        let rest = &text[end..];
        if rest.is_empty() || rest.starts_with('#') {
            return Some(&text[..end]);
        }
        // `a.md, b.md` in one pair of backticks.
        if rest.starts_with([',', ';']) || word(rest.trim_start()).eq_ignore_ascii_case("and") {
            return None;
        }
    }
    None
}

/// The same for a text without quotes: `plans/order online.md`, but not `stage 2 of plans/a.md`.
fn only_path(text: &str) -> Option<&str> {
    if text.contains(ENDS_WORD) || md_ends(text).count() != 1 {
        return None;
    }
    let path = path_in(text)?;
    let folder = |word: &str| word.contains(['/', '\\']);
    let first = path.split_whitespace().next()?;
    let last = path.split_whitespace().next_back()?;
    let spaces_in_folder = folder(last) && first != last;
    let joined = || {
        path.split_whitespace()
            .any(|w| w.eq_ignore_ascii_case("and"))
    };
    (!spaces_in_folder || folder(first) && !joined()).then_some(path)
}

/// The path at the front of `text`, and how many bytes it takes there with its link or quotes.
fn path_at(text: &str) -> Option<(usize, String)> {
    // The text from there up to `close`, and where that sign ends.
    let up_to = |from: usize, open: char, close: char| {
        let inside = &text[from..];
        let end = inside.find([open, close])?;
        let closed = inside[end..].starts_with(close);
        closed.then(|| (from + end + 1, inside[..end].trim()))
    };
    let (long, path) = match text.chars().next()? {
        '`' => {
            let (end, inside) = up_to(1, '`', '`')?;
            (end, path_in(inside)?)
        }
        '<' => {
            let (end, inside) = up_to(1, '<', '>')?;
            (end, path_in(inside)?)
        }
        '[' => {
            let (label, _) = up_to(1, '[', ']')?;
            text[label..].strip_prefix('(')?;
            let (end, target) = up_to(label + 1, '(', ')')?;
            (end, path_in(unquoted(target))?)
        }
        _ => path_of_word(word(text))?,
    };
    Some((long, from_the_top(path)))
}

/// The path in a word, and how much of the word belongs to it: `plans/a.md:` or `plans/a.md#x.`
fn path_of_word(word: &str) -> Option<(usize, &str)> {
    md_ends(word).find_map(|end| {
        let rest = &word[end..];
        if rest.starts_with('#') {
            return Some((word.len(), &word[..end]));
        }
        // `a.md.bak` and `a.md-old` are other names.
        let next = rest.trim_start_matches('.').chars().next();
        let goes_on =
            next.is_some_and(|c| c.is_alphanumeric() || ['-', '_', '/', '\\'].contains(&c));
        (!goes_on).then(|| (end, &word[..end]))
    })
}

/// A path as it stands in the project: from the project's top, or the file's name alone.
fn from_the_top(path: &str) -> String {
    let path = path.replace('\\', "/").replace("%20", " ");
    // The folders in which rondun keeps the files of each project.
    let lower = path.to_ascii_lowercase();
    let inside = [".rondun/files/", "rondun/projects/"].iter().find_map(|f| {
        let at = lower.find(f)? + f.len();
        let (_, inside) = path[at..].split_once('/')?;
        Some(inside).filter(|i| !i.is_empty())
    });
    let mut path = inside.unwrap_or(&path);
    while let Some(rest) = path.strip_prefix("./").or_else(|| path.strip_prefix("../")) {
        path = rest;
    }
    path.to_owned()
}

/// A path as it goes into a line: bare, or in backticks when a sign or a space would end it.
fn path_as_written(path: &str) -> String {
    if word(path) == path {
        path.to_owned()
    } else if path.contains('`') {
        format!("<{path}>")
    } else {
        format!("`{path}`")
    }
}

/// What stands behind `Waits for:` for such a wait.
pub(crate) fn wait_as_written(what: &Waited) -> String {
    match what {
        Waited::Path(path) => path_as_written(path),
        Waited::Owner(what) => format!("the owner: {what}"),
        Waited::Named { who, what } => format!("{who}: {what}"),
        Waited::Words(words) => words.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_file::{first_heading, parse_plan_steps, plan_title};

    fn path(p: &str) -> Waited {
        Waited::Path(p.into())
    }

    fn owner(what: &str) -> Waited {
        Waited::Owner(what.into())
    }

    fn named(who: &str, what: &str) -> Waited {
        Waited::Named {
            who: who.into(),
            what: what.into(),
        }
    }

    fn words(text: &str) -> Waited {
        Waited::Words(text.into())
    }

    fn said(text: &str) -> PlanLines {
        read(&lines(text))
    }

    /// What a text says, in one short line: `plans/a.md; the owner: buy; done on 2026-12-24`.
    fn short(text: &str) -> String {
        let l = said(text);
        let waits = l.waits.iter().map(|w| match &w.what {
            Waited::Path(p) => p.clone(),
            Waited::Owner(what) => format!("the owner: {what}"),
            Waited::Named { who, what } => format!("{who}: {what}"),
            Waited::Words(text) => format!("“{text}”"),
        });
        let mut out: Vec<String> = waits.collect();
        out.extend(l.nothing.then(|| "nothing".to_owned()));
        out.extend(l.did.map(|d| format!("did {d}")));
        out.extend(l.part_of.map(|p| format!("part of {p}")));
        out.extend(l.done.map(|d| format!("done on {d}")));
        out.extend(l.ignored.iter().map(|i| match i {
            Ignored::PartOf(v) => format!("no use: part of “{v}”"),
            Ignored::Done(v) => format!("no use: done “{v}”"),
        }));
        out.join("; ")
    }

    /// Each line alone under a title, and what it says.
    fn each_line_says(cases: &[(&str, &str)]) {
        for (line, wanted) in cases {
            assert_eq!(short(&format!("# T\n\n{line}\n")), *wanted, "{line}");
        }
    }

    #[test]
    fn a_wait_names_a_plan() {
        each_line_says(&[
            ("Waits for: plans/price-table.md", "plans/price-table.md"),
            ("waits FOR: plans/a.md", "plans/a.md"),
            ("Waits for : plans/a.md  ", "plans/a.md"),
            ("Waits for:plans/A.MD", "plans/A.MD"),
            ("Waits for: plans/order online.md", "plans/order online.md"),
            (
                "Waits for: plans/bread and butter.md",
                "plans/bread and butter.md",
            ),
            ("Waits for: plans/Q1 work/a.md", "plans/Q1 work/a.md"),
            (
                "Waits for: \"plans/order online.md\"",
                "plans/order online.md",
            ),
            ("Waits for: `plans/a, b (old).md`", "plans/a, b (old).md"),
            ("Waits for: <plans/a`b.md>", "plans/a`b.md"),
            ("Waits for: plans/größe.md", "plans/größe.md"),
            ("Waits for: plans/棚卸し.md。", "plans/棚卸し.md"),
            ("Waits for: plans/#42 fix.md", "plans/#42 fix.md"),
            ("Waits for: nothing-new.md", "nothing-new.md"),
        ]);
    }

    #[test]
    fn a_link_and_a_full_path_name_a_plan() {
        each_line_says(&[
            (
                "Waits for: [Order online](order-online.md)",
                "order-online.md",
            ),
            (
                "Waits for: [Order online](<plans/order online.md>)",
                "plans/order online.md",
            ),
            ("Waits for: [plans/a.md](plans/a.md#round-2)", "plans/a.md"),
            (
                "Waits for: [Order](plans/order%20online.md)",
                "plans/order online.md",
            ),
            ("Waits for: ./plans/a.md", "plans/a.md"),
            ("Waits for: [Shop](../shop.md)", "shop.md"),
            ("Waits for: plans/x.md#Round 2", "plans/x.md"),
            (
                "Waits for: /Users/ana/rondun/projects/shop/personal/plans/prices.md",
                "personal/plans/prices.md",
            ),
            (
                r"Waits for: C:\Users\Ana Lopez\rondun\projects\shop\plans\prices.md",
                "plans/prices.md",
            ),
            (
                "Waits for: .rondun/files/shop/plans/prices.md",
                "plans/prices.md",
            ),
        ]);
    }

    #[test]
    fn a_line_can_name_several_plans_and_the_rest_is_a_note() {
        each_line_says(&[
            (
                "Waits for: plans/a.md, plans/b.md",
                "plans/a.md; plans/b.md",
            ),
            (
                "Waits for: plans/a.md and plans/b.md (the rest is a note)",
                "plans/a.md; plans/b.md",
            ),
            (
                "Waits for: `plans/a.md`, [B](b.md); c.md.",
                "plans/a.md; b.md; c.md",
            ),
            (
                "Waits for: `plans/a.md, plans/b.md`",
                "plans/a.md; plans/b.md",
            ),
            ("Waits for: plans/a.md, plans/a.md", "plans/a.md"),
            ("Waits for: plans/a.md: the whole plan", "plans/a.md"),
            (
                "Waits for: plans/a.md (note: stage 2 is enough)",
                "plans/a.md",
            ),
            ("Waits for: plans/a.md, ready by 10:30", "plans/a.md"),
            ("Waits for: plans/a.md, nothing else: go on", "plans/a.md"),
            ("Waits for: stage 2 of plans/a.md", "plans/a.md"),
            ("Waits for: the new prices (plans/a.md)", "plans/a.md"),
        ]);
    }

    #[test]
    fn a_wait_names_a_person_and_the_whole_rest_is_what_they_do() {
        each_line_says(&[
            (
                "Waits for: the owner: buy, then test it",
                "the owner: buy, then test it",
            ),
            ("Waits for: me: buy a reader", "the owner: buy a reader"),
            (
                "Waits for: Your person: read plans/a.md",
                "the owner: read plans/a.md",
            ),
            (
                "Waits for: the user: buy a reader",
                "the owner: buy a reader",
            ),
            ("Waits for: you: buy a reader", "the owner: buy a reader"),
            (
                "Waits for: @ana: choose the colours, @luis: buy a reader",
                "@ana: choose the colours, @luis: buy a reader",
            ),
            (
                "Waits for: @Zoë-Núñez: a private plan",
                "@Zoë-Núñez: a private plan",
            ),
            (
                "Waits for: `the owner: buy a reader`",
                "the owner: buy a reader",
            ),
            (
                "Waits for: plans/photos.md, the owner: approve the texts",
                "plans/photos.md; the owner: approve the texts",
            ),
            (
                "Waits for: plans/photos.md (soon) and @ana: approve (all) of plans/b.md",
                "plans/photos.md; @ana: approve (all) of plans/b.md",
            ),
            (
                "Waits for: plans/photos.md, the first half, me: approve the texts",
                "plans/photos.md; the owner: approve the texts",
            ),
        ]);
    }

    #[test]
    fn any_other_words_are_a_wait_too() {
        each_line_says(&[
            ("Waits for: the price table", "“the price table”"),
            ("Waits for: \"Shop: phase 2\"", "“Shop: phase 2”"),
            (
                "Waits for: a person: Ana chooses",
                "“a person: Ana chooses”",
            ),
            (
                "Waits for: plans/photos.md, a person: approve the texts",
                "plans/photos.md; “a person: approve the texts”",
            ),
            (
                "Waits for: plans/a.md, the bank: a contract, plans/b.md",
                "plans/a.md; “the bank: a contract”; plans/b.md",
            ),
            ("Waits for:", "“”"),
            (
                "Waits for: the price table, the owner: approve the texts",
                "“the price table, the owner: approve the texts”",
            ),
            ("Waits for: the owner:", "“the owner”"),
            ("Waits for: @ana", "“@ana”"),
        ]);
    }

    #[test]
    fn nothing_is_no_wait_whatever_its_note_names() {
        each_line_says(&[
            ("Waits for: nothing", "nothing"),
            ("Waits for: None.", "nothing"),
            ("Waits for: `nothing`", "nothing"),
            (
                "Waits for: nothing (a bit easier after plans/search.md)",
                "nothing",
            ),
            ("Waits for: nothing, the owner: rest", "nothing"),
            ("Waits for: nothing (everything is done)", "nothing"),
            (
                "Waits for: nothing (done: order the paper bags)",
                "nothing; did order the paper bags",
            ),
            (
                "Waits for: nothing (done: order (big) bags)",
                "nothing; did order (big) bags",
            ),
            (
                "Waits for: nothing done: order bags",
                "nothing; did order bags",
            ),
            ("Waits for: nothing (done: )", "nothing"),
        ]);
    }

    #[test]
    fn a_part_names_one_plan_and_done_a_real_day() {
        each_line_says(&[
            ("Part of: plans/x.md#Round 2", "part of plans/x.md"),
            (
                "Part of: [Shop](plans/spring launch.md)",
                "part of plans/spring launch.md",
            ),
            (
                "Part of: the spring things",
                "no use: part of “the spring things”",
            ),
            ("Part of:", "no use: part of “”"),
            ("Done: 2026-12-24 by hand", "done on 2026-12-24"),
            ("Done: 2028-02-29", "done on 2028-02-29"),
            ("Done: yes", "no use: done “yes”"),
            ("Done: 2026-13-40", "no use: done “2026-13-40”"),
            ("Done: 2026-02-29", "no use: done “2026-02-29”"),
            ("Done: 2026-12-245", "no use: done “2026-12-245”"),
            ("Done: 24 décembre", "no use: done “24 décembre”"),
            ("Done: 2026-12-é", "no use: done “2026-12-é”"),
        ]);
    }

    #[test]
    fn marks_around_the_key_or_the_whole_line_say_nothing() {
        for line in [
            "Waits for: plans/a_b.md",
            "   Waits for: plans/a_b.md",
            "- Waits for: plans/a_b.md",
            "*   Waits for: plans/a_b.md",
            "+ Waits for: plans/a_b.md",
            "> Waits for: plans/a_b.md",
            "`Waits for: plans/a_b.md`",
            "- `Waits for: plans/a_b.md`",
            "`- Waits for: plans/a_b.md`",
            "**Waits for: plans/a_b.md**",
            "__Waits for: plans/a_b.md__",
            "*Waits for: plans/a_b.md*",
            "_Waits for: plans/a_b.md_",
            "**Waits for:** plans/a_b.md",
            "**Waits for**: `plans/a_b.md`",
            "- **Waits for:** **plans/a_b.md**",
            "**Waits for: plans/a_b.md** (all of it)",
            "__Waits for__: plans/a_b.md",
            "*Waits for:* plans/a_b.md",
            "_Waits for_ : plans/a_b.md",
            "`Waits for:` plans/a_b.md",
            "`Waits for`: `plans/a_b.md`",
        ] {
            each_line_says(&[(line, "plans/a_b.md")]);
        }
    }

    #[test]
    fn what_only_looks_like_a_line_is_none() {
        for line in [
            "- [ ] Waits for: plans/a.md",
            "- [x] Done: 2026-12-24",
            "    Waits for: plans/a.md",
            "\tWaits for: plans/a.md",
            "- - Waits for: plans/a.md",
            "1. Waits for: plans/a.md",
            "    `Waits for: plans/a.md`",
            "It waits for: x",
            "Waits for the bank: x",
            "Waits  for: x",
            "Waits for plans/a.md",
            "Part of the shop: x",
            "Donе: 2026-12-24",
            "`Waits for: x` is how such a line begins",
            "Wäits for: x",
            "Waits fö",
        ] {
            assert_eq!(lines(&format!("# T\n\n{line}\n")), [""; 0], "{line}");
        }
    }

    #[test]
    fn the_lines_stand_between_the_title_and_the_next_heading() {
        for (text, wanted) in [
            (
                "# T\n\nWaits for: plans/a.md\nWaits for: plans/b.md\n",
                "plans/a.md; plans/b.md",
            ),
            ("# T\n\nWe sell.\n\nWaits for: plans/a.md", "plans/a.md"),
            ("# T\n\n## A\nWaits for: plans/a.md\n", ""),
            ("# T\nWaits for: a.md\n#### A\nWaits for: b.md\n", "a.md"),
            ("### T\nWaits for: a.md\n# A\nWaits for: b.md\n", "a.md"),
            ("Waits for: plans/a.md\n\n# T\n", "plans/a.md"),
            ("Waits for: a.md\n\n# T\nWaits for: b.md\n", "a.md"),
            ("We sell.\nWaits for: a.md\n## A\nWaits for: b.md\n", "a.md"),
            ("\n\n  # T\nWaits for: a.md\n", "a.md"),
            ("#42 is no heading\nWaits for: a.md\n", "a.md"),
            ("# T\n####### Seven\nWaits for: a.md\n", "a.md"),
            ("Waits for: a.md", "a.md"),
            (
                "\u{feff}# T\nWaits for: a.md\n# A\nWaits for: b.md\n",
                "a.md",
            ),
            ("\u{feff}Waits for: a.md\n", "a.md"),
            (
                "# T\r\n\r\nWaits for: a.md\r\nDone: 2026-12-24\r\n",
                "a.md; done on 2026-12-24",
            ),
            // `nothing` beside a wait: the wait counts, and both are said.
            (
                "# T\nWaits for: nothing\nWaits for: plans/a.md\n",
                "plans/a.md; nothing",
            ),
            (
                "# T\nPart of: plans/x.md\nPart of: plans/y.md\n",
                "part of plans/x.md",
            ),
            (
                "# T\nPart of: the shop\nPart of: plans/y.md\nDone: yes\nDone: 2026-12-24\n",
                "part of plans/y.md; done on 2026-12-24; no use: part of “the shop”; no use: done “yes”",
            ),
            ("", ""),
        ] {
            assert_eq!(short(text), wanted, "{text:?}");
        }
    }

    #[test]
    fn front_matter_and_code_hold_no_lines() {
        for (text, wanted) in [
            ("---\nx: y\n---\n# T\nWaits for: plans/a.md\n", "plans/a.md"),
            (
                "---\r\ndone: 2026-12-24\r\n---\r\n# T\r\nWaits for: a.md\r\n",
                "a.md",
            ),
            (
                "\u{feff}---\nDone: 2026-12-24\n---\nWaits for: a.md\n",
                "a.md",
            ),
            // It is not closed, so it is a line across the page.
            ("---\nWaits for: a.md\n", "a.md"),
            ("# T\n```\nWaits for: plans/a.md\n```\n", ""),
            ("# T\n```\nWaits for: a.md\n```\nWaits for: b.md\n", "b.md"),
            (
                "# T\n~~~text\nWaits for: a.md\n```\nWaits for: b.md\n~~~\nWaits for: c.md\n",
                "c.md",
            ),
            (
                "# T\n````\n```\nWaits for: a.md\n```\n# A\n````\nWaits for: c.md\n",
                "c.md",
            ),
            ("# T\n```\n``` no end\nWaits for: a.md\n", ""),
            ("# T\n```code``` in a line\nWaits for: a.md\n", "a.md"),
            ("```\n# A\n```\n# T\nWaits for: a.md\n", "a.md"),
        ] {
            assert_eq!(short(text), wanted, "{text:?}");
        }
    }

    #[test]
    fn a_line_comes_as_it_stands_and_each_item_as_it_is_written() {
        let text =
            "# T\r\n\r\n- **Waits for:** `plans/a.md`, [B](b.md#x), plans/c.md \r\nDone: soon\r\n";
        assert_eq!(
            lines(text),
            [
                "- **Waits for:** `plans/a.md`, [B](b.md#x), plans/c.md ",
                "Done: soon"
            ]
        );
        let written = |text: &str| -> Vec<String> {
            let waits = said(&format!("# T\n{text}\n")).waits;
            waits.into_iter().map(|w| w.written).collect()
        };
        assert_eq!(
            written("Waits for: `plans/a.md`, [B](b.md#x), c.md (a note), the bank: a contract."),
            [
                "`plans/a.md`",
                "[B](b.md#x)",
                "c.md",
                "the bank: a contract"
            ]
        );
        assert_eq!(written("Waits for: \"a b.md\""), ["\"a b.md\""]);
        assert_eq!(
            written("Waits for: a.md, me: buy, then test"),
            ["a.md", "me: buy, then test"]
        );
        assert_eq!(written("Waits for:"), [""]);
        // Two ways to write one plan are two items: a change must find both.
        assert_eq!(
            written("Waits for: a.md\nWaits for: `a.md`"),
            ["a.md", "`a.md`"]
        );
    }

    /// Lines that aren't of the order can't come here from this rondun, but from another one.
    #[test]
    fn a_line_that_is_none_says_nothing() {
        assert_eq!(
            read(&["We sell.".into(), String::new()]),
            PlanLines::default()
        );
    }

    // ---- Changing a text ----

    fn after(text: &str, c: LineChange<'_>) -> String {
        change(text, c).unwrap_or_else(|| "nothing to do".into())
    }

    #[test]
    fn a_first_line_goes_under_the_title() {
        let a = path("plans/a.md");
        for (text, wanted) in [
            (
                "# Shop\nWe sell.\n",
                "# Shop\n\nWaits for: plans/a.md\n\nWe sell.\n",
            ),
            (
                "# Shop\n\nWe sell.\n",
                "# Shop\n\nWaits for: plans/a.md\n\nWe sell.\n",
            ),
            (
                "# Shop\n\n\nWe sell.\n",
                "# Shop\n\nWaits for: plans/a.md\n\nWe sell.\n",
            ),
            ("# Shop", "# Shop\n\nWaits for: plans/a.md\n"),
            ("# Shop\n", "# Shop\n\nWaits for: plans/a.md\n"),
            ("# Shop\n  ", "# Shop\n  \nWaits for: plans/a.md\n"),
            ("", "Waits for: plans/a.md\n"),
            ("\u{feff}", "\u{feff}Waits for: plans/a.md\n"),
            ("We sell.", "Waits for: plans/a.md\n\nWe sell."),
            (
                "no title\n\n## A\n",
                "Waits for: plans/a.md\n\nno title\n\n## A\n",
            ),
            (
                "\u{feff}no title\n",
                "\u{feff}Waits for: plans/a.md\n\nno title\n",
            ),
            (
                "# Shop\r\n\r\nWe sell.\r\n",
                "# Shop\r\n\r\nWaits for: plans/a.md\r\n\r\nWe sell.\r\n",
            ),
            (
                "# Shop\r\nWe sell.\n",
                "# Shop\r\n\r\nWaits for: plans/a.md\r\n\r\nWe sell.\n",
            ),
            (
                "---\nx: y\n---\n# Shop\n",
                "---\nx: y\n---\n# Shop\n\nWaits for: plans/a.md\n",
            ),
            (
                "---\nx: y\n---\nWe sell.\n",
                "---\nx: y\n---\nWaits for: plans/a.md\n\nWe sell.\n",
            ),
            (
                "---\nx: y\n---\n\nWe sell.\n",
                "---\nx: y\n---\nWaits for: plans/a.md\n\nWe sell.\n",
            ),
            ("---\nx: y\n---", "---\nx: y\n---\nWaits for: plans/a.md\n"),
            (
                "# Shop\n```\nWaits for: plans/a.md\n```\n",
                "# Shop\n\nWaits for: plans/a.md\n\n```\nWaits for: plans/a.md\n```\n",
            ),
        ] {
            assert_eq!(after(text, LineChange::Wait(&a)), wanted, "{text:?}");
        }
    }

    #[test]
    fn a_new_line_goes_below_the_last_one() {
        let a = path("plans/a.md");
        for (text, wanted) in [
            (
                "# Shop\n\nWaits for: plans/b.md\nWe sell.\n",
                "# Shop\n\nWaits for: plans/b.md\nWaits for: plans/a.md\nWe sell.\n",
            ),
            (
                "# Shop\n\n- Part of: plans/b.md\n\nWe sell.\n\nDone: soon",
                "# Shop\n\n- Part of: plans/b.md\n\nWe sell.\n\nDone: soon\nWaits for: plans/a.md\n",
            ),
            (
                "Waits for: b.md\r\n\r\n# Shop\r\n",
                "Waits for: b.md\r\nWaits for: plans/a.md\r\n\r\n# Shop\r\n",
            ),
        ] {
            assert_eq!(after(text, LineChange::Wait(&a)), wanted, "{text:?}");
        }
    }

    #[test]
    fn the_first_wait_takes_the_place_of_nothing() {
        let a = path("plans/a.md");
        for (text, wanted) in [
            (
                "# Shop\n\nWaits for: nothing\n\nWe sell.\n",
                "# Shop\n\nWaits for: plans/a.md\n\nWe sell.\n",
            ),
            (
                "# Shop\r\n- `Waits for: nothing (done: order bags)`\r\nPart of: b.md\r\nWaits for: none",
                "# Shop\r\nWaits for: plans/a.md\r\nPart of: b.md\r\n",
            ),
            // Beside a wait it says nothing already, and stays.
            (
                "# Shop\nWaits for: nothing\nWaits for: b.md\n",
                "# Shop\nWaits for: nothing\nWaits for: b.md\nWaits for: plans/a.md\n",
            ),
        ] {
            assert_eq!(after(text, LineChange::Wait(&a)), wanted, "{text:?}");
        }
    }

    #[test]
    fn a_wait_is_written_so_that_it_reads_the_same() {
        for (what, wanted) in [
            (path("plans/a.md"), "Waits for: plans/a.md"),
            (path("plans/größe.md"), "Waits for: plans/größe.md"),
            (
                path("plans/order online.md"),
                "Waits for: `plans/order online.md`",
            ),
            (path("plans/a,b.md"), "Waits for: `plans/a,b.md`"),
            (path("plans/a (old).md"), "Waits for: `plans/a (old).md`"),
            (path("plans/[a].md"), "Waits for: `plans/[a].md`"),
            (path("plans/a`b.md"), "Waits for: <plans/a`b.md>"),
            (
                owner("buy, then test it"),
                "Waits for: the owner: buy, then test it",
            ),
            (
                named("@Ana", "order two scanners"),
                "Waits for: @Ana: order two scanners",
            ),
            (words("the price table"), "Waits for: the price table"),
        ] {
            let text = after("# Shop\n", LineChange::Wait(&what));
            assert_eq!(text, format!("# Shop\n\n{wanted}\n"));
            assert_eq!(said(&text).waits[0].what, what);
            assert_eq!(change(&text, LineChange::Wait(&what)), None);
        }
        // Capital letters make no other file.
        assert_eq!(
            change(
                "Waits for: Plans/A.md\n",
                LineChange::Wait(&path("plans/a.md"))
            ),
            None
        );
    }

    #[test]
    fn a_wait_goes_and_nothing_stands_in_its_place() {
        let shop = "# Shop\n\nWe sell.\n";
        let cases: &[(&str, &[&str], &str)] = &[
            (
                "# Shop\n\nWaits for: the owner: order the paper bags\n",
                &["the owner: order the paper bags"],
                "# Shop\n\nWaits for: nothing\n",
            ),
            (
                "# Shop\r\n\r\nWaits for: plans/prices.md\r\n",
                &["plans/prices.md"],
                "# Shop\r\n\r\nWaits for: nothing\r\n",
            ),
            (
                "# Shop\n\nWaits for: plans/prices.md, `plans/order online.md` (a note)\n",
                &["plans/prices.md"],
                "# Shop\n\nWaits for: `plans/order online.md`\n",
            ),
            (
                "# Shop\n\n- **Waits for:** `plans/prices.md`\n- Waits for: plans/prices.md\nPart of: plans/shop.md\n",
                &["plans/prices.md", "`plans/prices.md`"],
                "# Shop\n\nWaits for: nothing\nPart of: plans/shop.md\n",
            ),
            ("# Shop\nWaits for:", &[""], "# Shop\nWaits for: nothing"),
            (
                "# Shop\nWaits for: a.md, b.md, me: buy, then test\n",
                &["b.md"],
                "# Shop\nWaits for: a.md, me: buy, then test\n",
            ),
            // One line of `nothing` is enough, and what was done before is not what ended it.
            (
                "# Shop\nWaits for: nothing (done: order bags)\nWaits for: a.md\n",
                &["a.md"],
                "# Shop\nWaits for: nothing\n",
            ),
            // On one line the two would read as one.
            (
                "# Shop\nWaits for: the bank: a contract, a.md, the town: a paper\n",
                &["a.md"],
                "# Shop\nWaits for: the bank: a contract\nWaits for: the town: a paper\n",
            ),
            (shop, &["plans/prices.md"], "nothing to do"),
            ("# Shop\nWaits for: a.md\n", &["b.md"], "nothing to do"),
        ];
        for (text, written, wanted) in cases {
            let written: Vec<String> = written.iter().map(|w| w.to_string()).collect();
            assert_eq!(
                after(text, LineChange::NoWait(&written)),
                *wanted,
                "{text:?}"
            );
        }
    }

    #[test]
    fn what_a_person_did_is_kept_when_nothing_else_is_left() {
        for (text, written, wanted) in [
            (
                "# Shop\n\nWaits for: the owner: order the paper bags\n\nWe sell.\n",
                "the owner: order the paper bags",
                "# Shop\n\nWaits for: nothing (done: order the paper bags)\n\nWe sell.\n",
            ),
            (
                "# Shop\n\nWaits for: the owner: order the paper bags\nWaits for: plans/prices.md\n",
                "the owner: order the paper bags",
                "# Shop\n\nWaits for: plans/prices.md\n",
            ),
            (
                "# Shop\n\nWaits for: plans/prices.md, the owner: approve the texts\n",
                "the owner: approve the texts",
                "# Shop\n\nWaits for: plans/prices.md\n",
            ),
            (
                "Waits for: @ana: say :) to Zoë (twice)",
                "@ana: say :) to Zoë (twice)",
                "Waits for: nothing (done: say :) to Zoë (twice))",
            ),
            (
                "Waits for: nothing (done: buy bags)\nWaits for: me: buy tape\n",
                "me: buy tape",
                "Waits for: nothing (done: buy tape)\n",
            ),
            (
                "# Shop\n\nWaits for: nothing\n",
                "the owner: order the paper bags",
                "nothing to do",
            ),
        ] {
            let written = [written.to_owned()];
            let got = after(text, LineChange::DidIt(&written));
            assert_eq!(got, wanted, "{text:?}");
            assert_eq!(change(&got, LineChange::DidIt(&written)), None);
        }
        assert_eq!(
            said("Waits for: nothing (done: say :) to Zoë (twice))")
                .did
                .as_deref(),
            Some("say :) to Zoë (twice)")
        );
    }

    #[test]
    fn a_plan_becomes_a_part_and_is_none_again() {
        let part = LineChange::PartOf("plans/spring launch.md");
        for (text, wanted) in [
            ("# Shop\n", "# Shop\n\nPart of: `plans/spring launch.md`\n"),
            (
                "# Shop\nWaits for: nothing\n",
                "# Shop\nWaits for: nothing\nPart of: `plans/spring launch.md`\n",
            ),
            (
                "# Shop\r\n- Part of: plans/a.md\r\nDone: 2026-12-24\r\nPart of: plans/b.md\r\n",
                "# Shop\r\nPart of: `plans/spring launch.md`\r\nDone: 2026-12-24\r\n",
            ),
            // Words that name no plan are somebody's, and stay.
            (
                "# Shop\nPart of: the shop\n",
                "# Shop\nPart of: the shop\nPart of: `plans/spring launch.md`\n",
            ),
            ("Part of: Plans/Spring launch.md\n", "nothing to do"),
        ] {
            assert_eq!(after(text, part), wanted, "{text:?}");
        }
        for (text, wanted) in [
            (
                "# Shop\n\nPart of: a.md\nWe sell.\n",
                "# Shop\n\nWe sell.\n",
            ),
            ("# Shop\nPart of: a.md\nPart of: b.md", "# Shop\n"),
            ("# Shop\nPart of: the shop\n", "nothing to do"),
            ("# Shop\n", "nothing to do"),
        ] {
            assert_eq!(after(text, LineChange::NotPartOf), wanted, "{text:?}");
        }
    }

    #[test]
    fn a_plan_is_marked_done_and_not_done_after_all() {
        let day = LineChange::Done("2026-12-24");
        for (text, wanted) in [
            (
                "# Shop\n\nWe sell.\n",
                "# Shop\n\nDone: 2026-12-24\n\nWe sell.\n",
            ),
            (
                "# Shop\nDone: 2026-12-01 by hand\n",
                "# Shop\nDone: 2026-12-24\n",
            ),
            ("# Shop\nDone: 2026-12-24 by hand\n", "nothing to do"),
        ] {
            assert_eq!(after(text, day), wanted, "{text:?}");
        }
        for (text, wanted) in [
            (
                "# Shop\n\n**Done:** 2026-12-24\n\nWe sell.\n",
                "# Shop\n\n\nWe sell.\n",
            ),
            ("# Shop\nDone: soon\n", "nothing to do"),
        ] {
            assert_eq!(after(text, LineChange::NotDone), wanted, "{text:?}");
        }
    }

    // ---- Many made-up texts ----

    /// Throws that look random and are the same in every run.
    struct Dice(u64);

    impl Dice {
        fn throw(&mut self, sides: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 16) as usize % sides
        }

        fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
            from[self.throw(from.len())]
        }
    }

    /// No line of the order; each names `not-this`, so that a test can tell them apart.
    const OTHER_LINES: &[&str] = &[
        "",
        "",
        "  ",
        "Zwei Körbe für Ana, 三つ.",
        "- [ ] Waits for: plans/not-this.md",
        "- [x] (doing) Paint the shelf",
        "- [-] (dropped) Done: 2026-01-01 not-this",
        "    Waits for: plans/not-this.md",
        "It waits for: plans/not-this.md",
        "| Waits for: plans/not-this.md |",
        "```\nWaits for: plans/not-this.md\n~~~\n# not-this\n```",
        "~~~~ md\nPart of: plans/not-this.md\n~~~\n```\n~~~~",
        "#hashtag `code` **bold",
        "Trailing spaces  ",
    ];

    const WAITS: &[&str] = &[
        "plans/a.md",
        "`plans/a.md`",
        "plans/order online.md",
        "`plans/order online.md`",
        "[Größe](größe.md#x)",
        "plans/a.md, plans/b.md and `c, d.md` (a note: x)",
        "plans/b.md, the owner: buy, then (maybe) test it",
        "the bank: a contract, plans/b.md; the town: a paper",
        "the owner: order the paper bags",
        "me: read plans/a.md",
        "@ana: a private plan",
        "@Zoë: drei Dinge, 三つ",
        "the price table",
        "\"Shop: phase 2\"",
        "",
        "nothing",
        "nothing (done: buy tape)",
        "none, plans/a.md",
    ];

    /// A made-up plan and the lines of the order in it.
    fn made_up(dice: &mut Dice) -> (String, Vec<String>) {
        let mut all: Vec<String> = Vec::new();
        let mut order = Vec::new();
        if dice.throw(5) == 0 {
            all.push("---\ntitle: not-this\nWaits for: plans/not-this.md\n---".into());
        }
        let titled = dice.throw(5) > 0;
        if titled {
            all.extend((0..dice.throw(3)).map(|_| String::new()));
            all.push(format!("{} Größe & Shop", "#".repeat(1 + dice.throw(6))));
        } else {
            all.push("Kein Titel, just words.".into());
        }
        for _ in 0..dice.throw(9) {
            if dice.throw(2) == 0 {
                all.push(dice.pick(OTHER_LINES).into());
                continue;
            }
            let (key, value) = match dice.throw(6) {
                0 => (
                    "Part of",
                    dice.pick(&["plans/x.md", "`plans/y z.md`", "the shop", ""]),
                ),
                1 => (
                    "Done",
                    dice.pick(&["2026-12-24", "2026-11-30 by hand", "yes", ""]),
                ),
                _ => ("Waits for", dice.pick(WAITS)),
            };
            let line = match dice.throw(8) {
                0 => format!("**{key}:** {value}"),
                1 => format!("- **{key}**: {value}"),
                2 => format!("> {}: {value}  ", key.to_uppercase()),
                3 => format!("  * _{key}_: {value}"),
                4 if !value.contains('`') => format!("`{key}: {value}`"),
                _ => format!("{key}: {value}"),
            };
            order.push(line.clone());
            all.push(line);
        }
        for _ in 0..dice.throw(3) {
            all.push(format!("{} not-this", "#".repeat(1 + dice.throw(6))));
            all.push("Waits for: plans/not-this.md".into());
            all.push(dice.pick(OTHER_LINES).into());
        }
        let ends: &[&str] = [&["\n"][..], &["\r\n"], &["\n", "\r\n"]][dice.throw(3)];
        let mut text = String::from(dice.pick(&["", "", "", "\u{feff}"]));
        for line in all.join("\n").split('\n') {
            text.push_str(line);
            text.push_str(dice.pick(ends));
        }
        if dice.throw(4) == 0 {
            text.truncate(text.trim_end_matches(['\r', '\n']).len());
        }
        (text, order)
    }

    /// The text without the lines of its order.
    fn rest(text: &str) -> String {
        let mut order = lines(text).into_iter().peekable();
        text.trim_start_matches('\u{feff}')
            .split_inclusive('\n')
            .filter(|l| {
                order
                    .next_if(|o| o == l.trim_end_matches(['\r', '\n']))
                    .is_none()
            })
            .collect()
    }

    /// What a text must say after a change, by what it said before. `None`: it says so already.
    fn wanted(old: &PlanLines, c: LineChange<'_>) -> Option<PlanLines> {
        let mut new = old.clone();
        let without = |new: &mut PlanLines, written: &[String]| -> Vec<Wait> {
            let gone = new.waits.extract_if(.., |w| written.contains(&w.written));
            let gone: Vec<Wait> = gone.collect();
            if new.waits.is_empty() && !gone.is_empty() {
                (new.nothing, new.did) = (true, None);
            }
            gone
        };
        match c {
            LineChange::Wait(what) if new.waits.iter().any(|w| w.what == *what) => {}
            LineChange::Wait(what) => {
                if new.waits.is_empty() {
                    (new.nothing, new.did) = (false, None);
                }
                new.waits.push(Wait {
                    written: wait_as_written(what),
                    what: what.clone(),
                });
            }
            LineChange::NoWait(written) => {
                without(&mut new, written);
            }
            LineChange::DidIt(written) => {
                let gone = without(&mut new, written);
                let did = gone.iter().find_map(|w| match &w.what {
                    Waited::Path(_) => None,
                    Waited::Words(what) if what.is_empty() => None,
                    Waited::Owner(what) | Waited::Named { what, .. } | Waited::Words(what) => {
                        Some(what.clone())
                    }
                });
                if new.waits.is_empty() && !gone.is_empty() {
                    new.did = did;
                }
            }
            LineChange::PartOf(path) => new.part_of = Some(path.into()),
            LineChange::NotPartOf => new.part_of = None,
            LineChange::Done(day) => new.done = Some(day.into()),
            LineChange::NotDone => new.done = None,
        }
        (new != *old).then_some(new)
    }

    /// `new` is `old`, with at most two empty lines more at one place.
    fn only_empty_lines_more(old: &str, new: &str) -> bool {
        let same = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b);
        let same = same.count();
        new.len() >= old.len()
            && new.as_bytes().ends_with(&old.as_bytes()[same..])
            && matches!(
                new[same..new.len() - (old.len() - same)]
                    .replace('\r', "")
                    .as_str(),
                "" | "\n" | "\n\n"
            )
    }

    /// Every kind of change, with some of the waits that are there and one that is not.
    fn try_changes(dice: &mut Dice, text: &str, mut try_one: impl FnMut(usize, LineChange<'_>)) {
        let new = [
            path("plans/new.md"),
            path("personal/plans/größe, (neu).md"),
            path("plans/a.md"),
            owner("buy, then: test it (all)"),
            named("@Zoë", "drei Dinge, plans/b.md"),
        ];
        let mut written: Vec<String> = said(text).waits.into_iter().map(|w| w.written).collect();
        written.retain(|_| dice.throw(2) == 0);
        written.push("plans/not-this.md".into());
        for (n, c) in [
            LineChange::Wait(&new[dice.throw(new.len())]),
            LineChange::NoWait(&written),
            LineChange::DidIt(&written),
            LineChange::PartOf("plans/x.md"),
            LineChange::NotPartOf,
            LineChange::Done("2026-12-24"),
            LineChange::NotDone,
        ]
        .into_iter()
        .enumerate()
        {
            try_one(n, c);
        }
    }

    #[test]
    fn a_change_says_what_was_asked_and_keeps_every_other_byte() {
        let mut dice = Dice(20_261_224);
        let mut changed = [0; 7];
        for _ in 0..5_000 {
            let (text, order) = made_up(&mut dice);
            assert_eq!(lines(&text), order, "{text:?}");
            let old = said(&text);
            try_changes(&mut dice, &text, |n, c| {
                let got = change(&text, c);
                assert_eq!(got.as_deref().map(said), wanted(&old, c), "{c:?} {text:?}");
                let Some(got) = got else { return };
                changed[n] += 1;
                assert_eq!(change(&got, c), None, "twice: {c:?} {text:?}");

                // Every other line of the order stands as it stood, and so does the rest.
                let key = [Key::WaitsFor, Key::PartOf, Key::Done][[0, 0, 0, 1, 1, 2, 2][n]];
                let others = |text: &str| -> Vec<String> {
                    let mut all = lines(text);
                    all.retain(|l| order_line(l).is_some_and(|(k, _)| k != key));
                    all
                };
                assert_eq!(others(&got), others(&text), "{c:?} {text:?}");
                let (before, after) = (rest(&text), rest(&got));
                assert!(
                    only_empty_lines_more(&before, &after),
                    "{c:?} {text:?} {got:?}"
                );
                assert_eq!(got.starts_with('\u{feff}'), text.starts_with('\u{feff}'));
                assert_eq!(parse_plan_steps(&got), parse_plan_steps(&text));
                assert_eq!(first_heading(&got), first_heading(&text));
                let title = |text: &str| plan_title("plans/a.md", Some(text));
                assert_eq!(title(&got), title(&text));
                // A new line ends as the first one does.
                if !text.contains('\r') {
                    assert!(!got.contains('\r'), "{text:?} {got:?}");
                } else if !text.replace("\r\n", "").contains('\n') {
                    assert!(!got.replace("\r\n", "").contains('\n'), "{text:?} {got:?}");
                }
            });
        }
        assert!(changed.iter().all(|n| *n > 500), "{changed:?}");
    }

    /// Signs that mean something in a line or around it, in any order.
    #[test]
    fn a_text_of_odd_signs_can_be_read_and_changed() {
        const SIGNS: &str = "Waits for:|Waits for: |Part of: |Done: |plans/a.md|b.md|.md|#|# |\n|\n|\
            \r\n|\r| |, |;|:|`|**|*|_|(|)|[|](|]|<|>|\"|“|”|é|三|\u{feff}|\u{a0}|- |> |the owner: |\
            @ana: |@|nothing|done: | and |---|```|~~~|\\|%20|../|rondun/projects/|2026-12-24|x";
        let signs: Vec<&str> = SIGNS.split('|').collect();
        let mut dice = Dice(42);
        for _ in 0..40_000 {
            let text: String = (0..dice.throw(24)).map(|_| dice.pick(&signs)).collect();
            let old = said(&text);
            try_changes(&mut dice, &text, |_, c| {
                let got = change(&text, c);
                assert_eq!(
                    got.as_deref().map(said),
                    wanted(&old, c),
                    "{c:?} {text:?} {got:?}"
                );
                if let Some(got) = got {
                    assert_eq!(change(&got, c), None, "twice: {c:?} {text:?} {got:?}");
                }
            });
        }
    }

    /// A project file has at most 1 MB. If the time grew with the square of the length, this test
    /// would not end.
    #[test]
    fn a_text_of_a_megabyte_is_read_in_one_pass() {
        let long = |line: &str, sign: &str| {
            let signs = sign.repeat(1_048_576 / sign.len());
            format!("# Shop\n{line}{signs}")
        };
        let names: Vec<String> = (0..120_000).map(|n| format!("{n}.md")).collect();
        for text in [
            long("Waits for: ", "["),
            long("Waits for: ", "[a]("),
            long("Waits for: ", "`"),
            long("Waits for: ", "<"),
            long("Waits for: ", "("),
            long("Waits for: ", "a.md("),
            long("Waits for: ", "a.md, "),
            long("Waits for: ", ".md"),
            long("Waits for: `", ".md  "),
            long("Waits for: a.md ", "é: "),
            long("Waits for: a.md ", "@ana "),
            long("Waits for: a.md ", "the owner"),
            long("", "*"),
            long("", "```\n"),
            long("", "---\n"),
            long("", "Waits for: a.md\n"),
            long("", "We sell é.\n"),
            format!("Waits for: {}", names.join(",")),
            format!("Waits for: {}", names.join("\nWaits for: ")),
        ] {
            let start: String = text.chars().take(40).collect();
            let part = change(&text, LineChange::PartOf("plans/new.md")).unwrap();
            assert_eq!(
                said(&part).part_of.as_deref(),
                Some("plans/new.md"),
                "{start}"
            );
            let mut waits = said(&text).waits.into_iter();
            if let Some(first) = waits.next() {
                let less = change(&text, LineChange::NoWait(&[first.written])).unwrap();
                assert!(said(&less).waits.into_iter().eq(waits), "{start}");
            }
        }
    }
}
