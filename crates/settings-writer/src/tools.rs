//! Which files each tool reads its hooks from, their format, and the hook line we write there, on
//! macOS, Linux and Windows (plan 01, section 5; plan 05, 9.2).
//!
//! The knowledge (files, formats, events) was first gathered in hushrun's
//! `crates/hushrun/src/cmd/setup/agents.rs` (MIT, "Copyright (c) 2026 hushrun", commit
//! 827d2ba0897d02274ecc5004fbd7d00774c2e1d8), which writes a repository's files; these are the
//! person's own files, read again in each tool's hook documentation on 2026-12-13. No code was
//! copied.
//!
//! The hook line never changes between versions of rondun: Codex asks the person to approve
//! a hook again whenever its definition changes.

use crate::edit::J;
use rules::ClosedList;
use rules::session::{Agent, HookEvent};
use std::path::PathBuf;

/// What the writer needs to know about this machine. Built by the caller from `platform`; tests
/// build it with a temporary home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    /// `HOME` on macOS and Linux, `USERPROFILE` on Windows.
    pub home: PathBuf,
    /// Whether the hooks will run on Windows.
    pub windows: bool,
    /// The absolute path of the `rondun` command, as text in the system's own spelling.
    pub command: String,
    /// `CODEX_HOME`, when set.
    pub codex_home: Option<PathBuf>,
    /// `CLAUDE_CONFIG_DIR`, when set.
    pub claude_config_dir: Option<PathBuf>,
    /// OpenCode's custom root or the OpenCode directory under XDG_CONFIG_HOME.
    pub opencode_dir: Option<PathBuf>,
}

/// One hook we add: the tool's own event name, the common event it becomes, and its limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hook {
    pub event: &'static str,
    pub does: HookEvent,
    /// Which of the tool's tools it runs for; `None` for all.
    pub matcher: Option<&'static str>,
    /// Seconds the tool waits for it.
    pub timeout: i64,
}

const fn hook(event: &'static str, does: HookEvent, timeout: i64) -> Hook {
    Hook {
        event,
        does,
        matcher: None,
        timeout,
    }
}

const CLAUDE_CODE: &[Hook] = &[
    hook("SessionStart", HookEvent::Start, 10),
    hook("UserPromptSubmit", HookEvent::Prompt, 5),
    Hook {
        event: "PreToolUse",
        does: HookEvent::BeforeEdit,
        matcher: Some("Edit|Write|MultiEdit|NotebookEdit"),
        timeout: 5,
    },
    hook("PostToolBatch", HookEvent::AfterTools, 5),
    hook("Stop", HookEvent::TurnDone, 10),
    hook("StopFailure", HookEvent::TurnFailed, 10),
    // 1.5 seconds unless raised; up to 60.
    hook("SessionEnd", HookEvent::End, 5),
];

const ANTIGRAVITY: &[Hook] = &[
    hook("SessionStart", HookEvent::Start, 10),
    hook("PreInvocation", HookEvent::Prompt, 5),
    Hook {
        event: "PreToolUse",
        does: HookEvent::BeforeEdit,
        matcher: Some(".*"),
        timeout: 5,
    },
    Hook {
        event: "PostToolUse",
        does: HookEvent::AfterTools,
        matcher: Some(".*"),
        timeout: 5,
    },
    hook("Stop", HookEvent::TurnDone, 10),
];

const CODEX: &[Hook] = &[
    hook("SessionStart", HookEvent::Start, 10),
    hook("UserPromptSubmit", HookEvent::Prompt, 5),
    hook("PreToolUse", HookEvent::BeforeEdit, 5),
    hook("PostToolUse", HookEvent::AfterTools, 5),
    hook("Stop", HookEvent::TurnDone, 10),
    // Codex's `Stop` doesn't say why it stopped; a failed model request may be a usage limit.
    hook("PostModelRequest", HookEvent::TurnFailed, 5),
    // 1 second by default, 3 at most.
    hook("SessionEnd", HookEvent::End, 3),
];

