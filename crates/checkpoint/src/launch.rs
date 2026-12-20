//! Handovers have a printable manual command. Only a wrapped command may be
//! started automatically. The script contains the fixed prompt, never the conversation.
use crate::handover::{DIR, REVIEW_DIR, TAKEOVER_VAR};
use FenceRefusal::ProbeFailed;
use platform::fence::{FenceSpec, wrap};
use rules::{ClosedList, fence::FenceRefusal, session::Agent};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Clone)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub starts: bool,
    pub note: Option<String>,
    pub fenced: bool,
    pub script: PathBuf,
    /// The arguments of the model and the effort the person chose
    /// (`rules::launch::choice_args`); they are in `args` too, before the prompt.
    pub chosen: Vec<String>,
}

fn quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@".contains(c))
    {
        word.into()
    } else {
        format!("'{}'", word.replace('\'', "'\"'\"'"))
    }
}

impl Launch {
    pub fn line(&self) -> String {
        let mut parts = Vec::new();
        if self.fenced {
            parts.push("/usr/bin/env -i".into());
        }
        parts.extend(self.env.iter().map(|(k, v)| format!("{k}={}", quote(v))));
        parts.push(quote(&self.program));
        parts.extend(self.args.iter().map(|s| quote(s)));
        parts.join(" ")
    }
}

pub fn program(agent: Agent) -> &'static str {
    match agent {
        Agent::ClaudeCode => "claude",
        Agent::Codex => "codex",
        Agent::OpenCode => "opencode",
        Agent::Cursor => "grok",
        Agent::Antigravity => "agy",
    }
}

/// How the started agent may touch the folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// It continues the work: it edits files in the folder, in its own sandbox.
    Write,
    /// It reviews the work: it reads, and edits nothing ([`read_only`]).
    Read,
}

/// Whether `agent` can be started in a mode that cannot edit files. Grok Build has no such
/// mode that rondun knows of, so its review relies on the brief's words.
pub fn read_only(agent: Agent) -> bool {
    agent.can_launch() && !matches!(agent, Agent::Cursor)
}

/// The one place that says how each tool is started: its program, its flags for `access`, its
/// environment, what the person chose, and the prompt last. `chosen` is what
/// `rules::launch::choice_args` gave for the model and the effort; empty leaves the tool's own.
/// The script goes in the handover's folder for [`Access::Write`] and in the review's for
/// [`Access::Read`].
pub fn start(
    agent: Agent,
    folder: &Path,
    prompt: &str,
    access: Access,
    chosen: &[String],
) -> Launch {
    build(agent, folder, Some(prompt), access, chosen)
}

fn build(
    agent: Agent,
    folder: &Path,
    prompt: Option<&str>,
    access: Access,
    chosen: &[String],
) -> Launch {
    let read = access == Access::Read;
    let mut env = Vec::new();
    let mut args: Vec<String> = Vec::new();
    let mut note = None;
    // The flag whose value is the prompt, for a tool that doesn't take it as a plain argument.
    let mut prompt_flag = None;
    match agent {
        Agent::OpenCode => {
            if read {
                // The plan agent alone still edits when the person's or the repository's
                // settings allow it. Inline settings are read last and win (OpenCode 1.19.6):
                // no edit tool is offered, and each shell command asks the person.
                env.push(("OPENCODE_CONFIG_CONTENT".into(), OPENCODE_REVIEW.into()));
                args.extend(["--agent".into(), "plan".into()]);
            }
            prompt_flag = Some("--prompt");
        }
        Agent::ClaudeCode => {
            if read {
                args.extend(["--permission-mode".into(), "plan".into()]);
            }
        }
        Agent::Codex => args.extend([
            "--cd".into(),
            folder.to_string_lossy().into_owned(),
            "--sandbox".into(),
            if read { "read-only" } else { "workspace-write" }.into(),
        ]),
        Agent::Cursor => {
            note = Some(if read {
                "The review opens Grok Build's terminal, not its app.".into()
            } else {
                "Continue opens Grok Build's terminal, not its app.".into()
            });
            env.push(("GROK_AUTO_PERMISSION_MODE".into(), "0".into()));
            for source in ["CLAUDE", "CURSOR"] {
                for kind in ["AGENTS", "HOOKS", "MCPS", "RULES", "SKILLS", "SESSIONS"] {
                    env.push((format!("GROK_{source}_{kind}_ENABLED"), "false".into()));
                }
            }
        }
        Agent::Antigravity => {
            if read {
                args.extend(["--mode".into(), "plan".into()]);
            }
            prompt_flag = Some("--prompt-interactive");
        }
    }
    args.extend(chosen.iter().cloned());
    if let Some(prompt) = prompt {
        args.extend(prompt_flag.map(String::from));
        args.push(prompt.into());
    }
    let dir = if read { REVIEW_DIR } else { DIR };
    Launch {
        program: program(agent).into(),
        args,
        env,
        starts: agent.can_launch(),
        note,
        fenced: false,
        script: folder.join(dir).join("start.sh"),
        chosen: chosen.to_vec(),
    }
}

