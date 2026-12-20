//! What one file gets, what it holds of ours now, and how our entries come out again. Pure
//! functions of the file's text; nothing here reads or writes a file.

mod opencode;
use crate::edit::{self, Insertion, J, NewEntry, Style};
use crate::jsonc::{self, Node};
use crate::tools::{Layout, OUR_NAME, Target};
use rules::setup::PieceInFile;

/// Why a file can't be changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unreadable {
    NotUtf8,
    NotJson(String),
    /// A value we must add to isn't the kind we add to, such as `"hooks": []`.
    WrongShape(String),
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unreadable::NotUtf8 => f.write_str("the file isn't UTF-8 text"),
            Unreadable::NotJson(e) => write!(f, "the file isn't JSON: {e}"),
            Unreadable::WrongShape(e) => f.write_str(e),
        }
    }
}

/// The text of a file, or why it has none we can read.
pub fn text_of(bytes: &[u8]) -> Result<&str, Unreadable> {
    std::str::from_utf8(bytes).map_err(|_| Unreadable::NotUtf8)
}

fn parse(text: &str) -> Result<Option<Node>, Unreadable> {
    edit::read(text).map_err(|e| Unreadable::NotJson(e.to_string()))
}

/// The insertion that connects a tool in one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Insert {
    /// The text after the change.
    pub after: String,
    /// Each inserted text, in the order of the file.
    pub pieces: Vec<String>,
    /// The members we created, as paths of keys from the top. Undo takes them out again when
    /// they are empty.
    pub created: Vec<Vec<String>>,
}

/// The items we add, per event, in the target's order.
fn wanted(t: &Target, command: &str) -> Vec<(&'static str, J)> {
    t.hooks
        .iter()
        .map(|h| (h.event, t.item(h, command)))
        .collect()
}

/// The insertion for `t` into `text` (empty for a file that doesn't exist).
pub fn insert(t: &Target, command: &str, text: &str) -> Result<Insert, Unreadable> {
    if t.agent == rules::session::Agent::OpenCode {
        return opencode::insert(t, command, text);
    }
    let root = parse(text)?;
    let path = t.events_path();
    let events_key = path[0].clone();
    let wants = wanted(t, command);
    let events_obj = |events: &[(&str, J)]| {
        J::Obj(
            events
                .iter()
                .map(|(e, item)| (e.to_string(), J::Arr(vec![item.clone()])))
                .collect(),
        )
    };
    let Some(root) = root else {
        // A new file, or one with only whitespace: our object goes first, the whitespace stays
        // after it.
        let style = Style {
            newline: if text.contains("\r\n") { "\r\n" } else { "\n" },
            ..Style::new_file()
        };
        let mut members = t.new_file_members();
        members.push((events_key.clone(), events_obj(&wants)));
        let mut piece = edit::pretty(&J::Obj(members.clone()), "", &style);
        piece.push_str(style.newline);
        let at = if text.starts_with(jsonc::BOM) {
            jsonc::BOM.len()
        } else {
            0
        };
        let after = edit::apply(
            text,
            &[Insertion {
                at,
                text: piece.clone(),
            }],
        );
        return Ok(Insert {
            after,
            pieces: vec![piece],
            created: members.into_iter().map(|(k, _)| vec![k]).collect(),
        });
    };
    if root.as_object().is_none() {
        return Err(Unreadable::WrongShape(
            "the file's top value isn't an object".into(),
        ));
    }
    let style = Style::of(text, Some(&root));
    let mut insertions = Vec::new();
    let mut created = Vec::new();
    match root.get(&events_key) {
        None => {
            insertions.push(edit::insert_entries(
                text,
                &root,
                &[NewEntry {
                    key: Some(events_key.clone()),
                    value: events_obj(&wants),
                }],
                &style,
            ));
            created.push(vec![events_key.clone()]);
        }
        Some(m) if m.value.as_object().is_none() => {
            return Err(Unreadable::WrongShape(format!(
                "\"{events_key}\" isn't an object"
            )));
        }
        Some(m) => {
            let obj = &m.value;
            let mut missing = Vec::new();
            for (event, item) in &wants {
                match obj.get(event) {
                    None => missing.push((*event, item.clone())),
                    Some(e) if e.value.as_array().is_none() => {
                        return Err(Unreadable::WrongShape(format!(
                            "\"{events_key}\".\"{event}\" isn't a list"
                        )));
                    }
                    Some(e) => insertions.push(edit::insert_entries(
                        text,
                        &e.value,
                        &[NewEntry {
                            key: None,
                            value: item.clone(),
                        }],
                        &style,
                    )),
                }
            }
            if !missing.is_empty() {
                let entries: Vec<NewEntry> = missing
                    .iter()
                    .map(|(e, item)| NewEntry {
                        key: Some(e.to_string()),
                        value: J::Arr(vec![item.clone()]),
                    })
                    .collect();
                insertions.push(edit::insert_entries(text, obj, &entries, &style));
                for (e, _) in &missing {
                    created.push(vec![events_key.clone(), e.to_string()]);
                }
            }
        }
    }
    insertions.sort_by_key(|i| i.at);
    let after = edit::apply(text, &insertions);
    Ok(Insert {
        after,
        pieces: insertions.into_iter().map(|i| i.text).collect(),
        created,
    })
}

