//! Fakes for tests (06, section 2.1): a clock, the example answers, sample settings files, and
//! later saved hook events of each tool, temporary git repositories and the 16-process race.
//!
//! Only a dev-dependency. Files tests read at run time (saved hook samples) live under this
//! crate, which every scope that uses it includes whole.

pub mod core;
pub mod fake_agent;
pub mod hooks;
pub mod model_server;
pub mod server;

use std::sync::atomic::{AtomicI64, Ordering};

pub use api::examples::{Example, NOW};

/// A clock a test moves by hand. Each home has one clock; tests pass this one's `now` where the
/// code would read the machine's clock or Postgres `now()`.
#[derive(Debug)]
pub struct FakeClock(AtomicI64);

impl FakeClock {
    pub fn at(start: rules::Millis) -> FakeClock {
        FakeClock(AtomicI64::new(start.0))
    }

    pub fn now(&self) -> rules::Millis {
        rules::Millis(self.0.load(Ordering::SeqCst))
    }

    pub fn advance(&self, by: rules::Millis) -> rules::Millis {
        rules::Millis(self.0.fetch_add(by.0, Ordering::SeqCst) + by.0)
    }
}

impl Default for FakeClock {
    fn default() -> FakeClock {
        FakeClock::at(NOW.into())
    }
}

/// Every example answer, the same as `contract/examples/*.json` at this commit.
pub fn examples() -> Vec<Example> {
    api::examples::all()
}

/// One example answer by its name, such as `session.waiting`.
pub fn example(name: &str) -> serde_json::Value {
    examples()
        .into_iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("no example named {name}"))
        .json
}

/// The sample settings files of one tool, by name, sorted: `claude-code`, `antigravity`, `codex`,
/// `grok-desktop` or `grok-terminal`. Shaped like real files: comments, unknown keys, other hooks,
/// CRLF, byte order marks, trailing commas. Kept byte for byte (`settings/.gitattributes`).
pub fn settings_samples(tool: &str) -> Vec<(String, Vec<u8>)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("settings")
        .join(tool);
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| {
            let path = e.expect("a readable folder").path();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (name, std::fs::read(&path).expect("a readable sample"))
        })
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_moves_only_when_told() {
        let clock = FakeClock::default();
        let start = clock.now();
        assert_eq!(
            clock.advance(rules::Millis::MINUTE),
            start + rules::Millis::MINUTE
        );
        assert_eq!(example("session.waiting")["word"], "waiting");
    }

    #[test]
    fn settings_samples_keep_their_bytes() {
        let samples = settings_samples("claude-code");
        assert!(samples.len() > 20);
        let crlf = samples
            .iter()
            .find(|(n, _)| n == "typical.crlf.json")
            .expect("the CRLF sample");
        assert!(crlf.1.windows(2).any(|w| w == b"\r\n"));
    }
}