/// OpenCode's settings for a review: its plan agent may not edit, and asks before a command.
pub const OPENCODE_REVIEW: &str =
    r#"{"agent":{"plan":{"permission":{"edit":"deny","bash":"ask"}}}}"#;

/// Reopen one conversation interactively. Never fall back to the most recent chat.
pub fn resume(
    agent: Agent,
    folder: &Path,
    conversation: &str,
    chosen: &[String],
    script: PathBuf,
    extra_bin_dir: Option<&Path>,
) -> std::io::Result<Launch> {
    if !agent.can_resume() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "This provider's conversation can't be reopened here.",
        ));
    }
    if !rules::session::conversation_id_ok(agent, conversation) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "This session has no supported conversation ID. Choose another provider to hand it over.",
        ));
    }
    let mut l = build(agent, folder, None, Access::Write, chosen);
    match agent {
        Agent::OpenCode => l.args.push("--session".into()),
        Agent::Codex => l.args.insert(0, "resume".into()),
        Agent::ClaudeCode | Agent::Cursor => l.args.push("--resume".into()),
        Agent::Antigravity => l.args.push("--conversation".into()),
    }
    l.args.push(conversation.into());
    l.script = script;
    write_script(&l, folder, extra_bin_dir, true)?;
    Ok(l)
}

/// For --print only. Keep the tool's own sandbox when the outer fence is absent.
pub fn manual(
    agent: Agent,
    folder: &Path,
    prompt: &str,
    takeover: &str,
    chosen: &[String],
) -> Launch {
    let mut l = start(agent, folder, prompt, Access::Write, chosen);
    l.env
        .insert(0, (TAKEOVER_VAR.to_owned(), takeover.to_owned()));
    l
}

/// Builds a direct launch using the tool's own sandbox and isolation flags (no Seatbelt/bwrap
/// outer fence, so existing macOS Keychain logins and tool settings keep working) and writes
/// executable `.rondun/handoff/start.sh`.
pub fn direct(
    agent: Agent,
    folder: &Path,
    prompt: &str,
    takeover: &str,
    chosen: &[String],
    extra_bin_dir: Option<&Path>,
) -> std::io::Result<Launch> {
    let l = manual(agent, folder, prompt, takeover, chosen);
    write_script(&l, folder, extra_bin_dir, false)?;
    Ok(l)
}

/// Starts a reviewer the way [`direct`] starts the next agent, with [`Access::Read`] and no
/// takeover, and writes executable `.rondun/review/start.sh`.
pub fn review(
    agent: Agent,
    folder: &Path,
    prompt: &str,
    extra_bin_dir: Option<&Path>,
) -> std::io::Result<Launch> {
    let l = start(agent, folder, prompt, Access::Read, &[]);
    write_script(&l, folder, extra_bin_dir, false)?;
    Ok(l)
}

/// The line of a start script that says what was chosen for it.
fn chosen_line(chosen: &[String]) -> String {
    let words: Vec<String> = chosen.iter().map(|s| quote(s)).collect();
    format!("# chosen: {}", words.join(" "))
        .trim_end()
        .to_owned()
}