/// What a file holds of ours.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub piece: PieceInFile,
    /// All hooks, or our own group, are switched off in the tool.
    pub switched_off: bool,
}

/// How many of our items are at each event, and how many items of ours there are in all.
struct Count {
    per_hook: Vec<usize>,
    ours: usize,
}

fn count(t: &Target, command: &str, root: &Node) -> Count {
    let path = t.events_path();
    let wants = wanted(t, command);
    let Some(obj) = root.get(&path[0]).map(|m| &m.value) else {
        return Count {
            per_hook: vec![0; wants.len()],
            ours: 0,
        };
    };
    let per_hook = wants
        .iter()
        .map(|(event, item)| {
            obj.get(event)
                .and_then(|e| e.value.as_array())
                .map_or(0, |items| {
                    items.iter().filter(|i| item.same_as(&i.value)).count()
                })
        })
        .collect();
    let ours = match t.layout {
        // Our own group: everything in it is ours, apart from its switch.
        Layout::Named => obj
            .as_object()
            .map_or(1, |ms| {
                ms.iter()
                    .filter(|m| m.key != "enabled")
                    .map(|m| m.value.as_array().map_or(1, <[_]>::len))
                    .sum()
            })
            .max(1),
        Layout::Grouped | Layout::Flat => obj.as_object().map_or(0, |ms| {
            ms.iter()
                .filter_map(|m| m.value.as_array())
                .flatten()
                // Ours: it runs rondun's hook with `--agent`. A script that only lives in a
                // folder named rondun isn't.
                .filter(|i| i.value.mentions(OUR_NAME) && i.value.mentions("--agent"))
                .count()
        }),
    };
    Count { per_hook, ours }
}

/// What `text` holds of ours for `t`.
pub fn found(t: &Target, command: &str, text: &str) -> Result<Found, Unreadable> {
    if t.agent == rules::session::Agent::OpenCode {
        return opencode::found(t, command, text);
    }
    let Some(root) = parse(text)? else {
        return Ok(Found {
            piece: PieceInFile::Absent,
            switched_off: false,
        });
    };
    let c = count(t, command, &root);
    let piece = if c.ours == 0 {
        PieceInFile::Absent
    } else if c.per_hook.iter().all(|n| *n == 1) && c.ours == c.per_hook.len() {
        PieceInFile::Exact
    } else {
        PieceInFile::Edited
    };
    let switched_off = match t.layout {
        Layout::Named => root
            .get(OUR_NAME)
            .and_then(|m| m.value.get("enabled"))
            .is_some_and(|m| m.value.kind == jsonc::Kind::Bool(false)),
        Layout::Grouped | Layout::Flat => {
            t.agent == rules::session::Agent::ClaudeCode
                && root
                    .get("disableAllHooks")
                    .is_some_and(|m| m.value.kind == jsonc::Kind::Bool(true))
        }
    };
    Ok(Found {
        piece,
        switched_off,
    })
}

/// How our entries came out of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removed {
    /// Each piece's exact text was found once and removed: the file is byte for byte what it
    /// would be had we never written.
    Exact(String),
    /// The exact text was gone (the tool rewrote the file); our entries were found by content
    /// and removed, with the containers we created.
    ByContent(String),
}

impl Removed {
    pub fn text(&self) -> &str {
        match self {
            Removed::Exact(t) | Removed::ByContent(t) => t,
        }
    }
}

/// Our entries can't be taken out: they were edited, are missing, or are there twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotFound {
    /// How many times our pieces were found; the `pieces_found` of `rules::setup`.
    pub pieces_found: u32,
}

/// Takes out exactly the pieces we inserted, when each is found once and what is left is a
/// file without our entries. (A piece we put into an empty object has no comma of its own; if
/// the person added a member after it since, taking it out would leave `{,`.)
pub fn remove_exact(t: &Target, command: &str, text: &str, pieces: &[String]) -> Option<String> {
    if t.agent == rules::session::Agent::OpenCode
        && !found(t, command, text).is_ok_and(|f| f.piece == PieceInFile::Exact)
    {
        return None;
    }
    let out = cut_pieces(text, pieces)?;
    let clean = found(t, command, &out).is_ok_and(|f| f.piece == PieceInFile::Absent);
    clean.then_some(out)
}