/// Grok Build's desktop app (`~/.cursor/hooks.json`), with the event names Cursor had.
const GROK_DESKTOP: &[Hook] = &[
    hook("sessionStart", HookEvent::Start, 10),
    hook("beforeSubmitPrompt", HookEvent::Prompt, 5),
    hook("preToolUse", HookEvent::BeforeEdit, 5),
    hook("postToolUse", HookEvent::AfterTools, 5),
    hook("stop", HookEvent::TurnDone, 10),
    hook("sessionEnd", HookEvent::End, 5),
];

/// Grok Build's terminal `grok` (`~/.grok/hooks/rondun.json`).
const GROK_TERMINAL: &[Hook] = &[
    hook("SessionStart", HookEvent::Start, 10),
    hook("UserPromptSubmit", HookEvent::Prompt, 5),
    hook("PreToolUse", HookEvent::BeforeEdit, 5),
    hook("PostToolUse", HookEvent::AfterTools, 5),
    hook("Stop", HookEvent::TurnDone, 10),
    hook("StopFailure", HookEvent::TurnFailed, 10),
    hook("SessionEnd", HookEvent::End, 5),
];

/// The name of our own group in Antigravity's file, and of our own file in Grok Build's folder.
pub const OUR_NAME: &str = "rondun";

/// How the hook line is written in one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineForm {
    /// Claude Code: `command` is the program and `args` its arguments; no shell on any system.
    Exec,
    /// A shell line that tests the command exists first (macOS and Linux). `fallback` is what
    /// the line prints when it doesn't.
    Shell { fallback: Fallback },
    /// The bare `.exe` path and plain arguments, which cmd, PowerShell and Git Bash all run.
    Bare,
    /// PowerShell: Grok Build's desktop app on Windows runs hooks in PowerShell. The line tests
    /// the `.exe` exists, as the shell line does, and passes its exit code on.
    PowerShell,
}

/// What a shell hook line does when the command is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    /// Ends with 0 and prints nothing.
    Nothing,
    /// Prints `{}`, an answer with no decision (Antigravity reads the output as JSON).
    EmptyAnswer,
    /// Grok Build's desktop app blocks a `preToolUse` whose output isn't valid JSON: prints
    /// `{"permission":"allow"}` there and `{}` for its other events, the same as the adapter's
    /// answer when it has nothing to say.
    GrokDesktop,
}

impl Fallback {
    /// The text the line prints when the command is gone, if any.
    pub fn answer(self, event: &str) -> Option<&'static str> {
        match self {
            Fallback::Nothing => None,
            Fallback::EmptyAnswer => Some("{}"),
            Fallback::GrokDesktop if event == "preToolUse" => Some(r#"{"permission":"allow"}"#),
            Fallback::GrokDesktop => Some("{}"),
        }
    }
}

/// How the entries sit in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// `{"hooks": {"Event": [{"matcher": …, "hooks": [handler]}]}}`: Claude Code, Codex, Grok
    /// Build's terminal.
    Grouped,
    /// `{"version": 1, "hooks": {"event": [handler]}}`: Grok Build's desktop app.
    Flat,
    /// `{"rondun": {"Event": [handler or group]}}`: Antigravity's named hooks. Events with a
    /// matcher get a group; the others take the handler directly.
    Named,
}

/// One settings file of one tool, and what we put in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub agent: Agent,
    /// What the file is, for people: "Claude Code's settings".
    pub label: &'static str,
    pub file: PathBuf,
    pub layout: Layout,
    pub form: LineForm,
    /// Also written as `commandWindows` (Codex on Windows).
    pub command_windows: bool,
    pub hooks: &'static [Hook],
}

/// The tools `connect` knows, in the order screens list them.
pub const AGENTS: [Agent; 5] = [
    Agent::ClaudeCode,
    Agent::Antigravity,
    Agent::Codex,
    Agent::Cursor,
    Agent::OpenCode,
];