/// Whether the start script `text` was written for `chosen`, so a repeated click may run it
/// again. A script from before this line was written chose nothing.
pub fn written_for(text: &str, chosen: &[String]) -> bool {
    let line = text
        .lines()
        .find(|l| l.starts_with("# chosen:"))
        .unwrap_or("# chosen:");
    line == chosen_line(chosen)
}

/// The command a terminal runs to start a written script: `sh <script>`, quoted for the shell.
pub fn run_script(script: &Path) -> String {
    format!("sh {}", quote(&script.to_string_lossy()))
}

/// Writes `l`'s start script: the usual bin folders added to `PATH`, its environment, `cd` to
/// the folder, then `exec` the tool.
fn write_script(
    l: &Launch,
    folder: &Path,
    extra_bin_dir: Option<&Path>,
    resume: bool,
) -> std::io::Result<()> {
    if !l.starts {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "This provider cannot be launched here.",
        ));
    }
    std::fs::create_dir_all(l.script.parent().expect("the script has a folder"))?;
    let folder_str = folder.to_string_lossy();
    let mut path_extras: Vec<String> = Vec::new();
    if let Some(dir) = extra_bin_dir {
        let s = dir.to_string_lossy();
        if !s.is_empty() {
            path_extras.push(s.into_owned());
        }
    }
    for d in [
        "$HOME/.local/bin",
        "$HOME/.grok/bin",
        "$HOME/.rondun/bin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ] {
        if !path_extras.iter().any(|x| x == d) {
            path_extras.push(d.to_owned());
        }
    }
    let mut script = String::from("#!/bin/sh\nset -eu\n");
    script.push_str(&chosen_line(&l.chosen));
    script.push('\n');
    // Append user/system bin dirs without shadowing anything already on PATH.
    let extra_joined: Vec<String> = path_extras
        .iter()
        .map(|d| {
            if d.starts_with("$HOME/") {
                format!("\"{d}\"")
            } else {
                quote(d)
            }
        })
        .collect();
    script.push_str(&format!(
        "PATH=\"${{PATH:+${{PATH}}:}}\"{}\nexport PATH\n",
        extra_joined.join(":")
    ));
    if resume {
        script.push_str(&format!("unset {TAKEOVER_VAR}\n"));
    }
    for (k, v) in &l.env {
        script.push_str(&format!("export {k}={}\n", quote(v)));
    }
    script.push_str(&format!("cd {}\n", quote(&folder_str)));
    let mut exec_parts = Vec::with_capacity(1 + l.args.len());
    exec_parts.push(quote(&l.program));
    exec_parts.extend(l.args.iter().map(|s| quote(s)));
    script.push_str(&format!("exec {}\n", exec_parts.join(" ")));
    platform::replace_private_file(&l.script, script.as_bytes())?;
    platform::set_executable(&l.script, true)
}

fn text(path: &Path) -> Result<&str, FenceRefusal> {
    path.to_str().ok_or(ProbeFailed)
}

fn permitted(commands: &[String]) -> impl Iterator<Item = &str> {
    commands.iter().map(String::as_str).filter(|c| {
        !c.is_empty()
            && !c.starts_with('-')
            && c.trim() == *c
            && c.chars()
                .all(|c| c.is_ascii_alphanumeric() || " -_/.:=".contains(c))
    })
}

