//! A scripted fake coding agent: it writes a Claude Code conversation file the way the tool
//! does, one JSON line per message, so checkpoints and handovers can be tested without a real
//! tool. Being stopped in the middle of a write leaves a cut last line, as with a real agent.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// One fake conversation.
#[derive(Debug)]
pub struct FakeAgent {
    /// The tool's own conversation id.
    pub external_id: String,
    /// Its conversation file.
    pub transcript: PathBuf,
    lines: Vec<String>,
    calls: u32,
    clock: u32,
}

impl FakeAgent {
    /// A conversation whose file is `<dir>/<external_id>.jsonl`.
    pub fn new(dir: &Path, external_id: &str) -> FakeAgent {
        std::fs::create_dir_all(dir).expect("transcript folder");
        FakeAgent {
            external_id: external_id.to_owned(),
            transcript: dir.join(format!("{external_id}.jsonl")),
            lines: Vec::new(),
            calls: 0,
            clock: 0,
        }
    }

    fn at(&mut self) -> String {
        self.clock += 1;
        format!(
            "2026-12-13T03:{:02}:{:02}Z",
            self.clock / 60,
            self.clock % 60
        )
    }

    fn push(&mut self, v: Value) {
        self.lines.push(v.to_string());
        self.flush();
    }

    /// Writes the file whole, as it is now.
    pub fn flush(&self) {
        let mut text = self.lines.join("\n");
        text.push('\n');
        std::fs::write(&self.transcript, text).expect("transcript written");
    }

    /// The person types a message.
    pub fn user(&mut self, text: &str) {
        let at = self.at();
        self.push(
            json!({"type": "user", "timestamp": at, "message": {"role": "user", "content": text}}),
        );
    }

    /// The agent says something.
    pub fn say(&mut self, text: &str) {
        let at = self.at();
        self.push(json!({"type": "assistant", "timestamp": at,
            "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}}));
    }

    fn call(&mut self, name: &str, input: Value, result: &str, is_error: bool) {
        self.calls += 1;
        let id = format!("toolu_{:04}", self.calls);
        let at = self.at();
        self.push(json!({"type": "assistant", "timestamp": at,
            "message": {"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}}));
        let at = self.at();
        self.push(json!({"type": "user", "timestamp": at,
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": result, "is_error": is_error}]}}));
    }

    /// The agent runs a shell command. A non-zero exit is reported as Claude Code does.
    pub fn bash(&mut self, command: &str, output: &str, exit: i32) {
        let text = if exit == 0 {
            output.to_owned()
        } else {
            format!("Exit code {exit}\n{output}")
        };
        self.call("Bash", json!({"command": command}), &text, exit != 0);
    }

    /// The agent writes a file in `folder` and records the edit.
    pub fn write(&mut self, folder: &Path, path: &str, content: &str) {
        let full = folder.join(path);
        std::fs::create_dir_all(full.parent().expect("parent")).expect("folder");
        std::fs::write(&full, content).expect("file written");
        self.call(
            "Write",
            json!({"file_path": full.to_string_lossy(), "content": content}),
            "File written",
            false,
        );
    }

    /// The agent is killed in the middle of writing: half a file on disk and a cut last line in
    /// its conversation.
    pub fn killed_mid_edit(&mut self, folder: &Path, path: &str, half: &str) {
        let full = folder.join(path);
        std::fs::write(&full, half).expect("half a file");
        let mut text = self.lines.join("\n");
        text.push_str("\n{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_u");
        std::fs::write(&self.transcript, text).expect("cut transcript");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_has_one_json_line_per_message_and_a_kill_cuts_the_last() {
        let dir = std::env::temp_dir().join(format!("testkit-fake-{}", std::process::id()));
        let mut a = FakeAgent::new(&dir, "conv-a");
        a.user("Add a stats command.");
        a.bash("cargo test", "test result: ok. 1 passed; 0 failed", 0);
        a.write(&dir, "src/x.rs", "x");
        let text = std::fs::read_to_string(&a.transcript).unwrap();
        assert_eq!(text.lines().count(), 5);
        assert!(
            text.lines()
                .all(|l| serde_json::from_str::<Value>(l).is_ok())
        );
        a.killed_mid_edit(&dir, "src/x.rs", "x +");
        let text = std::fs::read_to_string(&a.transcript).unwrap();
        assert!(serde_json::from_str::<Value>(text.lines().last().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
