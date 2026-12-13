//! Saved hook events of each tool (plan 01, section 5), read from `crates/testkit/hooks/` at run
//! time. Each file is one event as the tool sends it, with where it came from and what the
//! adapter must make of it:
//!
//! - `source`: `recorded` (a real run of the tool), `documented` (written from the tool's
//!   reference, because the tool couldn't run here without changing the person's own settings),
//!   or `derived` (a recorded event changed by hand, such as Windows paths);
//! - `note`: the tool's version and how it ran, or which page it was written from;
//! - `agent_flag` and `event_arg`: what the hook line passes, `hook <event_arg> --agent <agent_flag>`;
//! - `env`: the variables the hook sees that matter;
//! - `input`: the JSON on the hook's stdin;
//! - `expect`: `{"ignored": true}`, or the common event's fields the adapter must read.
//!
//! Paths are a made-up person's (`/Users/someone/…`): no sample holds anything real.

use std::path::{Path, PathBuf};

/// One saved hook event.
#[derive(Clone, Debug)]
pub struct Sample {
    /// The folder and file name, such as `claude-code/pre-tool-use-edit`.
    pub name: String,
    pub source: String,
    pub note: String,
    pub agent_flag: String,
    pub event_arg: String,
    pub env: Vec<(String, String)>,
    /// The bytes on stdin, as the tool writes them (one line of JSON).
    pub input: Vec<u8>,
    pub expect: serde_json::Value,
}

impl Sample {
    /// The value of a variable the hook sees, for `adapters`' `env` argument.
    pub fn var(&self, name: &str) -> Option<String> {
        self.env
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    }

    /// The input as JSON, to change a field in a test.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.input).expect("a sample's input is JSON")
    }
}

/// The folder of the samples.
pub fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("hooks")
}

/// Every sample, sorted by name.
pub fn samples() -> Vec<Sample> {
    let mut out = Vec::new();
    let mut dirs: Vec<_> = std::fs::read_dir(folder())
        .expect("crates/testkit/hooks exists")
        .map(|e| e.expect("a readable entry").path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .expect("a readable folder")
            .map(|e| e.expect("a readable entry").path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        files.sort();
        for file in files {
            out.push(read(&dir, &file));
        }
    }
    out
}

/// One sample by name, such as `claude-code/pre-tool-use-edit`.
pub fn sample(name: &str) -> Sample {
    samples()
        .into_iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no hook sample named {name}"))
}

fn read(dir: &Path, file: &Path) -> Sample {
    let text = std::fs::read_to_string(file).expect("a readable sample");
    let doc: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: not JSON: {e}", file.display()));
    let field = |k: &str| {
        doc[k]
            .as_str()
            .unwrap_or_else(|| panic!("{}: `{k}` is missing", file.display()))
            .to_string()
    };
    let env = doc["env"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default();
    let name = format!(
        "{}/{}",
        dir.file_name().unwrap_or_default().to_string_lossy(),
        file.file_stem().unwrap_or_default().to_string_lossy()
    );
    Sample {
        name,
        source: field("source"),
        note: field("note"),
        agent_flag: field("agent_flag"),
        event_arg: field("event_arg"),
        env,
        input: serde_json::to_vec(&doc["input"]).expect("JSON writes"),
        expect: doc["expect"].clone(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_sample_reads_and_says_where_it_came_from() {
        let all = super::samples();
        assert!(all.len() >= 40, "{}", all.len());
        for s in &all {
            assert!(
                ["recorded", "documented", "derived"].contains(&s.source.as_str()),
                "{}",
                s.name
            );
            assert!(!s.note.is_empty(), "{}", s.name);
            assert!(s.expect.is_object(), "{}", s.name);
        }
    }
}