fn cut_pieces(text: &str, pieces: &[String]) -> Option<String> {
    if pieces.is_empty() || pieces.iter().any(|p| text.matches(p.as_str()).count() != 1) {
        return None;
    }
    let mut out = text.to_string();
    for p in pieces {
        let at = out.find(p.as_str())?;
        out.replace_range(at..at + p.len(), "");
    }
    Some(out)
}

/// Takes our entries out by content: each item once, then the created members that are left
/// empty. With `created` unknown (no record of the change), any container our removal leaves
/// empty goes too.
pub fn remove_by_content(
    t: &Target,
    command: &str,
    text: &str,
    created: Option<&[Vec<String>]>,
) -> Result<String, NotFound> {
    if t.agent == rules::session::Agent::OpenCode {
        return opencode::remove(t, command, text, created);
    }
    let not_found = |n| NotFound { pieces_found: n };
    let root = parse(text).ok().flatten().ok_or(not_found(0))?;
    let c = count(t, command, &root);
    if c.ours == 0 {
        return Err(not_found(0));
    }
    if let Some(n) = c.per_hook.iter().find(|n| **n != 1) {
        return Err(not_found(*n as u32));
    }
    if c.ours != c.per_hook.len() {
        return Err(not_found(c.ours as u32));
    }
    let events_key = t.events_path()[0].clone();
    let mut out = text.to_string();
    for (event, item) in wanted(t, command) {
        let root = parse(&out).ok().flatten().ok_or(not_found(0))?;
        let Some(list) = root
            .get(&events_key)
            .and_then(|m| m.value.get(event))
            .map(|m| &m.value)
        else {
            return Err(not_found(0));
        };
        let Some(index) = list
            .as_array()
            .and_then(|items| items.iter().position(|i| item.same_as(&i.value)))
        else {
            return Err(not_found(0));
        };
        let (a, b) = edit::entry_range(list, index);
        out.replace_range(a..b, "");
    }
    // Then the members we created, deepest first, when nothing is left in them.
    let mut paths: Vec<Vec<String>> = match created {
        Some(c) => c.to_vec(),
        None => {
            let mut p: Vec<Vec<String>> = t
                .hooks
                .iter()
                .map(|h| vec![events_key.clone(), h.event.to_string()])
                .collect();
            p.push(vec![events_key.clone()]);
            p
        }
    };
    paths.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for path in paths {
        let root = parse(&out).ok().flatten().ok_or(not_found(0))?;
        let parent = path[..path.len() - 1]
            .iter()
            .try_fold(&root, |node, key| node.get(key).map(|m| &m.value));
        let Some(parent) = parent else {
            continue;
        };
        let last = &path[path.len() - 1];
        let Some(index) = parent
            .as_object()
            .and_then(|ms| ms.iter().rposition(|m| &m.key == last))
        else {
            continue;
        };
        let Some(value) = parent.as_object().map(|ms| &ms[index].value) else {
            continue;
        };
        if hollow(value, t.layout == Layout::Named && path.len() == 1) {
            let (a, b) = edit::entry_range(parent, index);
            out.replace_range(a..b, "");
        }
    }
    // Members a new file starts with (Grok Build's `"version": 1`) go when nothing else is left.
    let companions = t.new_file_members();
    let ours = |k: &str| companions.iter().any(|(c, _)| c == k);
    if only_ours_left(t, &out)
        && created.is_some_and(|c| c.iter().any(|p| p.len() == 1 && ours(&p[0])))
    {
        while let Some(root) = parse(&out).ok().flatten()
            && let Some(index) = root
                .as_object()
                .and_then(|ms| ms.iter().position(|m| ours(&m.key)))
        {
            let (a, b) = edit::entry_range(&root, index);
            out.replace_range(a..b, "");
        }
    }
    Ok(out)
}

/// Whether a value we created holds nothing: empty lists and objects, also nested (the event
/// lists of a `hooks` object we created). Our own named group counts as empty when only its
/// switch is left.
fn hollow(v: &Node, our_group: bool) -> bool {
    match &v.kind {
        jsonc::Kind::Array(items) => items.is_empty(),
        jsonc::Kind::Object(ms) => ms
            .iter()
            .all(|m| (our_group && m.key == "enabled") || hollow(&m.value, false)),
        _ => false,
    }
}

/// Whether a file we created holds nothing but what we created it with, so undo may delete it.
/// A comment is the person's: the members we create hold no `/`, so any `/` left is in one.
pub fn only_ours_left(t: &Target, text: &str) -> bool {
    if text.contains('/') {
        return false;
    }
    match parse(text) {
        Ok(None) => true,
        Ok(Some(root)) => root.as_object().is_some_and(|ms| {
            ms.iter().all(|m| {
                t.new_file_members()
                    .iter()
                    .any(|(k, v)| *k == m.key && v.same_as(&m.value))
            })
        }),
        Err(_) => false,
    }
}
