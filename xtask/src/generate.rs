//! `cargo xtask gen [--check]`: the contract's generated files.

use crate::files::{rel, write_whole};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn pretty(value: &serde_json::Value) -> Vec<u8> {
    let mut s = serde_json::to_string_pretty(value).expect("JSON");
    s.push('\n');
    s.into_bytes()
}

/// Every generated file, by path.
fn wanted(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let contract = root.join("contract");
    let mut files = BTreeMap::new();
    files.insert(
        contract.join("schema.json"),
        pretty(&api::schema::document()),
    );
    for example in api::examples::all() {
        files.insert(
            contract
                .join("examples")
                .join(format!("{}.json", example.name)),
            pretty(&example.json),
        );
    }
    files
}

pub fn run(root: &Path, check: bool) -> Result<(), Vec<String>> {
    let wanted = wanted(root);
    let examples = root.join("contract/examples");
    let present: Vec<PathBuf> = std::fs::read_dir(&examples)
        .map(|dir| {
            dir.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .collect()
        })
        .unwrap_or_default();
    let mut problems = Vec::new();
    for (path, bytes) in &wanted {
        let current = std::fs::read(path).ok();
        if current.as_deref() == Some(bytes.as_slice()) {
            continue;
        }
        if check {
            let what = if current.is_none() {
                "missing"
            } else {
                "stale"
            };
            problems.push(format!(
                "{} is {what}: run `cargo xtask gen` and commit it",
                rel(root, path)
            ));
        } else if let Err(e) = write_whole(path, bytes) {
            problems.push(format!("{}: {e}", rel(root, path)));
        }
    }
    for path in present.iter().filter(|p| !wanted.contains_key(*p)) {
        if check {
            problems.push(format!(
                "{} is not generated any more: run `cargo xtask gen`",
                rel(root, path)
            ));
        } else if let Err(e) = std::fs::remove_file(path) {
            problems.push(format!("{}: {e}", rel(root, path)));
        }
    }
    if problems.is_empty() {
        if !check {
            println!("xtask: {} contract files are current", wanted.len());
        }
        Ok(())
    } else {
        Err(problems)
    }
}
