//! OpenCode loads a standalone plugin and a local MCP entry.
use super::*;

fn plugin(command: &str) -> String {
    include_str!("opencode.js").replace(
        "__RONDUN_COMMAND__",
        &edit::pretty(&J::str(command), "", &Style::new_file()),
    )
}

fn server(command: &str) -> J {
    J::obj([
        ("type", J::str("local")),
        ("command", J::Arr(vec![J::str(command), J::str("mcp")])),
    ])
}

fn standalone(t: &Target) -> bool {
    t.file.extension().is_some_and(|ext| ext == "js")
}

pub(super) fn found(t: &Target, command: &str, text: &str) -> Result<Found, Unreadable> {
    use PieceInFile::{Absent, Edited, Exact};
    let piece = if text.is_empty() {
        Absent
    } else if standalone(t) {
        if text == plugin(command) {
            Exact
        } else {
            Edited
        }
    } else if let Some(root) = parse(text)? {
        let members = root
            .as_object()
            .ok_or_else(|| Unreadable::WrongShape("Expected a settings object".into()))?;
        if members.iter().filter(|m| m.key == "mcp").count() > 1
            || members.iter().any(|m| {
                matches!(m.key.as_str(), "plugin" | "plugins") && m.value.mentions("rondun.js")
            })
        {
            Edited
        } else if let Some(mcp) = root.get("mcp") {
            let entries = mcp
                .value
                .as_object()
                .ok_or_else(|| Unreadable::WrongShape("Expected an mcp object".into()))?;
            let ours: Vec<_> = entries
                .iter()
                .filter(|m| m.key == OUR_NAME || server(command).same_as(&m.value))
                .collect();
            match ours.as_slice() {
                [] => Absent,
                [m] if m.key == OUR_NAME && server(command).same_as(&m.value) => Exact,
                _ => Edited,
            }
        } else {
            Absent
        }
    } else {
        Absent
    };
    Ok(Found {
        piece,
        switched_off: false,
    })
}

pub(super) fn insert(t: &Target, command: &str, text: &str) -> Result<Insert, Unreadable> {
    let mut created = vec![];
    let insertion = if standalone(t) {
        Insertion {
            at: 0,
            text: plugin(command),
        }
    } else {
        let root = parse(text)?;
        let style = Style::of(text, root.as_ref());
        let item = server(command);
        let group = J::obj([(OUR_NAME, item.clone())]);
        if let Some(root) = root {
            let (parent, key, value) = if let Some(mcp) = root.get("mcp") {
                (&mcp.value, OUR_NAME, item)
            } else {
                created.push(vec!["mcp".into()]);
                (&root, "mcp", group)
            };
            edit::insert_entries(
                text,
                parent,
                &[NewEntry {
                    key: Some(key.into()),
                    value,
                }],
                &style,
            )
        } else {
            created.push(vec!["mcp".into()]);
            Insertion {
                at: if text.starts_with(jsonc::BOM) {
                    jsonc::BOM.len()
                } else {
                    0
                },
                text: edit::pretty(&J::obj([("mcp", group)]), "", &style) + style.newline,
            }
        }
    };
    Ok(Insert {
        after: edit::apply(text, std::slice::from_ref(&insertion)),
        pieces: vec![insertion.text],
        created,
    })
}

pub(super) fn remove(
    t: &Target,
    command: &str,
    text: &str,
    created: Option<&[Vec<String>]>,
) -> Result<String, NotFound> {
    let missing = NotFound { pieces_found: 0 };
    if created.is_none() || !found(t, command, text).is_ok_and(|v| v.piece == PieceInFile::Exact) {
        return Err(missing);
    }
    if standalone(t) {
        return Ok(String::new());
    }
    let root = parse(text).ok().flatten().ok_or(missing.clone())?;
    let mcp = &root.get("mcp").ok_or(missing.clone())?.value;
    let index = mcp
        .as_object()
        .and_then(|ms| ms.iter().position(|m| m.key == OUR_NAME))
        .ok_or(missing)?;
    // A tool may add a schema declaration and reformat the whole file.
    // Remove our empty container only if it has no comments to preserve.
    let (a, b) = if created.is_some_and(|paths| paths.iter().any(|p| p == &["mcp"]))
        && mcp.as_object().is_some_and(|entries| entries.len() == 1)
        && !text[mcp.start..mcp.end].contains("//")
        && !text[mcp.start..mcp.end].contains("/*")
    {
        let group = root
            .as_object()
            .and_then(|ms| ms.iter().position(|m| m.key == "mcp"))
            .ok_or(NotFound { pieces_found: 0 })?;
        edit::entry_range(&root, group)
    } else {
        edit::entry_range(mcp, index)
    };
    let mut out = text.to_owned();
    out.replace_range(a..b, "");
    Ok(out)
}
