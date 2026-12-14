//! Authorizing rondun's hooks inside Codex via `codex app-server`.
//!
//! Codex requires each hook entry in `~/.codex/hooks.json` to have its exact SHA-256 hash stored
//! under `[hooks.state."<key>"] trusted_hash = "sha256:..."` in `~/.codex/config.toml`. Calling
//! Codex's own `app-server` JSON-RPC (`hooks/list` + `config/batchWrite`) computes the exact
//! hashes, merges only rondun's entries into `config.toml` without disturbing other settings, and
//! hot-reloads running Codex sessions.

use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The `CODEX_HOME` folder for a machine (`CODEX_HOME` env if set, else `~/.codex`).
pub fn codex_home_of(machine: &settings_writer::Machine) -> PathBuf {
    machine
        .codex_home
        .clone()
        .unwrap_or_else(|| machine.home.join(".codex"))
}

/// Finds the `codex` CLI binary even when invoked from a macOS GUI app whose `PATH` omits
/// `~/.local/bin` or Homebrew.
pub fn find_codex_bin() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("CODEX_CLI_PATH") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in ["codex", "codex.exe"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    let mut fallbacks = Vec::new();
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
    {
        fallbacks.push(home.join(".local/bin/codex"));
        fallbacks.push(home.join(".cargo/bin/codex"));
        fallbacks.push(home.join(".cargo/bin/codex.exe"));
    }
    fallbacks.push(PathBuf::from("/opt/homebrew/bin/codex"));
    fallbacks.push(PathBuf::from("/usr/local/bin/codex"));
    fallbacks.push(PathBuf::from(
        "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
    ));
    fallbacks.into_iter().find(|p| p.is_file())
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn send_rpc(stdin: &mut impl Write, payload: &Value) -> Result<(), String> {
    let line = serde_json::to_string(payload).map_err(|e| format!("encode RPC: {e}"))?;
    stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.write_all(b"\n"))
        .and_then(|_| stdin.flush())
        .map_err(|e| format!("write to codex app-server: {e}"))
}

fn read_rpc(reader: &mut BufReader<impl std::io::Read>, id: u64) -> Result<Value, String> {
    let mut line = String::new();
    for _ in 0..256 {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("read from codex app-server: {e}"))?;
        if n == 0 {
            return Err("codex app-server closed before answering".into());
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if v.get("id").and_then(Value::as_u64) == Some(id) {
            if let Some(err) = v.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(format!("codex app-server refused: {msg}"));
            }
            return Ok(v);
        }
    }
    Err("codex app-server did not answer in time".into())
}

fn same_path(a: &str, b: &Path) -> bool {
    if Path::new(a) == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Trusts all rondun hooks listed in `hooks_file` inside Codex's `config.toml` via
/// `codex app-server`. Returns the number of trusted rondun hooks.
pub fn trust_codex_hooks(codex_home: &Path, hooks_file: &Path) -> Result<usize, String> {
    let bin = find_codex_bin().ok_or_else(|| {
        "Could not find the codex command on this computer. Run /hooks inside Codex to approve."
            .to_string()
    })?;
    let mut child = ChildGuard(
        Command::new(&bin)
            .args(["app-server", "--listen", "stdio://"])
            .env("CODEX_HOME", codex_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start codex app-server: {e}"))?,
    );
    let mut stdin = child
        .0
        .stdin
        .take()
        .ok_or_else(|| "codex app-server stdin unavailable".to_string())?;
    let stdout = child
        .0
        .stdout
        .take()
        .ok_or_else(|| "codex app-server stdout unavailable".to_string())?;
    let mut reader = BufReader::new(stdout);

    send_rpc(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "rondun",
                    "version": api::THIS_VERSION,
                }
            }
        }),
    )?;
    let _ = read_rpc(&mut reader, 1)?;
    send_rpc(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "initialized",
            "params": {}
        }),
    )?;

    send_rpc(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "hooks/list",
            "params": {}
        }),
    )?;
    let listed = read_rpc(&mut reader, 2)?;
    let mut state_map = Map::new();
    let mut matched_keys = Vec::new();
    if let Some(groups) = listed.pointer("/result/data").and_then(Value::as_array) {
        for group in groups {
            let Some(hooks) = group.get("hooks").and_then(Value::as_array) else {
                continue;
            };
            for h in hooks {
                let source = h.get("sourcePath").and_then(Value::as_str).unwrap_or("");
                let cmd = h.get("command").and_then(Value::as_str).unwrap_or("");
                let is_ours = same_path(source, hooks_file)
                    && cmd.contains("rondun")
                    && cmd.contains("--agent codex");
                if !is_ours {
                    continue;
                }
                if let (Some(key), Some(hash)) = (
                    h.get("key").and_then(Value::as_str),
                    h.get("currentHash").and_then(Value::as_str),
                ) {
                    matched_keys.push(key.to_owned());
                    state_map.insert(key.to_owned(), json!({ "trusted_hash": hash }));
                }
            }
        }
    }
    if matched_keys.is_empty() {
        return Err("No rondun hooks found in Codex yet. Connect Codex first.".into());
    }

    send_rpc(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "config/batchWrite",
            "params": {
                "edits": [{
                    "keyPath": "hooks.state",
                    "mergeStrategy": "upsert",
                    "value": Value::Object(state_map),
                }],
                "reloadUserConfig": true,
            }
        }),
    )?;
    let write_res = read_rpc(&mut reader, 3)?;
    let status = write_res
        .pointer("/result/status")
        .and_then(Value::as_str)
        .unwrap_or("");
    if status != "ok" && status != "okOverridden" {
        return Err(format!("Codex returned unexpected status: {status}"));
    }

    // Confirm Codex now reports every rondun hook as trusted.
    send_rpc(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "hooks/list",
            "params": {}
        }),
    )?;
    let verified = read_rpc(&mut reader, 4)?;
    let mut trusted_count = 0usize;
    if let Some(groups) = verified.pointer("/result/data").and_then(Value::as_array) {
        for group in groups {
            if let Some(hooks) = group.get("hooks").and_then(Value::as_array) {
                for h in hooks {
                    let key = h.get("key").and_then(Value::as_str).unwrap_or("");
                    let trust = h.get("trustStatus").and_then(Value::as_str).unwrap_or("");
                    if matched_keys.iter().any(|k| k == key) && trust == "trusted" {
                        trusted_count += 1;
                    }
                }
            }
        }
    }
    if trusted_count < matched_keys.len() {
        return Err(format!(
            "Codex trusted {trusted_count} of {} hooks. Run /hooks inside Codex to finish.",
            matched_keys.len()
        ));
    }
    Ok(trusted_count)
}
