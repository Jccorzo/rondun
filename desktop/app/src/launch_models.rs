//! On-demand lookups only. Never run a provider from the open repository.
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use desktop_model::launch::ModelList;
use desktop_model::load::Failure;
use rules::launch::{check_model, models_command};
use rules::session::Agent;

pub(super) fn read(tool: Agent) -> Result<ModelList, Failure> {
    let mut entries = match tool {
        Agent::Codex => codex_cache().unwrap_or_default(),
        Agent::Antigravity | Agent::Cursor => list_command(tool).unwrap_or_default(),
        Agent::ClaudeCode | Agent::OpenCode => Vec::new(),
    };
    let mut seen = std::collections::HashSet::new();
    entries.retain(|(id, _)| check_model(id).is_ok() && seen.insert(id.clone()));
    if entries.is_empty() {
        let message = match models_command(tool) {
            Some(cmd) => format!("Couldn’t load models. Check `{cmd}` or type a model name."),
            None => "No cached models. Open Codex and retry, or type a model name.".into(),
        };
        return Err(Failure {
            message,
            code: None,
            status: 0,
        });
    }
    Ok(entries)
}

fn codex_cache() -> Option<ModelList> {
    let home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".codex")))?;
    let bytes = std::fs::read(home.join("models_cache.json")).ok()?;
    let data = serde_json::from_slice(&bytes).ok()?;
    Some(codex_models(&data))
}

fn codex_models(data: &serde_json::Value) -> ModelList {
    data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            if entry["visibility"] != "list" {
                return None;
            }
            let id = entry["slug"].as_str()?;
            let label = entry["display_name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            Some((id.into(), label.into()))
        })
        .collect()
}

fn list_command(tool: Agent) -> Option<ModelList> {
    let (program, arg) = models_command(tool)?.split_once(' ')?;
    let home = std::env::home_dir()?;
    let filename = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    // Apps opened from the Dock often don't inherit the terminal's PATH.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let executable = std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .chain([home.join(".local/bin"), home.join(".grok/bin")])
        .map(|dir| dir.join(&filename))
        .find(|file| file.is_file())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let output = runtime
        .block_on(async {
            let mut command = tokio::process::Command::new(executable);
            command
                .current_dir(home)
                .arg(arg)
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .stderr(Stdio::null());
            tokio::time::timeout(Duration::from_secs(15), command.output()).await
        })
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(parse_list(tool, std::str::from_utf8(&output.stdout).ok()?))
}

fn parse_list(tool: Agent, output: &str) -> ModelList {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (id, label) = match tool {
                Agent::Antigravity => line.split_once('\t')?,
                Agent::Cursor => {
                    let item = line
                        .strip_prefix("* ")
                        .or_else(|| line.strip_prefix("- "))?;
                    let id = item.split_whitespace().next()?;
                    (id, id)
                }
                _ => return None,
            };
            Some((id.trim().into(), label.trim().into()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_visible_codex_entries_are_offered() {
        let data = serde_json::json!({"models":[
            {"visibility":"hide","slug":"internal"},
            {"visibility":"list","slug":"model-1","display_name":"Model One"},
            {"visibility":"list","slug":"model-2"}
        ]});
        assert_eq!(
            codex_models(&data),
            vec![
                ("model-1".into(), "Model One".into()),
                ("model-2".into(), "model-2".into())
            ]
        );
    }

    #[test]
    fn cli_decoration_is_not_part_of_the_launch_id() {
        assert_eq!(
            parse_list(
                Agent::Antigravity,
                "Fetching available models...\nmodel-one\tModel (High)\n"
            ),
            vec![("model-one".into(), "Model (High)".into())]
        );
        assert_eq!(
            parse_list(
                Agent::Cursor,
                "Available models:\n  * grok-a (default)\n  - grok-b\n"
            ),
            vec![
                ("grok-a".into(), "grok-a".into()),
                ("grok-b".into(), "grok-b".into())
            ]
        );
    }
}