/// The agent a word on the command line names: its word, or a common other name.
pub fn agent_named(word: &str) -> Option<Agent> {
    match word.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => Some(Agent::ClaudeCode),
        "antigravity" | "agy" | "gemini" => Some(Agent::Antigravity),
        "codex" => Some(Agent::Codex),
        "opencode" => Some(Agent::OpenCode),
        "cursor" | "grok" | "grok-build" => Some(Agent::Cursor),
        _ => Agent::parse(word),
    }
}

/// Whether a tool seems installed here: the folder of one of its files exists. `connect` with
/// no tool named, and the app's Tools screen, both read it.
pub fn installed(agent: Agent, m: &Machine) -> bool {
    targets(agent, m).iter().any(|t| in_use(t, m))
}

/// Whether the part of a tool that reads this file seems installed: the file's first folder in
/// the home folder exists (`~/.grok` for `~/.grok/hooks/rondun.json`), or, for a file outside
/// it (`CODEX_HOME` elsewhere), the file's own folder.
pub fn in_use(t: &Target, m: &Machine) -> bool {
    if t.agent == Agent::OpenCode {
        return opencode_root(m).is_dir();
    }
    match t
        .file
        .strip_prefix(&m.home)
        .ok()
        .and_then(|rel| rel.components().next())
    {
        Some(top) => m.home.join(top).is_dir(),
        None => t.file.parent().is_some_and(std::path::Path::is_dir),
    }
}

/// The files `connect` writes for one tool here: those of the parts that seem installed, so
/// Grok Build's terminal alone gets `~/.grok/hooks/rondun.json` and no `~/.cursor/hooks.json`
/// for a desktop app that isn't there. Every file when no part seems installed: the person
/// named the tool, and gets all of it.
pub fn targets_in_use(agent: Agent, m: &Machine) -> Vec<Target> {
    let all = targets(agent, m);
    let used: Vec<Target> = all.iter().filter(|t| in_use(t, m)).cloned().collect();
    if used.is_empty() { all } else { used }
}

fn opencode_root(m: &Machine) -> PathBuf {
    m.opencode_dir
        .clone()
        .unwrap_or_else(|| m.home.join(".config").join("opencode"))
}

/// The files `connect` writes for one tool on this machine.
pub fn targets(agent: Agent, m: &Machine) -> Vec<Target> {
    let shell = |fallback| {
        if m.windows {
            LineForm::Bare
        } else {
            LineForm::Shell { fallback }
        }
    };
    match agent {
        Agent::ClaudeCode => vec![Target {
            agent,
            label: "Claude Code's settings",
            file: m
                .claude_config_dir
                .clone()
                .unwrap_or_else(|| m.home.join(".claude"))
                .join("settings.json"),
            layout: Layout::Grouped,
            form: LineForm::Exec,
            command_windows: false,
            hooks: CLAUDE_CODE,
        }],
        Agent::Antigravity => vec![Target {
            agent,
            label: "Antigravity's hooks",
            file: m.home.join(".gemini").join("config").join("hooks.json"),
            layout: Layout::Named,
            form: shell(Fallback::EmptyAnswer),
            command_windows: false,
            hooks: ANTIGRAVITY,
        }],
        Agent::OpenCode => {
            let root = opencode_root(m);
            let json = root.join("opencode.json");
            let jsonc = root.join("opencode.jsonc");
            let config = if json.exists() && !jsonc.exists() {
                json
            } else {
                jsonc
            };
            let target = |file, label| Target {
                agent,
                file,
                label,
                layout: Layout::Grouped,
                form: LineForm::Exec,
                command_windows: false,
                hooks: &[],
            };
            vec![
                target(config, "OpenCode local MCP server"),
                target(root.join("plugins").join("rondun.js"), "OpenCode plugin"),
            ]
        }
        Agent::Codex => vec![Target {
            agent,
            label: "Codex's hooks",
            file: m
                .codex_home
                .clone()
                .unwrap_or_else(|| m.home.join(".codex"))
                .join("hooks.json"),
            layout: Layout::Grouped,
            form: shell(Fallback::Nothing),
            command_windows: m.windows,
            hooks: CODEX,
        }],
        Agent::Cursor => vec![
            Target {
                agent,
                label: "Grok Build's desktop hooks",
                file: m.home.join(".cursor").join("hooks.json"),
                layout: Layout::Flat,
                form: if m.windows {
                    LineForm::PowerShell
                } else {
                    LineForm::Shell {
                        fallback: Fallback::GrokDesktop,
                    }
                },
                command_windows: false,
                hooks: GROK_DESKTOP,
            },
            Target {
                agent,
                label: "Grok Build's terminal hooks",
                file: m
                    .home
                    .join(".grok")
                    .join("hooks")
                    .join(format!("{OUR_NAME}.json")),
                layout: Layout::Grouped,
                form: shell(Fallback::Nothing),
                command_windows: false,
                hooks: GROK_TERMINAL,
            },
        ],
    }
}

