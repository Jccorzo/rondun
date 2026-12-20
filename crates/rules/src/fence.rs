//! A probe only vouches for the same tool on the same system for a limited time.
use crate::{ClosedList, Millis, closed_list, session::Agent};

closed_list! {
    pub enum FenceSupport("fence_support") {
        Fenced = "fenced", "Fenced",
        Refused = "refused", "Not fenced",
    }
}

closed_list! {
    pub enum FenceRefusal("fence_refusal") {
        NoSandboxTool = "no_sandbox_tool", "No sandbox program was found.",
        Windows = "windows", "rondun can't fence agents on Windows yet.",
        ProbeFailed = "probe_failed", "The fence test failed.",
        ToolMissing = "tool_missing", "The tool was not found.",
        ProbeRequired = "probe_required", "Run the fence test before continuing.",
    }
}

impl FenceRefusal {
    /// Only pass a folder name from the probe, never its contents.
    pub fn message(self, agent: Agent, folder: Option<&str>) -> String {
        let tool = agent.label();
        match (self, folder) {
            (Self::NoSandboxTool, _) => {
                format!("rondun can't fence {tool} on this computer: no sandbox program was found.")
            }
            (Self::ToolMissing, _) => format!("{tool} was not found."),
            (Self::ProbeFailed, Some(path)) => {
                format!("The fence test failed: {tool} could read {path}.")
            }
            _ => self.label().into(),
        }
    }
}

/// The version includes the OS build, so updating the OS invalidates the probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os<'a> {
    MacOs(&'a str),
    Linux(&'a str),
    Windows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeResult<'a> {
    pub agent: Agent,
    pub os: Os<'a>,
    pub tool_version: &'a str,
    pub checked_at: Millis,
    pub result: Result<(), FenceRefusal>,
}

pub const PROBE_VALID_FOR: Millis = Millis::days(7);

pub fn support(
    agent: Agent,
    os: Os<'_>,
    tool_version: Option<&str>,
    sandbox_found: bool,
    probe: Option<ProbeResult<'_>>,
    now: Millis,
) -> Result<(), FenceRefusal> {
    if !agent.can_launch() {
        return Err(FenceRefusal::ProbeFailed);
    }
    if os == Os::Windows {
        return Err(FenceRefusal::Windows);
    }
    let version = tool_version
        .filter(|s| !s.trim().is_empty())
        .ok_or(FenceRefusal::ToolMissing)?;
    if !sandbox_found {
        return Err(FenceRefusal::NoSandboxTool);
    }
    let p = probe.ok_or(FenceRefusal::ProbeRequired)?;
    if matches!(os, Os::MacOs(v) | Os::Linux(v) if v.trim().is_empty())
        || p.agent != agent
        || p.os != os
        || p.tool_version != version
        || now < p.checked_at
        || now - p.checked_at >= PROBE_VALID_FOR
    {
        return Err(FenceRefusal::ProbeRequired);
    }
    p.result
}

/// Paths relative to home. Shared instructions belong to no individual tool.
pub const PRIVATE_FOLDERS: &[(Option<Agent>, &str)] = &[
    (Some(Agent::ClaudeCode), ".claude"),
    (Some(Agent::ClaudeCode), ".claude.json"),
    (Some(Agent::Codex), ".codex"),
    (Some(Agent::Cursor), ".grok"),
    (Some(Agent::Cursor), ".cursor"),
    (Some(Agent::Antigravity), ".gemini"),
    (None, ".agents"),
];

pub fn denied_for(agent: Agent) -> Vec<&'static str> {
    PRIVATE_FOLDERS
        .iter()
        .filter_map(|&(owner, path)| (owner != Some(agent)).then_some(path))
        .collect()
}