fn settings(agent: Agent, commands: &[String], spec: &FenceSpec) -> Result<String, FenceRefusal> {
    let mut hooks = json!({});
    let binary = std::env::current_exe().map_err(|_| ProbeFailed)?;
    let cmd = quote(text(&binary)?);
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolBatch",
        "Stop",
        "StopFailure",
        "SessionEnd",
    ] {
        let mut entry = json!({"hooks":[{"type":"command","command":format!("{cmd} hook {event} --agent {}",agent.as_str()),"timeout":5}]});
        if event == "PreToolUse" {
            entry["matcher"] = json!("Edit|Write|MultiEdit|NotebookEdit");
        }
        hooks[event] = json!([entry]);
    }
    let allow: Vec<_> = permitted(commands)
        .map(|c| format!("Bash({c}:*)"))
        .collect();
    let deny: Vec<_> = spec
        .deny
        .iter()
        .map(|p| format!("Read(/{}/**)", p.display()))
        .collect();
    let contents = json!({"permissions":{"allow":allow,"deny":deny},"hooks":hooks,"sandbox":{"enabled":false},"enabledPlugins":{}});
    let dir = spec.worktree.join(".rondun/fence");
    if !dir.exists() {
        std::fs::create_dir(&dir).map_err(|_| ProbeFailed)?;
    }
    if platform::canonical_path(&dir).map_err(|_| ProbeFailed)? != dir {
        return Err(ProbeFailed);
    }
    let file = dir.join("claude.json");
    platform::replace_file(&file, contents.to_string().as_bytes()).map_err(|_| ProbeFailed)?;
    Ok(text(&file)?.into())
}

fn recipe(
    agent: Agent,
    folder: &Path,
    prompt: &str,
    takeover: &str,
    allowed: &[String],
    spec: &FenceSpec,
) -> Result<Launch, FenceRefusal> {
    let mut l = manual(agent, folder, prompt, takeover, &[]);
    l.env
        .push(("RONDUN_FENCE_SOCKET".into(), text(&spec.socket)?.into()));
    l.args.clear();
    match agent {
        // Not fenced: its hooks come from a plugin in the person's settings folder, and it can't
        // load that plugin without the others (`--pure` leaves out all of them).
        Agent::OpenCode => return Err(FenceRefusal::ProbeFailed),
        Agent::ClaudeCode => {
            l.args.extend([
                "--strict-mcp-config".into(),
                "--setting-sources".into(),
                String::new(),
                "--settings".into(),
                settings(agent, allowed, spec)?,
            ]);
        }
        Agent::Codex => {
            l.args.extend([
                "--cd".into(),
                text(folder)?.into(),
                "--sandbox".into(),
                "danger-full-access".into(),
            ]);
            for setting in [
                "mcp_servers={}",
                "plugins={}",
                "notify=[]",
                "features.hooks=true",
            ] {
                l.args.extend(["-c".into(), setting.into()]);
            }
        }
        Agent::Cursor => {
            l.args.extend(
                [
                    "--sandbox",
                    "disabled",
                    "--no-memory",
                    "--disable-web-search",
                    "--allow",
                    "Edit(./**)",
                    "--allow",
                    "Write(./**)",
                ]
                .map(str::to_owned),
            );
            for c in permitted(allowed) {
                l.args.extend([
                    "--allow".into(),
                    format!("Bash({c})"),
                    "--allow".into(),
                    format!("Bash({c} *)"),
                ]);
            }
        }
        Agent::Antigravity => {
            let allow: Vec<_> = permitted(allowed)
                .map(|c| format!("command({c})"))
                .collect();
            l.args.extend([
                "--settings".into(),
                json!({"permissions":{"allow":allow}}).to_string(),
                "--prompt-interactive".into(),
            ]);
        }
    }
    l.args.push(prompt.into());
    Ok(l)
}