/// `text` quoted for a POSIX shell.
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The arguments the hook passes to `rondun`.
pub fn hook_args(agent: Agent, event: &str) -> [String; 4] {
    [
        "hook".into(),
        event.into(),
        "--agent".into(),
        agent.as_str().into(),
    ]
}

/// The hook line as one string, for the forms that have one.
pub fn line(form: LineForm, command: &str, agent: Agent, event: &str) -> String {
    let args = hook_args(agent, event).join(" ");
    match form {
        LineForm::Exec => format!("{command} {args}"),
        LineForm::Shell { fallback } => {
            let c = sh_quote(command);
            let otherwise = match fallback.answer(event) {
                None => "true".to_string(),
                Some(text) => format!("echo '{text}'"),
            };
            format!("[ -x {c} ] && exec {c} {args} || {otherwise}")
        }
        LineForm::Bare => {
            if command.contains([' ', '&', '(', ')', '\'', ';', '^', '%']) {
                format!("\"{command}\" {args}")
            } else {
                format!("{command} {args}")
            }
        }
        LineForm::PowerShell => {
            let c = format!("'{}'", command.replace('\'', "''"));
            let otherwise = Fallback::GrokDesktop.answer(event).unwrap_or("{}");
            format!(
                "if (Test-Path -LiteralPath {c}) {{ & {c} {args}; exit $LASTEXITCODE }} else {{ '{otherwise}' }}"
            )
        }
    }
}

impl Target {
    /// The handler for one hook: `{"type": "command", …}` or Cursor's `{"command": …}`.
    pub fn handler(&self, h: &Hook, command: &str) -> J {
        let mut m: Vec<(String, J)> = Vec::new();
        if self.layout != Layout::Flat {
            m.push(("type".into(), J::str("command")));
        }
        match self.form {
            LineForm::Exec => {
                m.push(("command".into(), J::str(command)));
                m.push((
                    "args".into(),
                    J::Arr(
                        hook_args(self.agent, h.event)
                            .into_iter()
                            .map(J::Str)
                            .collect(),
                    ),
                ));
            }
            form => {
                m.push((
                    "command".into(),
                    J::str(line(form, command, self.agent, h.event)),
                ));
                if self.command_windows {
                    m.push((
                        "commandWindows".into(),
                        J::str(line(LineForm::Bare, command, self.agent, h.event)),
                    ));
                }
            }
        }
        m.push(("timeout".into(), J::Int(h.timeout)));
        J::Obj(m)
    }

    /// The item we add to one event's list.
    pub fn item(&self, h: &Hook, command: &str) -> J {
        let handler = self.handler(h, command);
        let group = |handler: J| {
            let mut g: Vec<(String, J)> = Vec::new();
            if let Some(m) = h.matcher {
                g.push(("matcher".into(), J::str(m)));
            }
            g.push(("hooks".into(), J::Arr(vec![handler])));
            J::Obj(g)
        };
        match self.layout {
            Layout::Grouped => group(handler),
            Layout::Flat => handler,
            Layout::Named if h.matcher.is_some() => group(handler),
            Layout::Named => handler,
        }
    }