/// Require a live private socket and the same canonical folder the profile grants.
pub fn fenced(
    agent: Agent,
    folder: &Path,
    prompt: &str,
    takeover: &str,
    allowed: &[String],
    spec: &FenceSpec,
) -> Result<Launch, FenceRefusal> {
    let handoff = folder.join(DIR);
    if folder != spec.worktree
        || platform::canonical_path(&handoff).map_err(|_| ProbeFailed)? != handoff
    {
        return Err(ProbeFailed);
    }
    let mut l = recipe(agent, folder, prompt, takeover, allowed, spec)?;
    let mut inner = Command::new(&l.program);
    inner.args(&l.args).envs(l.env.iter().map(|(k, v)| (k, v)));
    let wrapped = wrap(spec, inner)?;
    l.program = wrapped.get_program().to_str().ok_or(ProbeFailed)?.into();
    l.args = wrapped
        .get_args()
        .map(|v| v.to_str().map(str::to_owned).ok_or(ProbeFailed))
        .collect::<Result<_, _>>()?;
    l.env = wrapped
        .get_envs()
        .filter_map(|(k, v)| Some((k, v?)))
        .map(|(k, v)| {
            Ok((
                k.to_str().ok_or(ProbeFailed)?.into(),
                v.to_str().ok_or(ProbeFailed)?.into(),
            ))
        })
        .collect::<Result<_, _>>()?;
    l.fenced = true;
    let script = format!(
        "#!/bin/sh\nset -eu\ncd {}\nexec {}\n",
        quote(text(folder)?),
        l.line()
    );
    platform::replace_private_file(&l.script, script.as_bytes()).map_err(|_| ProbeFailed)?;
    platform::set_executable(&l.script, true).map_err(|_| ProbeFailed)?;
    Ok(l)
}
#[cfg(test)]
mod launch_regressions {
    use super::*;
    #[test]
    fn resume_targets_only_the_recorded_conversation_without_a_handoff_prompt() {
        let dir = std::env::temp_dir().join(format!("rondun-resume-{}", std::process::id()));
        let script = dir.join("resume.sh");
        let uuid = "12345678-1234-4321-8000-123456789012";
        let ses = "ses_d6b680406ffeQyGu22PsZNDYNz";
        assert!(resume(Agent::OpenCode, &dir, uuid, &[], script.clone(), None).is_err());
        assert!(resume(Agent::Codex, &dir, ses, &[], script.clone(), None).is_err());
        for (agent, flag, id) in [
            (Agent::Codex, "resume", uuid),
            (Agent::ClaudeCode, "--resume", uuid),
            (Agent::Cursor, "--resume", uuid),
            (Agent::Antigravity, "--conversation", uuid),
            (Agent::OpenCode, "--session", ses),
        ] {
            let l = resume(agent, &dir, id, &[], script.clone(), None).unwrap();
            assert_eq!(l.args.last().unwrap(), id);
            assert!(l.args.contains(&flag.to_owned()));
            assert!(
                !l.args
                    .iter()
                    .any(|s| s == "--prompt-interactive" || s == "--prompt")
            );
            let text = std::fs::read_to_string(&script).unwrap();
            assert!(text.contains("unset RONDUN_TAKEOVER"));
            assert!(!text.contains("export RONDUN_TAKEOVER="));
            assert!(resume(agent, &dir, "--last", &[], script.clone(), None).is_err());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn grok_launch_turns_off_cursor_loaders_too() {
        let l = manual(Agent::Cursor, Path::new("/w"), "continue", "id", &[]);
        for kind in ["AGENTS", "HOOKS", "MCPS", "RULES", "SKILLS", "SESSIONS"] {
            assert!(
                l.env
                    .contains(&(format!("GROK_CURSOR_{kind}_ENABLED"), "false".into()))
            );
        }
    }
    /// A review in OpenCode uses its plan agent with inline settings that win over the person's
    /// and the repository's; continuing passes the prompt with `--prompt`.
    #[test]
    fn opencode_reviews_cannot_edit_and_launches_take_the_prompt() {
        let r = start(
            Agent::OpenCode,
            Path::new("/w"),
            "review it",
            Access::Read,
            &[],
        );
        assert!(r.starts && read_only(Agent::OpenCode));
        assert_eq!(r.args, ["--agent", "plan", "--prompt", "review it"]);
        assert_eq!(
            r.env,
            [(
                "OPENCODE_CONFIG_CONTENT".to_owned(),
                OPENCODE_REVIEW.to_owned()
            )]
        );
        let settings: serde_json::Value = serde_json::from_str(OPENCODE_REVIEW).unwrap();
        assert_eq!(settings["agent"]["plan"]["permission"]["edit"], "deny");
        let l = manual(Agent::OpenCode, Path::new("/w"), "continue", "id", &[]);
        assert!(l.starts && l.note.is_none());
        assert_eq!(l.args, ["--prompt", "continue"]);
        assert_eq!(l.env, [(TAKEOVER_VAR.to_owned(), "id".to_owned())]);
    }

    #[test]
    fn antigravity_launch_starts() {
        let l = manual(Agent::Antigravity, Path::new("/w"), "continue", "id", &[]);
        assert!(l.starts);
        assert!(l.args.contains(&"--prompt-interactive".to_owned()));
    }
    #[test]
    fn direct_launch_writes_executable_script_without_fence() {
        let dir = std::env::temp_dir().join(format!("rondun-direct-launch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let prompt = "continue, don't run $(exit 1)";
        for agent in [
            Agent::ClaudeCode,
            Agent::Codex,
            Agent::Cursor,
            Agent::Antigravity,
            Agent::OpenCode,
        ] {
            let l = direct(agent, &dir, prompt, "takeover-1", &[], None).unwrap();
            assert!(!l.fenced);
            let script = std::fs::read_to_string(&l.script).unwrap();
            assert!(!script.contains("sandbox-exec"));
            assert!(!script.contains("/usr/bin/env -i"));
            assert!(script.contains("export RONDUN_TAKEOVER=takeover-1"));
            assert!(script.contains(&format!("exec {}", program(agent))));
            // The rest runs the script, which is `sh`: Windows starts the program itself
            // (`rondun continue`), so the script isn't run there.
            if platform::Os::current() == platform::Os::Windows {
                continue;
            }
            // Stand-in verifies quoting & env preservation.
            let fake = dir.join("fake");
            std::fs::write(
                &fake,
                "#!/bin/sh\nfor last do :; done\nprintf '%s|%s' \"$RONDUN_TAKEOVER\" \"$last\" > received\n",
            )
            .unwrap();
            platform::set_executable(&fake, true).unwrap();
            let rewritten = script.replacen(&format!("exec {}", program(agent)), "exec ./fake", 1);
            let out = Command::new("/bin/sh")
                .args(["-c", &rewritten])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                std::fs::read_to_string(dir.join("received")).unwrap(),
                format!("takeover-1|{prompt}")
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn the_chosen_model_and_effort_go_before_the_prompt_and_mark_the_script() {
        use rules::launch::{Choice, Effort, choice_args};
        let choice = Choice {
            model: Some("sonnet[1m]".into()),
            effort: Some(Effort::High),
        };
        let w = Path::new("/w");
        let claude = choice_args(Agent::ClaudeCode, &choice).unwrap();
        assert_eq!(
            manual(Agent::ClaudeCode, w, "go", "t", &claude).args,
            ["--model", "sonnet[1m]", "--effort", "high", "go"]
        );
        let codex = choice_args(Agent::Codex, &choice).unwrap();
        assert_eq!(
            manual(Agent::Codex, w, "go", "t", &codex).args,
            [
                "--cd",
                "/w",
                "--sandbox",
                "workspace-write",
                "--model",
                "sonnet[1m]",
                "--config",
                "model_reasoning_effort=\"high\"",
                "go"
            ]
        );
        // Antigravity's prompt is the value of a flag: what was chosen goes before that flag.
        let named = Choice {
            model: Some("Orchestrator (Neon)".into()),
            effort: Some(Effort::High),
        };
        let agy = choice_args(Agent::Antigravity, &named).unwrap();
        let l = manual(Agent::Antigravity, w, "go", "t", &agy);
        assert_eq!(
            l.args,
            [
                "--model",
                "Orchestrator (Neon)",
                "--effort",
                "high",
                "--prompt-interactive",
                "go"
            ]
        );
        assert!(
            l.line().ends_with(
                "agy --model 'Orchestrator (Neon)' --effort high --prompt-interactive go"
            ),
            "{}",
            l.line()
        );
        let grok = choice_args(
            Agent::Cursor,
            &Choice {
                model: Some("grok-4.6".into()),
                effort: Some(Effort::Low),
            },
        )
        .unwrap();
        assert_eq!(
            manual(Agent::Cursor, w, "go", "t", &grok).args,
            ["--model", "grok-4.6", "--effort", "low", "go"]
        );
        // A review starts with the tool's own setting.
        assert_eq!(
            review_args(Agent::ClaudeCode),
            ["--permission-mode", "plan", "r"]
        );

        // The rest runs the script, which is `sh`.
        if platform::Os::current() == platform::Os::Windows {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rondun-chosen-launch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The stand-in writes every argument it got, one per line.
        let fake = dir.join("fake");
        std::fs::write(&fake, "#!/bin/sh\nprintf '%s\\n' \"$@\" > received\n").unwrap();
        platform::set_executable(&fake, true).unwrap();
        let run = |chosen: &[String]| {
            let l = direct(Agent::Codex, &dir, "go on", "t", chosen, None).unwrap();
            let script = std::fs::read_to_string(&l.script).unwrap();
            let out = Command::new("/bin/sh")
                .args(["-c", &script.replacen("exec codex", "exec ./fake", 1)])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            (
                script,
                std::fs::read_to_string(dir.join("received")).unwrap(),
            )
        };
        let (script, got) = run(&codex);
        assert!(
            got.ends_with(
                "--model\nsonnet[1m]\n--config\nmodel_reasoning_effort=\"high\"\ngo on\n"
            )
        );
        assert!(written_for(&script, &codex));
        assert!(!written_for(&script, &[]));
        assert!(!written_for(&script, &claude));
        // A name with spaces reaches the tool as one argument.
        let spaced = ["--model".to_owned(), "Orchestrator (Neon)".to_owned()];
        let (script, got) = run(&spaced);
        assert!(
            got.ends_with("--model\nOrchestrator (Neon)\ngo on\n"),
            "{got}"
        );
        assert!(written_for(&script, &spaced));
        let (plain, got) = run(&[]);
        assert!(got.ends_with("workspace-write\ngo on\n"), "{got}");
        assert!(written_for(&plain, &[]) && !written_for(&plain, &codex));
        // A script from before the line was written chose nothing.
        assert!(written_for("#!/bin/sh\nexec codex go\n", &[]));
        assert!(!written_for("#!/bin/sh\nexec codex go\n", &codex));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn review_args(agent: Agent) -> Vec<String> {
        start(agent, Path::new("/w"), "r", Access::Read, &[]).args
    }

    #[test]
    fn a_review_starts_each_tool_read_only_when_it_can_and_never_in_the_handover() {
        let w = Path::new("/w");
        let args = |a| start(a, w, "review", Access::Read, &[]).args;
        assert_eq!(
            args(Agent::ClaudeCode),
            ["--permission-mode", "plan", "review"]
        );
        assert_eq!(
            args(Agent::Codex),
            ["--cd", "/w", "--sandbox", "read-only", "review"]
        );
        assert_eq!(
            args(Agent::Antigravity),
            ["--mode", "plan", "--prompt-interactive", "review"]
        );
        assert_eq!(args(Agent::Cursor), ["review"]);
        assert!(!read_only(Agent::Cursor));
        for agent in [Agent::ClaudeCode, Agent::Codex, Agent::Antigravity] {
            assert!(read_only(agent));
        }
        // Continuing keeps its flags.
        let go = manual(Agent::Codex, w, "go", "t", &[]);
        assert!(go.args.contains(&"workspace-write".to_owned()));
        assert_eq!(go.env[0], (TAKEOVER_VAR.to_owned(), "t".to_owned()));
        assert_eq!(manual(Agent::ClaudeCode, w, "go", "t", &[]).args, ["go"]);

        let dir = std::env::temp_dir().join(format!("rondun-review-launch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for agent in [
            Agent::ClaudeCode,
            Agent::Codex,
            Agent::Cursor,
            Agent::Antigravity,
        ] {
            let l = review(agent, &dir, "review it", None).unwrap();
            assert_eq!(l.script, dir.join(".rondun/review/start.sh"));
            let script = std::fs::read_to_string(&l.script).unwrap();
            assert!(!script.contains(TAKEOVER_VAR), "{script}");
            assert!(script.contains(&format!("exec {}", program(agent))));
        }
        assert!(!dir.join(DIR).exists());
        assert_eq!(
            run_script(Path::new("/my work/.rondun/review/start.sh")),
            "sh '/my work/.rondun/review/start.sh'"
        );
        assert_eq!(run_script(Path::new("/w/start.sh")), "sh /w/start.sh");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