    /// The keys from the file's top to the object that holds the event lists.
    pub fn events_path(&self) -> Vec<String> {
        match self.layout {
            Layout::Grouped | Layout::Flat => vec!["hooks".into()],
            Layout::Named => vec![OUR_NAME.into()],
        }
    }

    /// Members a file we create starts with, before the hooks.
    pub fn new_file_members(&self) -> Vec<(String, J)> {
        match self.layout {
            Layout::Flat => vec![("version".into(), J::Int(1))],
            Layout::Grouped | Layout::Named => Vec::new(),
        }
    }

    /// Whether the file is ours alone, so undo may delete it when nothing else is in it.
    pub fn own_file(&self) -> bool {
        self.file
            .file_name()
            .is_some_and(|n| n == format!("{OUR_NAME}.json").as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(windows: bool) -> Machine {
        Machine {
            home: PathBuf::from(if windows {
                r"C:\Users\Ana"
            } else {
                "/home/ana"
            }),
            windows,
            command: if windows {
                r"C:\Users\Ana\.rondun\bin\rondun.exe".into()
            } else {
                "/home/ana/.rondun/bin/rondun".into()
            },
            codex_home: None,
            claude_config_dir: None,
            opencode_dir: None,
        }
    }

    #[test]
    fn claude_code_runs_the_program_directly_on_every_system() {
        for windows in [false, true] {
            let m = machine(windows);
            let t = &targets(Agent::ClaudeCode, &m)[0];
            let h = t.handler(&t.hooks[0], &m.command);
            assert_eq!(
                h,
                J::obj([
                    ("type", J::str("command")),
                    ("command", J::str(m.command.clone())),
                    (
                        "args",
                        J::Arr(vec![
                            J::str("hook"),
                            J::str("SessionStart"),
                            J::str("--agent"),
                            J::str("claude-code")
                        ])
                    ),
                    ("timeout", J::Int(10)),
                ])
            );
        }
    }

    #[test]
    fn shell_lines_test_that_the_command_exists() {
        assert_eq!(
            line(
                LineForm::Shell {
                    fallback: Fallback::EmptyAnswer
                },
                "/home/a'b/rondun",
                Agent::Antigravity,
                "Stop"
            ),
            r#"[ -x '/home/a'\''b/rondun' ] && exec '/home/a'\''b/rondun' hook Stop --agent antigravity || echo '{}'"#
        );
        assert_eq!(
            line(
                LineForm::Bare,
                r"C:\Users\Ana Li\x.exe",
                Agent::Codex,
                "Stop"
            ),
            r#""C:\Users\Ana Li\x.exe" hook Stop --agent codex"#
        );
        assert_eq!(
            line(
                LineForm::PowerShell,
                r"C:\Users\O'Hara\x.exe",
                Agent::Cursor,
                "preToolUse"
            ),
            r#"if (Test-Path -LiteralPath 'C:\Users\O''Hara\x.exe') { & 'C:\Users\O''Hara\x.exe' hook preToolUse --agent cursor; exit $LASTEXITCODE } else { '{"permission":"allow"}' }"#
        );
    }

    #[test]
    fn codex_on_windows_gets_command_windows() {
        let m = machine(true);
        let t = &targets(Agent::Codex, &m)[0];
        let J::Obj(h) = t.handler(&t.hooks[0], &m.command) else {
            panic!()
        };
        assert!(h.iter().any(|(k, _)| k == "commandWindows"));
        let m = machine(false);
        let t = &targets(Agent::Codex, &m)[0];
        let J::Obj(h) = t.handler(&t.hooks[0], &m.command) else {
            panic!()
        };
        assert!(!h.iter().any(|(k, _)| k == "commandWindows"));
    }

    #[test]
    fn every_known_agent_has_files_and_names_resolve() {
        for a in AGENTS {
            assert!(!targets(a, &machine(false)).is_empty());
            assert_eq!(agent_named(a.as_str()), Some(a));
        }
        assert_eq!(agent_named("grok-build"), Some(Agent::Cursor));
        assert_eq!(AGENTS.len(), Agent::ALL.len());
    }
}
